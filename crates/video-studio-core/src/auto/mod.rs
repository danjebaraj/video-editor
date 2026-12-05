//! Auto mode (FEAT-sweet-meadow-T9FK): the user writes a prompt and answers questions; the
//! Assistant writes the spec, the app validates it and has the Assistant fix what it can, and a
//! run starts with the outputs and brand the user picked.
//!
//! The flow is a set of functions over the project and a [`Flow`], so both shells share it and
//! only draw the UI and run the assistant turns and runs it asks for:
//!
//! 1. [`send`]: the user's instruction becomes an assistant turn. Answers go to [`answered`].
//! 2. [`turn_finished`]: takes the spec and settings the turn wrote.
//! 3. [`check`]: validates and says what comes next: a fix turn, Critical issues only the user
//!    can resolve, or the Start card.
//! 4. [`start`]: writes the choices into the Auto run config and returns the run to launch.
//!
//! The Assistant can only write `spec.md`, so what it decides besides the spec (intent, outputs,
//! "use only my media") travels in a settings block at the end of that file, which is taken off
//! before the spec is saved ([`with_settings`], [`take_settings`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

use camino::Utf8Path;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::brand::{self, BrandRef};
use crate::claude::stream::Question;
use crate::presets::{OutputConfig, Platforms};
use crate::project::{Intent, IntentKind, Project, RunConfig, RunKind, RunStatus};
use crate::run::prepare::Revise;
use crate::settings::Settings;
use crate::validation::{Estimates, Issue, Report, Severity};
use crate::{spec, timeutil};

/// The run config Auto mode writes its choices into.
pub const RUN_CONFIG: &str = "rc_auto";
/// Fix rounds before a fallback is applied.
pub const MAX_ROUNDS: u32 = 3;

// MARK: What the project keeps

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Auto,
    /// The spec editor with its inspectors. Projects saved before Auto mode existed.
    #[default]
    Expert,
}

impl ProjectMode {
    pub fn is_expert(&self) -> bool {
        *self == ProjectMode::Expert
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct AutoState {
    /// Every question the Assistant asked in Auto mode, with the answer given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Answer>,
    /// Hash of the prompt, answers and media notes the spec was last written from. When it no
    /// longer matches, the spec is stale.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec_source: String,
    /// Hash of the spec as the Assistant left it; a different spec was edited in Expert Mode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec_written: String,
    /// Use only the media provided: nothing is recorded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub media_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_rounds: Vec<FixRound>,
    /// The Auto conversation's entry in `assistant_sessions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl AutoState {
    pub fn is_default(&self) -> bool {
        *self == AutoState::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Answer {
    pub question: String,
    pub answer: String,
    pub asked: String,
}

/// One automatic fix round, kept so it can be undone.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct FixRound {
    pub round: u32,
    pub at: String,
    pub summary: String,
    pub spec_before: String,
}

fn hash(parts: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let mut h = Sha256::new();
    for p in parts {
        let p = p.as_ref();
        // the length keeps "a","bc" and "ab","c" apart
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The current hash of what the spec is written from.
pub fn source_hash(p: &Project) -> String {
    let mut parts = vec![p.prompt.clone()];
    for a in &p.auto.answers {
        parts.extend([a.question.clone(), a.answer.clone()]);
    }
    for m in &p.media {
        if let Some(n) = m.notes.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            parts.extend([m.id.clone(), n.to_string()]);
        }
    }
    hash(parts)
}

/// Whether the spec was written from an older prompt, answers or media notes.
pub fn is_stale(p: &Project) -> bool {
    !p.prompt.trim().is_empty() && p.auto.spec_source != source_hash(p)
}

fn user_edited(p: &Project) -> bool {
    !p.spec.trim().is_empty() && p.auto.spec_written != hash([p.spec.trim()])
}

// MARK: The flow

/// Where the flow is, kept by the shell between calls and not saved. The shell may change
/// `choice` (the Start card and the Critical cards' actions); the rest belongs to the core.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Flow {
    pub choice: Choice,
    /// Output presets the Assistant chose for the intent.
    pub suggested: Vec<String>,
    /// Fix rounds made since the user's last instruction.
    pub rounds: u32,
    /// What the fix turn in progress was asked to fix.
    pub fixing: Vec<String>,
    /// The Assistant was shown the remaining warnings and left them, or the user undid the fix.
    pub left: bool,
    /// Fallbacks applied, for the Start card.
    pub notes: Vec<String>,
    /// Critical cards last shown.
    pub cards: Vec<Card>,
    /// Start was pressed while the spec was stale: launch once it is up to date.
    pub launch: bool,
    /// Instructions since the last successful run, for its revision.
    pub feedback: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Choice {
    /// Output config IDs or preset IDs; absent until the user changes them.
    pub outputs: Option<Vec<String>>,
    /// A brand preset ID, `""` for no brand; absent keeps the project's.
    pub brand: Option<String>,
    pub output_folder: Option<String>,
    pub credit_cap: Option<u64>,
}

/// A Critical issue: something only the user can resolve, which blocks the run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// The one action that fixes it: `settings` (target: pane), `permission` (target:
    /// `screen_recording`, `accessibility` or `automation`), `relink` (target: media ID),
    /// `output_folder`, `credit_cap`, or `none`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub button: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Next {
    /// Nothing to do until the user writes something.
    Wait,
    /// Send `fix` to the Assistant.
    Fix,
    /// Critical issues are open.
    Blocked,
    /// Offer the Start card.
    Start,
    /// Start was already pressed: call [`start`] now.
    Launch,
}

/// What validation means for the flow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Check {
    pub next: Next,
    pub cards: Vec<Card>,
    /// Cards shown before and resolved since. One that no longer applies is in neither list.
    pub resolved: Vec<Card>,
    /// The turn to start, for [`Next::Fix`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<Turn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<StartCard>,
    pub report: Report,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StartCard {
    pub outputs: Vec<OutputChoice>,
    /// The chosen brand preset's ID, or empty for None.
    pub brand: String,
    pub brands: Vec<BrandChoice>,
    pub estimates: Estimates,
    pub output_folder: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutputChoice {
    /// An output config's ID, or the ID of a preset the project doesn't use yet.
    pub id: String,
    pub name: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BrandChoice {
    pub id: String,
    pub name: String,
}

/// An assistant turn the shell should start.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Turn {
    pub prompt: String,
    /// `AssistantRequest::spec`.
    pub spec: String,
    /// `AssistantRequest::auto_context`.
    pub auto_context: String,
}

/// The app's presets and settings.
pub struct Env<'a> {
    pub settings: &'a Settings,
    pub platforms: &'a Platforms,
    pub library: &'a Utf8Path,
}

// MARK: Talking to the Assistant

const OPEN: &str = "<!-- video-studio";
const CLOSE: &str = "-->";

/// The spec as the Assistant sees it: with the settings it decides in a block at the end.
pub fn with_settings(p: &Project, suggested: &[String]) -> String {
    let settings = json!({"intent": p.intent, "outputs": suggested, "media_only": p.auto.media_only});
    let body = serde_json::to_string_pretty(&settings).unwrap_or_default();
    let spec = p.spec.trim_end();
    let gap = if spec.is_empty() { "" } else { "\n\n" };
    format!("{spec}{gap}{OPEN}\n{body}\n{CLOSE}\n")
}

/// Splits the file the Assistant wrote into the spec and its settings (null when there are none
/// or they can't be read; the project's are kept then).
pub fn take_settings(text: &str) -> (String, Value) {
    let Some(start) = text.rfind(OPEN) else { return (text.to_string(), Value::Null) };
    let after = &text[start + OPEN.len()..];
    let Some(end) = after.rfind(CLOSE) else { return (text[..start].trim_end().to_string() + "\n", Value::Null) };
    let settings = serde_json::from_str(after[..end].trim()).unwrap_or(Value::Null);
    let spec = format!("{}\n{}", text[..start].trim_end(), after[end + CLOSE.len()..].trim_start());
    let spec = spec.trim();
    (if spec.is_empty() { String::new() } else { format!("{spec}\n") }, settings)
}

/// What the Assistant is told in Auto mode on top of its usual instructions.
pub fn context(p: &Project, env: &Env) -> String {
    let mut s = format!(
        "## Auto mode\n\
         The user describes the video in a prompt; they don't write or read spec.md. You write it, the app applies your changes directly and validates them, and after the user presses Start the video is produced with no further questions.\n\
         - First understand the intent. {topics} Ask only about the intent: what changes the result and can't be inferred from the prompt, the answers so far, the media and its descriptions. Ask as many questions as that takes, over as many rounds as needed, each with suggested options. Use the question tool, never questions in plain text.\n\
         - Never ask the user for a production decision. Structure, pacing, captions, transitions, music level, voice and which outputs fit are yours: decide them from the intent, the brand and the defaults.\n\
         - While clarifying, start each reply with a short **Understanding** summary: intent, audience, length, expected outputs, media you will use, and production choices the user may want to override.\n\
         - As soon as you know enough, say so and write spec.md in the same turn, without waiting for another instruction. Don't touch spec.md before that. If it is empty, write a full spec with the structure of the template below. If it isn't, update it: keep every part that still applies.\n\
         - The end of spec.md has a settings block in a comment (`{OPEN} … {CLOSE}`). Keep it last, keep it valid JSON, and fill it in when you write the spec: `intent` ({kinds} for `kind`, plus `audience`, `tone`, `target_length_s` as a number, `cta`, `locales`), `outputs` (IDs from the list below that fit the intent) and `media_only`.\n\
         - `media_only` is true when the user wants only the media they provided (\"just use my clips\", \"no screen recording\"), until they say otherwise. While it is true, write no `Record:` lines or recorded scenes. If the intent can't be met with that media, ask about it (\"Add more media, or allow recording the app?\"); don't add recording on your own.\n\
         - Keep replies short. Don't describe spec.md or this process to the user.\n",
        topics = crate::run::prompt::CLARIFY_TOPICS,
        kinds = IntentKind::ALL.iter().map(|k| k.key()).collect::<Vec<_>>().join(", "),
    );
    if !p.prompt.trim().is_empty() {
        s.push_str(&format!("\nThe user's prompt:\n\n{}\n", quote(&p.prompt)));
    }
    if !p.auto.answers.is_empty() {
        s.push_str("\nAnswers so far:\n");
        for a in &p.auto.answers {
            s.push_str(&format!("- {} → {}\n", a.question.trim(), a.answer.trim()));
        }
    }
    s.push_str("\nOutputs to choose from:\n");
    for o in &env.platforms.presets {
        let limit = o.limits.max_duration_s.map(|d| format!(", at most {d:.0} s")).unwrap_or_default();
        s.push_str(&format!("- `{}`: {} ({}{limit})\n", o.id, o.name, o.platform));
    }
    let brands = brand::list(env.library);
    if !brands.is_empty() {
        let names: Vec<&str> = brands.iter().map(|b| b.name.as_str()).collect();
        s.push_str(&format!("\nBrand presets the user can pick when starting: {}.\n", names.join(", ")));
    }
    if user_edited(p) && !p.auto.spec_written.is_empty() {
        s.push_str("\nThe user edited spec.md themselves since you last wrote it. Keep their edits unless the prompt or the answers contradict them, and say which edits you changed.\n");
    }
    if p.spec.trim().is_empty() {
        let template = &env.platforms.intent_defaults(p.intent.kind).template;
        s.push_str(&format!("\nTemplate:\n\n{}\n", quote(&spec::template_for(template, &p.name))));
    }
    s
}

fn quote(text: &str) -> String {
    text.trim().lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
}

fn turn(p: &Project, flow: &Flow, env: &Env, prompt: String) -> Turn {
    Turn { prompt, spec: with_settings(p, &flow.suggested), auto_context: context(p, env) }
}

/// The user sent an instruction. The first one becomes the project's prompt.
pub fn send(p: &mut Project, flow: &mut Flow, env: &Env, text: &str) -> Turn {
    let text = text.trim();
    if p.prompt.trim().is_empty() {
        p.prompt = text.to_string();
    }
    if last_success(p).is_some() && !text.is_empty() {
        flow.feedback.push(text.to_string());
    }
    flow.rounds = 0;
    flow.fixing.clear();
    flow.left = false;
    flow.launch = false;
    flow.notes.clear();
    let prompt = if text.is_empty() {
        "The user sent no text. Ask them what the video should be, using the media and its descriptions for suggested options.".to_string()
    } else {
        text.to_string()
    };
    turn(p, flow, env, prompt)
}

/// The user answered a question card.
pub fn answered(p: &mut Project, answers: &BTreeMap<String, String>) {
    for (question, answer) in answers {
        p.auto.answers.push(Answer {
            question: question.clone(),
            answer: answer.clone(),
            asked: timeutil::now_rfc3339(),
        });
    }
}

/// What a finished turn changed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Written {
    /// Spec sections that changed, by heading.
    pub sections: Vec<String>,
    /// The fix round the turn made, when it was a fix turn that changed something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<FixRound>,
    /// What the round fixed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixed: Vec<String>,
}

/// A turn ended. `file` is `spec.md` as the Assistant left it, absent when it didn't change it.
/// `ok` is false for a turn that failed or was stopped.
pub fn turn_finished(p: &mut Project, flow: &mut Flow, file: Option<&str>, ok: bool) -> Written {
    let mut w = Written::default();
    let fixing = std::mem::take(&mut flow.fixing);
    // Start waits for the spec to be brought up to date; a turn that failed didn't do that
    flow.launch &= ok;
    let before = (p.spec.clone(), p.intent.clone(), p.auto.media_only, flow.suggested.clone());
    if let Some(file) = file {
        let (spec, settings) = take_settings(file);
        if !spec.trim().is_empty() {
            p.spec = spec;
        }
        apply_settings(p, flow, &settings);
        w.sections = changed_sections(&before.0, &p.spec);
        p.auto.spec_written = hash([p.spec.trim()]);
    }
    let changed = before != (p.spec.clone(), p.intent.clone(), p.auto.media_only, flow.suggested.clone());
    if fixing.is_empty() {
        // a reply that needed no change still took the latest prompt and answers into account
        if ok && !p.spec.trim().is_empty() {
            p.auto.spec_source = source_hash(p);
        }
    } else if changed {
        let n = fixing.len();
        let round = FixRound {
            round: flow.rounds,
            at: timeutil::now_rfc3339(),
            summary: format!("Fixed {n} issue{}", if n == 1 { "" } else { "s" }),
            spec_before: before.0,
        };
        p.auto.fix_rounds.push(round.clone());
        w.round = Some(round);
        w.fixed = fixing;
    } else {
        flow.left = true;
    }
    w
}

fn apply_settings(p: &mut Project, flow: &mut Flow, settings: &Value) {
    // field by field, so one bad value doesn't lose the others
    if let Some(i) = settings["intent"].as_object() {
        let mut merged = serde_json::to_value(&p.intent).unwrap_or_default();
        for (k, v) in i {
            let mut trial = merged.clone();
            trial[k] = v.clone();
            if serde_json::from_value::<Intent>(trial.clone()).is_ok() {
                merged = trial;
            }
        }
        if let Ok(i) = serde_json::from_value(merged) {
            p.intent = i;
        }
    }
    if let Some(list) = settings["outputs"].as_array() {
        let list: Vec<String> = list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        if list != flow.suggested {
            flow.suggested = list;
            // a new instruction changed the outputs: it wins over the earlier choice on the card
            flow.choice.outputs = None;
        }
    }
    if let Some(b) = settings["media_only"].as_bool() {
        p.auto.media_only = b;
    }
}

/// Headings whose text differs between two versions of the spec.
fn changed_sections(old: &str, new: &str) -> Vec<String> {
    let split = |s: &str| -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![("Introduction".into(), String::new())];
        let mut fence = false;
        for l in s.lines() {
            if l.trim_start().starts_with("```") {
                fence = !fence;
            }
            let title = l.trim_start_matches('#');
            if !fence && l.starts_with('#') && title.starts_with(' ') {
                out.push((title.trim().to_string(), String::new()));
            } else if let Some(last) = out.last_mut() {
                last.1.push_str(l.trim_end());
                last.1.push('\n');
            }
        }
        out.iter().map(|(t, b)| (t.clone(), b.trim().to_string())).collect()
    };
    let (a, b) = (split(old), split(new));
    let mut out: Vec<String> = b.iter().filter(|s| !a.contains(s)).map(|s| s.0.clone()).collect();
    out.extend(a.iter().filter(|s| !b.iter().any(|x| x.0 == s.0)).map(|s| format!("{} (removed)", s.0)));
    out
}

/// Undoes a fix round (and any after it). The findings it fixed are then left as they are.
pub fn undo(p: &mut Project, flow: &mut Flow, at: &str) -> bool {
    let Some(i) = p.auto.fix_rounds.iter().position(|r| r.at == at) else { return false };
    p.spec = p.auto.fix_rounds[i].spec_before.clone();
    p.auto.fix_rounds.truncate(i);
    p.auto.spec_written = hash([p.spec.trim()]);
    flow.left = true;
    true
}

// MARK: Findings

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Only the user can resolve it, and the run can't do without.
    Critical,
    /// The Assistant fixes it.
    Fixable,
    /// Left as it is and mentioned on the Start card.
    Note,
}

/// Whether the user's own words name a media item, so the video can't do without it.
fn media_required(p: &Project, id: &str) -> bool {
    let Some(name) = p.media_by_id(id).and_then(|m| m.file_name()) else { return false };
    let name = name.to_lowercase();
    let link = format!("media:{id}");
    std::iter::once(p.prompt.as_str()).chain(p.auto.answers.iter().map(|a| a.answer.as_str())).any(|t| {
        // `media:m-a` isn't a mention of `media:m-a-2`
        t.match_indices(&link)
            .any(|(i, _)| !t[i + link.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_'))
            || t.to_lowercase().contains(&name)
    })
}

/// Which class a finding is in. The list of Critical rules is fixed here; everything else is the
/// Assistant's to fix or a note.
pub fn classify(p: &Project, i: &Issue) -> Class {
    let blocker = i.severity == Severity::Blocker;
    match i.rule.as_str() {
        "claude_missing"
        | "claude_unsupported"
        | "claude_signed_out"
        | "git_bash_missing"
        | "cutline_missing"
        | "cutline_stale"
        | "cutline_doctor"
        | "cartesia_key_missing"
        | "eleven_key_missing"
        | "eleven_key_rejected"
        | "eleven_credits_low"
        | "budget_eleven_cap"
        | "output_folder_unwritable"
        | "disk_space"
            if blocker =>
        {
            Class::Critical
        }
        r if blocker && r.starts_with("codex_") => Class::Critical,
        // a warning in Expert Mode, where the user decides; here a run would stop to ask
        "capture_permission" | "capture_unsupported" => Class::Critical,
        "media_missing" | "media_unreadable" | "media_zero_length" | "media_probe_failed" => {
            match &i.fix.as_ref().and_then(|f| f.target.clone()) {
                Some(id) if media_required(p, id) => Class::Critical,
                _ if blocker => Class::Fixable,
                _ => Class::Note,
            }
        }
        _ if blocker => Class::Fixable,
        "spec_vo_too_long"
        | "spec_placeholder"
        | "spec_scene_empty"
        | "spec_scene_vo_too_long"
        | "spec_missing_section"
        | "capture_off"
        | "output_size_limit" => Class::Fixable,
        _ => Class::Note,
    }
}

/// The Critical card for a finding.
fn card(i: &Issue, unfixed: bool) -> Card {
    let fix = i.fix.clone().unwrap_or_default();
    let target = fix.target.clone();
    let mut detail = i.detail.clone().unwrap_or_default();
    let settings = |pane: &str| {
        let name = match pane {
            "elevenlabs" => "ElevenLabs",
            "claude" => "Claude",
            "codex" => "Codex",
            other => other,
        };
        format!("Open Settings › {name}")
    };
    let (action, button) = match (i.rule.as_str(), fix.kind.as_str()) {
        ("capture_permission", _) => {
            let (pane, why) = match target.as_deref() {
                Some("accessibility") => {
                    ("Accessibility", "click, type, use menus and size windows in the app it records")
                }
                Some("automation") => {
                    ("Automation", "find and raise the window of the app it records (Automation › System Events)")
                }
                _ => ("Screen Recording", "record the screen"),
            };
            detail = format!("The video needs a recording of an app, and without this permission the run can't {why}. You can also say \"just use my media\".");
            ("permission", format!("Open System Settings › {pane}"))
        }
        ("budget_eleven_cap", _) => ("credit_cap", "Raise Credit Cap…".into()),
        ("output_folder_unwritable" | "disk_space", _) => ("output_folder", "Choose Output Folder…".into()),
        (_, "media") => ("relink", "Relink…".into()),
        (_, "settings") => ("settings", settings(target.as_deref().unwrap_or("general"))),
        _ => ("none", String::new()),
    };
    if unfixed {
        detail = format!("{detail} The Assistant tried to fix this {MAX_ROUNDS} times and there is no safe way around it. Describe what you want instead, and it will try again.").trim().to_string();
    }
    Card { id: i.id.clone(), title: i.title.clone(), detail, action: action.into(), target, button }
}

/// The request for one fix round.
fn fix_prompt(issues: &[&Issue]) -> String {
    let mut s = String::from("Validation found these problems. Fix them all yourself, in spec.md and its settings block, with the smallest changes that work. Don't ask the user anything. Leave a warning as it is only if fixing it would make the video worse.\n\n");
    for i in issues {
        let sev = if i.severity == Severity::Blocker { "must fix" } else { "warning" };
        let line = i.fix.as_ref().and_then(|f| f.line).map(|l| format!(" (line {l})")).unwrap_or_default();
        let detail = i.detail.as_deref().map(|d| format!(": {}", d.replace('\n', " "))).unwrap_or_default();
        s.push_str(&format!("- [{sev}] {}{line}{detail}\n", i.title));
    }
    s
}

/// Removes references to a media item from the spec, leaving their labels as text.
fn drop_media_refs(text: &str, id: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let close = format!("](media:{id})");
    while let Some(i) = rest.find(&close) {
        let (head, tail) = rest.split_at(i);
        match head.rfind('[') {
            Some(open) => {
                out.push_str(head[..open].strip_suffix('!').unwrap_or(&head[..open]));
                out.push_str(&head[open + 1..]);
            }
            None => out.push_str(head),
        }
        rest = &tail[close.len()..];
    }
    out.push_str(rest);
    out.replace(&format!("media:{id}"), id)
}

/// Works around a blocker the Assistant couldn't fix. Returns what was done, or nothing when
/// there is no safe way.
fn fallback(p: &mut Project, flow: &mut Flow, env: &Env, i: &Issue) -> Option<String> {
    let target = i.fix.as_ref().and_then(|f| f.target.clone());
    match i.rule.as_str() {
        "media_missing" | "media_unreadable" | "media_zero_length" | "media_probe_failed" => {
            let id = target?;
            let name = p.media_by_id(&id)?.file_name().unwrap_or(&id).to_string();
            p.spec = drop_media_refs(&p.spec, &id);
            p.media.retain(|m| m.id != id);
            Some(format!("{name} couldn't be used, so the video is made without it."))
        }
        "spec_unresolved_media" => {
            let known: HashSet<String> = p.media.iter().map(|m| m.id.clone()).collect();
            let unknown: Vec<String> =
                spec::media_refs(&p.spec).into_iter().map(|r| r.id).filter(|id| !known.contains(id)).collect();
            for id in &unknown {
                p.spec = drop_media_refs(&p.spec, id);
            }
            (!unknown.is_empty()).then(|| "References to media that isn't in the project were taken out.".into())
        }
        "intent_unset" => {
            p.intent.kind = IntentKind::Other;
            p.intent.other = Some("General video".into());
            Some("The kind of video wasn't clear, so general defaults are used.".into())
        }
        "output_duration_limit" | "output_fps_limit" | "output_preset_missing" => {
            let id = target?;
            let (choice, _) = planned(p, flow, env);
            let left: Vec<String> = choice.into_iter().filter(|o| *o != id).collect();
            let name = p
                .output_config(&id)
                .and_then(|c| c.name.clone().or_else(|| env.platforms.preset(&c.preset).map(|o| o.name.clone())))
                .unwrap_or(id);
            if left.is_empty() {
                // the nearest output without the limit: the same shape, any length
                let same = |o: &crate::presets::OutputPreset| o.limits.max_duration_s.is_none() && o.audio;
                let other = env.platforms.presets.iter().find(|o| same(o))?;
                flow.choice.outputs = Some(vec![other.id.clone()]);
                return Some(format!("{name} can't take this video, so it is made as {} instead.", other.name));
            }
            flow.choice.outputs = Some(left);
            Some(format!("{name} can't take this video, so it was left out."))
        }
        "outputs_none" => {
            let id = env.platforms.intent_defaults(p.intent.kind).outputs.first()?.clone();
            flow.choice.outputs = Some(vec![id]);
            Some("No output was chosen, so the usual one for this kind of video is used.".into())
        }
        r if r.starts_with("brand_") => {
            flow.choice.brand = Some(String::new());
            Some("The brand preset has a problem, so the video is made without it.".into())
        }
        _ => None,
    }
}

// MARK: Choices

/// The outputs in force (output config or preset IDs) and whether the user chose them.
fn planned(p: &Project, flow: &Flow, env: &Env) -> (Vec<String>, bool) {
    if let Some(o) = &flow.choice.outputs {
        return (o.clone(), true);
    }
    let known: Vec<String> = flow
        .suggested
        .iter()
        .filter(|s| env.platforms.preset(s).is_some() || p.output_config(s).is_some())
        .cloned()
        .collect();
    if !known.is_empty() {
        return (known, false);
    }
    let of = |rc: Option<&RunConfig>| rc.map(|r| r.outputs.clone()).filter(|o| !o.is_empty());
    let list = of(p.run_configs.iter().find(|r| r.id == RUN_CONFIG))
        .or_else(|| of(p.run_configs.first()))
        .unwrap_or_else(|| env.platforms.intent_defaults(p.intent.kind).outputs.clone());
    (list, false)
}

/// The project with the choices written into it: the Auto run config, its outputs and the brand.
pub fn choose(p: &Project, flow: &Flow, env: &Env) -> Project {
    let mut q = p.clone();
    let (wanted, _) = planned(p, flow, env);
    let mut outputs: Vec<String> = Vec::new();
    for id in wanted {
        let existing = q.output_config(&id).or_else(|| q.output_configs.iter().find(|c| c.preset == id));
        let config = match (existing, env.platforms.preset(&id)) {
            (Some(c), _) => c.id.clone(),
            (None, Some(preset)) => {
                let taken = q.output_configs.iter().map(|c| c.id.clone()).collect();
                let c = OutputConfig::from_preset(preset, &taken);
                q.output_configs.push(c.clone());
                c.id
            }
            (None, None) => continue,
        };
        if !outputs.contains(&config) {
            outputs.push(config);
        }
    }
    let mut rc = q.run_configs.iter().find(|r| r.id == RUN_CONFIG).cloned().unwrap_or_else(|| {
        let mut rc = RunConfig::new("Auto");
        rc.id = RUN_CONFIG.into();
        rc.eleven_credit_cap = env.settings.eleven_default_credit_cap;
        rc.web_access = env.settings.web_access_default;
        rc.output_folder = q.run_configs.first().map(|r| r.output_folder.clone()).unwrap_or_default();
        rc
    });
    rc.outputs = outputs;
    rc.production_model = env.settings.default_production_model.clone();
    rc.quality = crate::project::Quality::Final;
    rc.dry_run_first = false;
    if let Some(f) = &flow.choice.output_folder {
        rc.output_folder = f.clone();
    }
    if let Some(c) = flow.choice.credit_cap {
        rc.eleven_credit_cap = c;
    }
    match q.run_configs.iter_mut().find(|r| r.id == RUN_CONFIG) {
        Some(r) => *r = rc,
        None => q.run_configs.push(rc),
    }
    match flow.choice.brand.as_deref() {
        Some("") => q.brand = None,
        // the project keeps its own copy of a brand it already has
        Some(id) if q.brand.as_ref().map(|b| b.preset_id.as_str()) != Some(id) => {
            if let Some(b) = brand::get(env.library, id) {
                q.brand = Some(BrandRef::of(&b));
            }
        }
        _ => {}
    }
    q
}

// MARK: Validation

/// Validates the project with the current choices and decides what comes next. `validate` gets
/// the project to check, with the Auto run config in it. While a turn is running only the
/// Critical cards are refreshed.
pub fn check(
    p: &mut Project,
    flow: &mut Flow,
    env: &Env,
    turn_running: bool,
    validate: &mut dyn FnMut(&Project) -> Report,
) -> Check {
    let mut unfixable: HashSet<String> = HashSet::new();
    loop {
        let planned_project = choose(p, flow, env);
        let report = validate(&planned_project);
        let empty = p.spec.trim().is_empty();
        // before there is a spec, only problems with the setup mean anything
        let issues: Vec<&Issue> = report.issues.iter().filter(|i| !empty || i.category != "spec").collect();
        let classes: Vec<Class> = issues.iter().map(|i| classify(p, i)).collect();
        let of = |class: Class| -> Vec<&Issue> {
            issues.iter().zip(&classes).filter(|(_, c)| **c == class).map(|(i, _)| *i).collect()
        };
        let critical = of(Class::Critical);
        let fixable = of(Class::Fixable);
        let no_agent = critical
            .iter()
            .any(|i| i.rule.starts_with("claude_") || i.rule.starts_with("codex_") || i.rule == "git_bash_missing");
        let blockers: Vec<&Issue> = fixable.iter().copied().filter(|i| i.severity == Severity::Blocker).collect();

        let mut next = Next::Wait;
        let mut fix = None;
        if !turn_running && !empty {
            let wanted: Vec<&Issue> = if flow.left { blockers.clone() } else { fixable.clone() };
            if !wanted.is_empty() && flow.rounds < MAX_ROUNDS && !no_agent {
                flow.rounds += 1;
                flow.fixing = wanted.iter().map(|i| i.title.clone()).collect();
                fix = Some(turn(p, flow, env, fix_prompt(&wanted)));
                next = Next::Fix;
            } else if let (Some(i), false) = (blockers.iter().find(|i| !unfixable.contains(&i.id)), no_agent) {
                // out of rounds: work around it, then look again
                let i = (*i).clone();
                match fallback(p, flow, env, &i) {
                    Some(note) if !flow.notes.contains(&note) => flow.notes.push(note),
                    _ => {
                        unfixable.insert(i.id);
                    }
                }
                continue;
            } else if critical.is_empty() && blockers.is_empty() {
                next = if flow.launch { Next::Launch } else { Next::Start };
            } else {
                next = Next::Blocked;
            }
        }

        let mut cards: Vec<Card> = critical.iter().map(|i| card(i, false)).collect();
        cards.extend(blockers.iter().filter(|i| unfixable.contains(&i.id)).map(|i| card(i, true)));
        let records = crate::capture_wanted(&planned_project);
        let resolved = flow
            .cards
            .iter()
            .filter(|c| !cards.iter().any(|n| n.id == c.id))
            // nothing to record any more: the permission wasn't granted, it stopped mattering
            .filter(|c| c.action != "permission" || records)
            .cloned()
            .collect();
        flow.cards = cards.clone();
        let start = (next == Next::Start).then(|| {
            let mut notes = flow.notes.clone();
            let left = issues.iter().filter(|i| i.severity == Severity::Warning);
            notes.extend(left.map(|i| i.title.clone()));
            start_card(&planned_project, env, &report, notes)
        });
        return Check { next, cards, resolved, fix, start, report };
    }
}

fn start_card(p: &Project, env: &Env, report: &Report, notes: Vec<String>) -> StartCard {
    let rc = p.run_config(RUN_CONFIG);
    let chosen: Vec<String> = rc.map(|r| r.outputs.clone()).unwrap_or_default();
    let mut outputs: Vec<OutputChoice> = p
        .output_configs
        .iter()
        .map(|c| OutputChoice {
            id: c.id.clone(),
            name: c
                .name
                .clone()
                .or_else(|| env.platforms.preset(&c.preset).map(|o| o.name.clone()))
                .unwrap_or_else(|| c.preset.clone()),
            selected: chosen.contains(&c.id),
        })
        .collect();
    let unused = env.platforms.presets.iter().filter(|o| !p.output_configs.iter().any(|c| c.preset == o.id));
    outputs.extend(unused.map(|o| OutputChoice { id: o.id.clone(), name: o.name.clone(), selected: false }));
    let mut brands: Vec<BrandChoice> =
        brand::list(env.library).into_iter().map(|b| BrandChoice { id: b.id, name: b.name }).collect();
    if let Some(b) = &p.brand {
        // the project's copy of a preset that is gone from the library
        if !brands.iter().any(|x| x.id == b.preset_id) {
            brands.push(BrandChoice { id: b.preset_id.clone(), name: b.snapshot.name.clone() });
        }
    }
    StartCard {
        outputs,
        brand: p.brand.as_ref().map(|b| b.preset_id.clone()).unwrap_or_default(),
        brands,
        estimates: report.estimates.clone(),
        output_folder: rc
            .map(|r| r.output_root(&p.name, Some(&env.settings.default_output_folder)).to_string())
            .unwrap_or_default(),
        notes,
    }
}

// MARK: Starting

/// What Start does: update the spec first, or launch a run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    /// The spec is stale: run this turn, then [`check`] again, which says when to launch.
    Update(Turn),
    /// Launch a production run with the Auto run config (and `auto: true` in the request).
    Launch { run_config: String, revise: Option<Revise> },
}

fn last_success(p: &Project) -> Option<&crate::project::RunRecord> {
    p.runs.iter().rev().find(|r| {
        r.run_config == RUN_CONFIG
            && r.kind == RunKind::Production
            && matches!(r.status, RunStatus::Succeeded | RunStatus::SucceededWithWarnings)
    })
}

/// Start was pressed (or `check` said [`Next::Launch`]).
pub fn start(p: &mut Project, flow: &mut Flow, env: &Env) -> Start {
    if is_stale(p) {
        flow.launch = true;
        flow.rounds = 0;
        flow.left = false;
        let prompt = "The prompt, the answers or the media descriptions changed since spec.md was written. Update spec.md to match them. The user already pressed Start, so don't ask anything.";
        return Start::Update(turn(p, flow, env, prompt.into()));
    }
    flow.launch = false;
    *p = choose(p, flow, env);
    let feedback = std::mem::take(&mut flow.feedback);
    let revise = last_success(p).map(|r| Revise {
        previous_run: r.id.clone(),
        feedback: if feedback.is_empty() {
            "spec.md has changed. Make the video match it.".into()
        } else {
            format!("{}\n\nspec.md has been updated to match.", feedback.join("\n\n"))
        },
    });
    Start::Launch { run_config: RUN_CONFIG.into(), revise }
}

// MARK: Runs

/// Added to a production run's instructions in Auto mode.
pub const RUN_RULES: &str = "\n## Auto mode\nThe user is not watching and has handed every decision to you. Decide everything yourself and note your assumptions in summary.md. This replaces what is said above about questions: ask only about a Critical problem that appears during the run and that only the user can solve: the assistant or cutline not working, the ElevenLabs key or credits, a recording permission, a required media file gone, or no room or access in the output folder. Set such a question's header to \"Critical\" and start its text with \"Critical:\". Any other question is answered with \"decide yourself\".\n";
/// The answer to any other question a run asks in Auto mode.
pub const DECIDE: &str = "Decide yourself and note your assumption in summary.md.";

/// Whether a run's question is about a Critical issue.
pub fn is_critical_question(questions: &[Question]) -> bool {
    questions.iter().any(|q| {
        q.header.as_deref().is_some_and(|h| h.trim().eq_ignore_ascii_case("critical"))
            || q.question.trim().to_lowercase().starts_with("critical:")
    })
}

// MARK: Several windows

static OWNERS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Claims a project's Auto flow for a window. False when another window has it.
pub fn claim(project_id: &str, owner: &str) -> bool {
    let mut g = OWNERS.lock().unwrap();
    g.get_or_insert_with(HashMap::new).entry(project_id.into()).or_insert_with(|| owner.into()) == owner
}

pub fn release(project_id: &str, owner: &str) {
    if let Some(m) = OWNERS.lock().unwrap().as_mut() {
        if m.get(project_id).map(String::as_str) == Some(owner) {
            m.remove(project_id);
        }
    }
}

#[cfg(test)]
mod tests;
