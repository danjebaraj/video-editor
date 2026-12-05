//! Spec assistant sessions (spec §4.3): `claude -p` over stream-json with `--resume` per session
//! and the permission broker. Claude edits a materialized `spec.md` in a scratch folder; the
//! shell shows the change as a per-hunk diff and writes accepted hunks back to the project.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent::AgentProcess;
use crate::claude::broker::{hook_settings, Mode, Policy};
use crate::claude::locate::{child_env, ClaudeInfo};
use crate::claude::process::{containing_dir, friendly_error, ClaudeOptions, ClaudeProcess, Incoming};
use crate::claude::stream::{self, Question, StreamEvent};
use crate::claude::Decision;
use crate::run::orchestrator::{tool_failure, tool_summary};
use crate::{paths, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssistantRequest {
    /// The session's scratch folder; `spec.md` is materialized here.
    pub session_dir: Utf8PathBuf,
    /// The spec as it is in the editor now.
    pub spec: String,
    pub prompt: String,
    /// Claude's model. Never sent to Codex.
    pub model: String,
    /// The project's Codex assistant model, when Codex is the provider (BUG-fond-crane-62ZP).
    /// Empty or absent follows Settings › Codex, then Codex's own default.
    #[serde(default)]
    pub codex_model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub web_access: bool,
    /// Claude session to resume, from an earlier turn of this conversation.
    #[serde(default)]
    pub resume: Option<String>,
    /// Media folders (or files) Claude may read.
    #[serde(default)]
    pub read_paths: Vec<Utf8PathBuf>,
    /// Extra folders the user shared with the assistant (briefs, docs, source material). Read-only.
    #[serde(default)]
    pub reference_paths: Vec<Utf8PathBuf>,
    /// Intent, brand, outputs and the media list (see `run::prompt::project_summary`).
    #[serde(default)]
    pub project_summary: String,
    /// The media list (`project.summary`'s `media`); HEIC/HEIF photos in it get JPEG copies in
    /// the session folder before Claude starts.
    #[serde(default)]
    pub media: Vec<crate::run::prepare::ManifestEntry>,
    /// cutline, which makes those copies. Without it no copies are made.
    #[serde(default)]
    pub cutline: Option<Utf8PathBuf>,
    /// The `video-studio` binary, for the pre-tool hook. Without it only the stdio broker runs.
    #[serde(default)]
    pub helper: Option<Utf8PathBuf>,
    /// Extra environment for the Claude Code process (proxies, test doubles).
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
    /// Auto mode's instructions (`auto::context`). Changes are then applied without review.
    #[serde(default)]
    pub auto_context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AssistantEvent {
    Started {
        session_id: String,
        model: Option<String>,
    },
    TextDelta {
        text: String,
    },
    Text {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        summary: String,
        detail: Option<String>,
    },
    ToolResult {
        id: String,
        is_error: bool,
        detail: Option<String>,
        /// For an error: what was tried and why it didn't work, to show in place of the summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Blocked {
        reason: String,
    },
    /// The agent was denied reading a path outside the session (BUG-candid-wren-J4VX). The app
    /// offers to share it: `folder` is the nearest existing folder of `path`, `file` is `path`
    /// when it is an existing file. Each is absent when it may not be offered; the event is only
    /// sent when at least one is present, once per path per turn.
    ShareRequest {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    Question {
        id: String,
        questions: Vec<Question>,
    },
    /// Claude changed `spec.md`: the whole new text, to diff against the editor's.
    SpecChanged {
        spec: String,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: Option<f64>,
        duration_ms: Option<u64>,
    },
    Error {
        message: String,
    },
    Finished {
        ok: bool,
        stopped: bool,
        session_id: Option<String>,
    },
}

pub trait AssistantSink: Send + Sync {
    fn emit(&self, event: &AssistantEvent);
}

struct Shared {
    stop: AtomicBool,
    finished: AtomicBool,
    process: Mutex<Option<AgentProcess>>,
    answers: Mutex<HashMap<String, Option<BTreeMap<String, String>>>>,
}

/// A running assistant turn.
pub struct AssistantHandle {
    shared: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl AssistantHandle {
    /// Stops the turn: interrupt, then terminate.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
    /// Answers a question card: question text → answer.
    pub fn answer(&self, question_id: &str, answers: BTreeMap<String, String>) {
        self.shared.answers.lock().unwrap().insert(question_id.to_string(), Some(answers));
    }
    /// Dismisses a question card without answering.
    pub fn dismiss(&self, question_id: &str) {
        self.shared.answers.lock().unwrap().insert(question_id.to_string(), None);
    }
    pub fn is_finished(&self) -> bool {
        self.shared.finished.load(Ordering::SeqCst)
    }
    pub fn wait(&self) {
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }
}

pub fn spec_file(session_dir: &Utf8Path) -> Utf8PathBuf {
    session_dir.join("spec.md")
}

/// What a Codex assistant turn needs besides the request (FEAT-spry-alpaca-5RQZ).
#[derive(Debug, Clone, PartialEq)]
pub struct CodexSetup {
    pub executable: Utf8PathBuf,
    /// Settings › Assistant's Codex model; `None` for Codex's default.
    pub model: Option<String>,
}

/// What Codex is told on top of the assistant's instructions: its tools are not Claude's, and the
/// editor document is never its to write.
const CODEX_REVIEW: &str =
    "The app shows your change to the user hunk by hunk and only the hunks they accept reach their document.";
pub const CODEX_ASSISTANT_NOTE: &str = "\n\n## Working in Codex\n\n- You run as Codex inside Syncfusion Video Studio. Your working folder is a scratch copy: edit only `spec.md` there (with apply_patch). The app shows your change to the user hunk by hunk and only the hunks they accept reach their document. Writes anywhere else are refused.\n- Media and reference folders are read-only.\n- When you need a decision from the user, ask with the request_user_input tool and wait for the answer.\n- Commands other than `cutline still` (when it is offered) are refused; don't try other tools to get around a refusal.";

/// The session folder, the policy and the prompt context shared by both providers.
struct Session {
    dir: Utf8PathBuf,
    spec_path: Utf8PathBuf,
    cutline: Option<Utf8PathBuf>,
    read_paths: Vec<Utf8PathBuf>,
    reference_paths: Vec<Utf8PathBuf>,
    policy: Policy,
    policy_file: Utf8PathBuf,
    system_prompt: String,
}

fn prepare_session(request: &AssistantRequest) -> Result<Session> {
    let dir = paths::canonical_or_normal({
        std::fs::create_dir_all(&request.session_dir)?;
        &request.session_dir
    });
    let spec_path = spec_file(&dir);
    paths::write_atomic(&spec_path, request.spec.as_bytes())?;
    // Only a cutline with `still` can make copies; an older build is named in the prompt so
    // Claude tells the user to update it instead of trying commands that can't work (BUG-0002).
    let (cutline, old_cutline) = match &request.cutline {
        Some(c) if crate::claude::locate::has_still(c) => (Some(c.clone()), None),
        Some(c) => (None, Some(c.clone())),
        None => (None, None),
    };
    // Photos Claude can't open get JPEG copies inside the session folder, which it already reads
    let mut media = request.media.clone();
    if let Some(cutline) = &cutline {
        crate::viewable::ensure_viewable_copies(&mut media, &dir, cutline);
        // the one folder `cutline still` may write to, so Claude never looks for another
        std::fs::create_dir_all(dir.join(crate::viewable::CLAUDE_COPIES_DIR))?;
    }
    let project_summary = format!("{}{}", request.project_summary, crate::run::prompt::viewable_list(&media));
    let read_paths: Vec<Utf8PathBuf> = request.read_paths.iter().filter(|p| p.exists()).cloned().collect();
    let reference_paths: Vec<Utf8PathBuf> =
        request.reference_paths.iter().filter(|p| p.is_absolute() && p.exists()).cloned().collect();
    // Claude Code keeps large tool results in its own folder for this working directory.
    let mut policy_reads = read_paths.clone();
    policy_reads.extend(reference_paths.iter().cloned());
    policy_reads.extend(crate::claude::locate::claude_project_dir(&dir));
    let policy = Policy {
        mode: Mode::Assistant,
        work_dir: dir.clone(),
        read_paths: policy_reads,
        write_files: Some(vec![spec_path.clone()]),
        // only `cutline still`, for JPEG copies of HEIC/HEIF photos outside the media list
        cutline: cutline.clone(),
        helper: None,
        capture: false,
        audio_review: false,
        path_dirs: cutline.iter().filter_map(|c| c.parent().map(Utf8Path::to_path_buf)).collect(),
        web_access: request.web_access,
        log: None,
    };
    // The policy file sits next to the session folder, outside what the agent can read.
    let policy_file = dir.with_file_name(format!("{}.policy.json", dir.file_name().unwrap_or("session")));
    let system_prompt = crate::run::prompt::assistant_system_prompt(
        &dir,
        &project_summary,
        &read_paths.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        &reference_paths.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        request.web_access,
        match (&cutline, &old_cutline) {
            (Some(c), _) => crate::run::prompt::HeicTool::Still(c),
            (None, Some(c)) => crate::run::prompt::HeicTool::Outdated(c),
            (None, None) => crate::run::prompt::HeicTool::None,
        },
        request.auto_context.as_deref(),
    );
    Ok(Session { dir, spec_path, cutline, read_paths, reference_paths, policy, policy_file, system_prompt })
}

/// Starts one assistant turn with Claude Code. Events arrive on `sink` from a background thread;
/// the last one is always `Finished`.
pub fn start(request: &AssistantRequest, claude: &ClaudeInfo, sink: Arc<dyn AssistantSink>) -> Result<AssistantHandle> {
    let s = prepare_session(request)?;
    let settings = match &request.helper {
        Some(helper) => {
            paths::write_json_atomic(&s.policy_file, &s.policy)?;
            Some(hook_settings(helper, &s.policy_file))
        }
        None => None,
    };
    let mut tools: Vec<String> =
        ["Read", "Edit", "Write", "Glob", "Grep", "AskUserQuestion"].iter().map(|s| s.to_string()).collect();
    if request.web_access {
        tools.extend(["WebSearch".to_string(), "WebFetch".to_string()]);
    }
    if s.cutline.is_some() {
        tools.push("Bash".to_string());
    }
    let options = ClaudeOptions {
        executable: Utf8PathBuf::from(&claude.path),
        working_dir: s.dir.clone(),
        env: {
            let mut e = child_env(claude.login_path.as_deref());
            e.extend(request.extra_env.clone());
            e
        },
        model: request.model.clone(),
        effort: request.effort.clone().filter(|e| claude.effort_levels.contains(e)),
        tools,
        // a Codex thread is never resumed as a Claude session: switching providers starts a
        // separate conversation
        resume_session: request.resume.clone().filter(|r| crate::codex::agent::thread_of(r).is_none()),
        system_prompt_append: s.system_prompt.clone(),
        settings,
        add_dirs: s
            .read_paths
            .iter()
            .chain(s.reference_paths.iter())
            .map(|p| containing_dir(p))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect(),
        max_budget_usd: None,
        log: Some(s.dir.join("claude-last-run.jsonl")),
    };
    // Each turn's log replaces the last one.
    let _ = std::fs::remove_file(s.dir.join("claude-last-run.jsonl"));
    let (process, rx) = ClaudeProcess::start(&options, &request.prompt)?;
    follow(s, request, AgentProcess::Claude(process), rx, sink)
}

/// Starts one assistant turn with Codex (FEAT-spry-alpaca-5RQZ). The same session preparation,
/// prompt context and broker as Claude; Codex works on the session's scratch `spec.md` and its
/// change reaches the editor only through the per-hunk review.
///
/// The recorded thread is resumed only when `request.resume` names it (`codex:<thread>`) and it
/// is the one recorded for this session folder (one per project conversation). A Claude session
/// starts a separate conversation. A thread that can't be resumed is reported in the chat
/// (an `error` event saying the earlier context is lost) and replaced by exactly one new thread,
/// which starts from the current editor text.
pub fn start_codex(
    request: &AssistantRequest,
    codex: &CodexSetup,
    sink: Arc<dyn AssistantSink>,
) -> Result<AssistantHandle> {
    let s = prepare_session(request)?;
    let token = request.resume.as_deref();
    let recorded = crate::codex::agent::recorded_thread(&s.dir);
    let mut lost: Option<String> = None;
    let resume_thread = match token.and_then(crate::codex::agent::thread_of) {
        Some(t) if recorded.as_deref() == Some(t) => Some(t.to_string()),
        Some(t) => {
            // not this conversation's thread: never resumed here
            lost = Some(format!("Codex thread {t} doesn't belong to this conversation"));
            None
        }
        None => None,
    };
    let options = crate::codex::agent::CodexOptions {
        executable: codex.executable.clone(),
        working_dir: s.dir.clone(),
        env: {
            let mut e = child_env(None);
            e.extend(request.extra_env.clone());
            e
        },
        shell_env: Default::default(),
        model: codex.model.clone(),
        effort: crate::codex::agent::codex_effort(request.effort.as_deref()),
        developer_instructions: {
            let note = match request.auto_context {
                Some(_) => {
                    CODEX_ASSISTANT_NOTE.replace(CODEX_REVIEW, "The app applies your change to the document directly.")
                }
                None => CODEX_ASSISTANT_NOTE.to_string(),
            };
            format!("{}{note}", s.system_prompt)
        },
        resume_thread,
        writable_roots: vec![s.dir.clone()],
        web_access: request.web_access,
        log: Some(s.dir.with_file_name(format!("{}.codex-last-run.jsonl", s.dir.file_name().unwrap_or("session")))),
        patch_timeout: None,
    };
    if let Some(log) = &options.log {
        let _ = std::fs::remove_file(log);
    }
    let (process, rx) = crate::codex::agent::CodexProcess::start(&options, &request.prompt)?;
    if let Some(reason) = lost {
        sink.emit(&AssistantEvent::Error { message: lost_context_notice(&reason) });
    }
    follow(s, request, AgentProcess::Codex(process), rx, sink)
}

/// The chat notice for a conversation whose Codex thread couldn't be resumed.
pub fn lost_context_notice(reason: &str) -> String {
    format!(
        "Codex couldn't continue the earlier conversation ({}), so what was said before is lost. A new Codex conversation starts from the spec as it is in the editor now.",
        reason.trim().trim_end_matches('.')
    )
}

/// `existing` reference entries with `adding` appended (BUG-candid-wren-J4VX): absolute,
/// normalized paths (`~` expanded), no duplicates, and nothing inside a folder that is already
/// shared. Relative paths are ignored.
pub fn merge_references(existing: &[String], adding: &[String]) -> Vec<String> {
    let mut out: Vec<String> = existing.to_vec();
    for raw in adding {
        let p = paths::normalize(&paths::expand_tilde(raw.trim()));
        if !p.is_absolute() {
            continue;
        }
        let covered = out.iter().any(|e| {
            let e = Utf8Path::new(e);
            paths::starts_with_path(&p, e) && (paths::starts_with_path(e, &p) || e.is_dir())
        });
        if !covered {
            out.push(p.to_string());
        }
    }
    out
}

/// One reference entry as the Reference tab shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReferenceEntry {
    pub path: String,
    /// `folder`, `file` or `missing`.
    pub kind: String,
}

pub fn reference_entries(entries: &[String]) -> Vec<ReferenceEntry> {
    entries
        .iter()
        .map(|e| {
            let p = Utf8Path::new(e);
            let kind = if p.is_dir() {
                "folder"
            } else if p.exists() {
                "file"
            } else {
                "missing"
            };
            ReferenceEntry { path: e.clone(), kind: kind.into() }
        })
        .collect()
}

/// Places never offered for sharing: system folders (BUG-candid-wren-J4VX).
const UNSHAREABLE_ROOTS: &[&str] = if cfg!(windows) {
    &["C:\\Windows", "C:\\Program Files", "C:\\Program Files (x86)", "C:\\ProgramData"]
} else {
    &["/System", "/Library", "/private", "/usr", "/bin", "/sbin", "/etc", "/dev", "/cores"]
};

/// Whether a folder or file may be offered for sharing: not a system folder, not the user's
/// whole home folder (or anything above it), and not the home folder's Library or hidden
/// entries (keys, credentials). `home` is the user's home folder, when known.
pub fn shareable(p: &Utf8Path, home: Option<&Utf8Path>) -> bool {
    let p = paths::normalize(p);
    if !p.is_absolute() {
        return false;
    }
    // temporary folders are where downloads get unpacked; on macOS they resolve under /private
    let temp: Vec<Utf8PathBuf> = Utf8PathBuf::from_path_buf(std::env::temp_dir())
        .ok()
        .into_iter()
        .flat_map(|t| [paths::canonical_or_normal(&t), t])
        .chain(if cfg!(windows) { vec![] } else { vec!["/tmp".into(), "/private/tmp".into()] })
        .collect();
    let in_temp = temp.iter().any(|t| paths::starts_with_path(&p, t) && p != *t);
    if !in_temp && UNSHAREABLE_ROOTS.iter().any(|r| paths::starts_with_path(&p, Utf8Path::new(r))) {
        return false;
    }
    if let Some(home) = home.map(paths::normalize) {
        if paths::starts_with_path(&home, &p) {
            return false;
        }
        if let Ok(rest) = p.strip_prefix(&home) {
            if let Some(first) = rest.components().next() {
                let first = first.as_str();
                if first.starts_with('.')
                    || first.eq_ignore_ascii_case("Library")
                    || first.eq_ignore_ascii_case("AppData")
                {
                    return false;
                }
            }
        }
    }
    true
}

/// What the app may offer to share for a path the agent was denied reading: the nearest
/// existing folder and, when the path is an existing file, the file. `None` when neither may be
/// offered (system folders, the whole home folder, nothing on disk).
pub fn share_offer(target: &Utf8Path, home: Option<&Utf8Path>) -> Option<AssistantEvent> {
    let target = paths::normalize(target);
    if !target.is_absolute() {
        return None;
    }
    let file = (target.is_file() && shareable(&target, home)).then(|| target.to_string());
    let folder = target.ancestors().find(|a| a.is_dir()).filter(|f| shareable(f, home)).map(|f| f.to_string());
    if file.is_none() && folder.is_none() {
        return None;
    }
    Some(AssistantEvent::ShareRequest { path: target.to_string(), folder, file })
}

/// Follows a turn to its end on a background thread.
fn follow(
    s: Session,
    request: &AssistantRequest,
    process: AgentProcess,
    rx: std::sync::mpsc::Receiver<Incoming>,
    sink: Arc<dyn AssistantSink>,
) -> Result<AssistantHandle> {
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        process: Mutex::new(Some(process.clone())),
        answers: Mutex::new(HashMap::new()),
    });
    let stop = shared.clone();
    let work = match crate::lifecycle::begin(move || stop.stop.store(true, Ordering::SeqCst)) {
        Ok(w) => w,
        Err(e) => {
            process.kill();
            return Err(e);
        }
    };
    let thread_shared = shared.clone();
    let original = request.spec.clone();
    let Session { dir, spec_path, policy, policy_file, .. } = s;
    let thread = std::thread::Builder::new().name("video-studio-assistant".into()).spawn(move || {
        // nothing the turn starts may inherit the caller's blocked signals (BUG-stellar-lily-K8CN)
        crate::platform::unblock_signals();
        let emit = |e: AssistantEvent| sink.emit(&e);
        let mut last_spec = original;
        let mut session: Option<String> = None;
        let mut saw_result = false;
        let mut ok = true;
        let mut stop_sent = false;
        let mut tools: HashMap<String, (String, serde_json::Value)> = HashMap::new();
        let mut pending: HashMap<String, Value> = HashMap::new();
        let mut exit: Option<(i32, String)> = None;
        let home = paths::home_dir();
        let mut offered: std::collections::HashSet<Utf8PathBuf> = std::collections::HashSet::new();
        // a read outside the session: offer to share it, once per path per turn
        let mut offer_share = |tool: &str, input: &Value| {
            if let Some(target) = policy.unreadable_target(tool, input) {
                if offered.insert(paths::normalize(&target)) {
                    if let Some(e) = share_offer(&target, home.as_deref()) {
                        sink.emit(&e);
                    }
                }
            }
        };
        let check_spec = |last: &mut String| {
            if let Ok(now) = std::fs::read_to_string(&spec_path) {
                let now = now.replace("\r\n", "\n");
                if &now != last {
                    *last = now.clone();
                    emit(AssistantEvent::SpecChanged { spec: now });
                }
            }
        };
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Incoming::Event(e)) => match e {
                    StreamEvent::Init { session_id, model, .. } => {
                        if let (true, Some(t)) = (process.is_codex(), crate::codex::agent::thread_of(&session_id)) {
                            crate::codex::agent::record_thread(&dir, t);
                        }
                        session = Some(session_id.clone());
                        emit(AssistantEvent::Started { session_id, model });
                    }
                    StreamEvent::TextDelta(text) => emit(AssistantEvent::TextDelta { text }),
                    StreamEvent::AssistantText(text) => emit(AssistantEvent::Text { text }),
                    StreamEvent::ToolUse { id, name, input } => {
                        tools.insert(id.clone(), (name.clone(), input.clone()));
                        if name != "AskUserQuestion" {
                            let detail = serde_json::to_string_pretty(&input).ok().map(|d| d.chars().take(4000).collect());
                            emit(AssistantEvent::Tool { id, summary: tool_summary(&name, &input, &dir), name, detail });
                        }
                    }
                    StreamEvent::ToolResult { tool_use_id, content, is_error } => {
                        let (name, input) = tools.remove(&tool_use_id).unwrap_or_default();
                        // a call the broker declined: the Blocked event already said so
                        let declined = content == crate::codex::agent::DECLINED_BY_HOST;
                        if name != "AskUserQuestion" && !declined {
                            emit(AssistantEvent::ToolResult {
                                id: tool_use_id,
                                is_error,
                                detail: is_error.then(|| content.chars().take(4000).collect()),
                                text: is_error.then(|| tool_failure(&name, &input, &dir, &content)),
                            });
                        }
                        // with the pre-tool hook, a denied read comes back as a failed call
                        if is_error {
                            offer_share(&name, &input);
                        }
                        if !is_error && matches!(name.as_str(), "Edit" | "Write" | "MultiEdit") {
                            check_spec(&mut last_spec);
                        }
                    }
                    StreamEvent::PermissionRequest { request_id, tool_name, input, .. } => match policy.decide(&tool_name, &input) {
                        Decision::Allow => process.allow(&request_id, &input),
                        Decision::Deny(reason) => {
                            process.deny(&request_id, &format!("{reason} This is blocked by Syncfusion Video Studio."));
                            emit(AssistantEvent::Blocked { reason });
                            offer_share(&tool_name, &input);
                        }
                        Decision::AskUser => {
                            let questions = stream::questions(&input);
                            if questions.is_empty() {
                                process.allow(&request_id, &input);
                            } else {
                                emit(AssistantEvent::Question { id: request_id.clone(), questions });
                                pending.insert(request_id, input);
                            }
                        }
                    },
                    StreamEvent::Result { is_error, text, session_id, subtype, usage } => {
                        saw_result = true;
                        if session_id.is_some() {
                            session = session_id;
                        }
                        let stopping = thread_shared.stop.load(Ordering::SeqCst);
                        let interrupted = subtype.as_deref() == Some("interrupted");
                        if (is_error || subtype.as_deref().map(|s| s != "success" && !(stopping && interrupted)).unwrap_or(false)) && !stopping {
                            ok = false;
                            emit(AssistantEvent::Error { message: friendly_error(&text.unwrap_or_else(|| format!("{} reported an error ({}).", process.name(), subtype.as_deref().unwrap_or("unknown")))) });
                        }
                        if let Some(u) = usage {
                            emit(AssistantEvent::Usage { input_tokens: u.total_input(), output_tokens: u.output_tokens, cost_usd: u.cost_usd, duration_ms: u.duration_ms });
                        }
                        process.finish_input();
                    }
                    StreamEvent::MessageUsage { .. } | StreamEvent::ControlResponse { .. } | StreamEvent::Ignored(_) => {}
                },
                Ok(Incoming::ContextLost { reason, .. }) => {
                    emit(AssistantEvent::Error { message: lost_context_notice(&reason) });
                }
                Ok(Incoming::Exit { code, stderr }) => {
                    exit = Some((code, stderr));
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // Answers to question cards
            let answered: Vec<(String, Option<BTreeMap<String, String>>)> = {
                let mut a = thread_shared.answers.lock().unwrap();
                let ids: Vec<String> = a.keys().filter(|k| pending.contains_key(*k)).cloned().collect();
                ids.into_iter().filter_map(|id| a.remove(&id).map(|v| (id, v))).collect()
            };
            for (id, answer) in answered {
                if let Some(input) = pending.remove(&id) {
                    match answer {
                        Some(answers) => process.allow(&id, &stream::answered_input(&input, &answers)),
                        None => process.deny(&id, "The user dismissed the question. Continue with your best judgement and say what you assumed."),
                    }
                }
            }
            if thread_shared.stop.load(Ordering::SeqCst) && !stop_sent {
                stop_sent = true;
                for id in pending.drain().map(|(id, _)| id).collect::<Vec<_>>() {
                    process.deny(&id, "The user stopped this turn.");
                }
                let p = process.clone();
                std::thread::spawn(move || {
                    p.stop(Duration::from_millis(2500));
                });
            }
        }
        if process.is_running() {
            process.kill();
        }
        check_spec(&mut last_spec);
        let stopped = thread_shared.stop.load(Ordering::SeqCst);
        if !saw_result && !stopped {
            ok = false;
            let (code, stderr) = exit.unwrap_or((-1, String::new()));
            let err = stderr.trim();
            emit(AssistantEvent::Error { message: friendly_error(&if err.is_empty() { format!("{} exited unexpectedly (status {code}).", process.name()) } else { err.to_string() }) });
        }
        let _ = std::fs::remove_file(&policy_file);
        *thread_shared.process.lock().unwrap() = None;
        thread_shared.finished.store(true, Ordering::SeqCst);
        emit(AssistantEvent::Finished { ok: ok && !stopped, stopped, session_id: session });
        drop(work);
    })?;
    Ok(AssistantHandle { shared, thread: Mutex::new(Some(thread)) })
}

// MARK: Diff review

/// One contiguous change between the editor's spec and Claude's version.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hunk {
    /// 0-based index of the first replaced line in the old text.
    pub old_start: usize,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
}

/// Line diff as hunks (longest common subsequence). Texts too large for the table fall back to
/// one hunk covering the changed middle.
pub fn diff_hunks(old: &str, new: &str) -> Vec<Hunk> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let am = &a[prefix..a.len() - suffix];
    let bm = &b[prefix..b.len() - suffix];
    if am.is_empty() && bm.is_empty() {
        return Vec::new();
    }
    let owned = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    if am.len().saturating_mul(bm.len()) > 4_000_000 {
        return vec![Hunk { old_start: prefix, old_lines: owned(am), new_lines: owned(bm) }];
    }
    let (n, m) = (am.len(), bm.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] =
                if am[i] == bm[j] { lcs[at(i + 1, j + 1)] + 1 } else { lcs[at(i + 1, j)].max(lcs[at(i, j + 1)]) };
        }
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut open: Option<Hunk> = None;
    while i < n || j < m {
        if i < n && j < m && am[i] == bm[j] {
            if let Some(h) = open.take() {
                hunks.push(h);
            }
            i += 1;
            j += 1;
            continue;
        }
        let h =
            open.get_or_insert_with(|| Hunk { old_start: prefix + i, old_lines: Vec::new(), new_lines: Vec::new() });
        if j < m && (i == n || lcs[at(i, j + 1)] >= lcs[at(i + 1, j)]) {
            h.new_lines.push(bm[j].to_string());
            j += 1;
        } else {
            h.old_lines.push(am[i].to_string());
            i += 1;
        }
    }
    if let Some(h) = open {
        hunks.push(h);
    }
    hunks
}

/// Applies the accepted hunks to the old text; rejected hunks keep the old lines.
pub fn apply_hunks(old: &str, hunks: &[Hunk], accepted: &[bool]) -> String {
    let lines: Vec<&str> = old.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut pos = 0;
    for (h, take) in hunks.iter().zip(accepted.iter().chain(std::iter::repeat(&false))) {
        if h.old_start < pos || h.old_start > lines.len() {
            continue;
        }
        out.extend(lines[pos..h.old_start].iter().map(|s| s.to_string()));
        let end = (h.old_start + h.old_lines.len()).min(lines.len());
        if *take {
            out.extend(h.new_lines.iter().cloned());
        } else {
            out.extend(lines[h.old_start..end].iter().map(|s| s.to_string()));
        }
        pos = end;
    }
    out.extend(lines[pos..].iter().map(|s| s.to_string()));
    let mut s = out.join("\n");
    if !out.is_empty() && (old.ends_with('\n') || old.is_empty()) {
        s.push('\n');
    }
    s
}

/// The app-side prompt context for a turn: what part of the spec the user is looking at.
pub fn compose_prompt(text: &str, selection: Option<(&str, usize, usize)>, attachments: &[String]) -> String {
    let mut ctx: Vec<String> = Vec::new();
    if let Some((sel, a, b)) = selection {
        ctx.push(format!("- Selected text in spec.md (lines {a}–{b}):\n\n```markdown\n{sel}\n```"));
    }
    if !attachments.is_empty() {
        ctx.push(format!(
            "- Media the user pointed at: {}",
            attachments.iter().map(|m| format!("media:{m}")).collect::<Vec<_>>().join(", ")
        ));
    }
    if ctx.is_empty() {
        text.to_string()
    } else {
        format!("{text}\n\n---\nContext from the editor:\n{}", ctx.join("\n"))
    }
}

/// What a session keeps between turns, stored by the shell next to its scratch folder.
pub fn sessions_dir(library: &Utf8Path, project_id: &str) -> Utf8PathBuf {
    library.join("assistant").join(project_id)
}

/// A `Value` describing the tools a session offers, for the UI's status line.
pub fn tools_description(web_access: bool) -> Value {
    json!({"edit": "spec.md", "shell": false, "web": web_access})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_cover_insert_delete_and_replace() {
        let old = "# Title\n\nIntro line\n\n## Scene 1\n- Duration: 5 s\n\n## Call to action\nGo.\n";
        let new = "# Title\n\nIntro line, sharper\n\n## Scene 1\n- Duration: 5 s\n- Media: media:m-hero\n\nGo.\n";
        let h = diff_hunks(old, new);
        assert_eq!(h.len(), 3, "{h:#?}");
        assert_eq!(
            h[0],
            Hunk { old_start: 2, old_lines: vec!["Intro line".into()], new_lines: vec!["Intro line, sharper".into()] }
        );
        assert_eq!(
            (h[1].old_start, h[1].old_lines.len(), h[1].new_lines.clone()),
            (6, 0, vec!["- Media: media:m-hero".to_string()])
        );
        assert_eq!((h[2].old_lines.clone(), h[2].new_lines.len()), (vec!["## Call to action".to_string()], 0));
        // accepting everything gives Claude's text; nothing gives the old text
        assert_eq!(apply_hunks(old, &h, &[true, true, true]), new);
        assert_eq!(apply_hunks(old, &h, &[false, false, false]), old);
        assert_eq!(apply_hunks(old, &h, &[]), old);
        // per-hunk: take the media line, reject the others
        let mixed = apply_hunks(old, &h, &[false, true, false]);
        assert_eq!(
            mixed,
            "# Title\n\nIntro line\n\n## Scene 1\n- Duration: 5 s\n- Media: media:m-hero\n\n## Call to action\nGo.\n"
        );
        assert!(diff_hunks(old, old).is_empty());
    }

    #[test]
    fn hunks_at_the_edges() {
        let h = diff_hunks("", "new\ntext\n");
        assert_eq!(apply_hunks("", &h, &[true]), "new\ntext\n");
        let h = diff_hunks("a\nb\n", "");
        assert_eq!(apply_hunks("a\nb\n", &h, &[true]), "");
        let h = diff_hunks("a\nb\nc", "x\na\nb\nc\ny");
        assert_eq!(h.len(), 2);
        assert_eq!(apply_hunks("a\nb\nc", &h, &[true, true]), "x\na\nb\nc\ny");
        assert_eq!(apply_hunks("a\nb\nc", &h, &[true, false]), "x\na\nb\nc");
    }

    #[test]
    fn references_merge_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical_or_normal(Utf8Path::from_path(dir.path()).unwrap());
        std::fs::create_dir_all(root.join("docs/sub")).unwrap();
        std::fs::write(root.join("docs/sub/a.md"), "x").unwrap();
        std::fs::write(root.join("readme.md"), "x").unwrap();
        let docs = root.join("docs").to_string();
        let merged = merge_references(
            std::slice::from_ref(&docs),
            &[
                root.join("docs/sub/a.md").to_string(),
                format!("{}/./", docs),
                root.join("readme.md").to_string(),
                root.join("readme.md").to_string(),
                "relative/x".into(),
            ],
        );
        assert_eq!(merged, vec![docs.clone(), root.join("readme.md").to_string()]);
        let kinds: Vec<String> =
            reference_entries(&[docs, root.join("readme.md").to_string(), root.join("gone").to_string()])
                .into_iter()
                .map(|e| e.kind)
                .collect();
        assert_eq!(kinds, ["folder", "file", "missing"]);
    }

    /// BUG-candid-wren-J4VX: what a denied read may offer to share.
    #[test]
    fn share_offers() {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical_or_normal(Utf8Path::from_path(dir.path()).unwrap());
        let home = root.join("home");
        let app = home.join("git/just-note");
        std::fs::create_dir_all(app.join("docs")).unwrap();
        std::fs::write(app.join("README.md"), "x").unwrap();
        std::fs::write(home.join("notes.txt"), "x").unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id"), "x").unwrap();
        let offer = |p: Utf8PathBuf| share_offer(&p, Some(&home));
        let folder_and_file = |e: Option<AssistantEvent>| match e {
            Some(AssistantEvent::ShareRequest { folder, file, .. }) => (folder, file),
            other => panic!("{other:?}"),
        };
        // a file: its folder and the file itself
        assert_eq!(
            folder_and_file(offer(app.join("README.md"))),
            (Some(app.to_string()), Some(app.join("README.md").to_string()))
        );
        // a folder: the folder only; a missing path: its nearest existing folder
        assert_eq!(folder_and_file(offer(app.join("docs"))), (Some(app.join("docs").to_string()), None));
        assert_eq!(folder_and_file(offer(app.join("docs/missing/x.md"))), (Some(app.join("docs").to_string()), None));
        // never the whole home folder, its hidden entries, or system folders
        assert_eq!(folder_and_file(offer(home.join("notes.txt"))), (None, Some(home.join("notes.txt").to_string())));
        assert!(offer(home.clone()).is_none());
        assert!(offer(home.join(".ssh/id")).is_none());
        if !cfg!(windows) {
            assert!(offer("/System/Library/CoreServices".into()).is_none());
            assert!(offer("/".into()).is_none());
            assert!(!shareable("/Library/Preferences".into(), Some(&home)));
            assert!(!shareable("/private/etc/hosts".into(), Some(&home)));
        } else {
            assert!(!shareable("C:\\Windows\\System32".into(), Some(&home)));
            assert!(!shareable("C:\\Program Files\\App".into(), Some(&home)));
        }
    }

    /// BUG-candid-wren-J4VX: a shared file allows exactly that file; a shared folder everything
    /// under it; a shared entry that no longer exists is skipped.
    #[test]
    fn shared_files_and_folders_scope_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical_or_normal(Utf8Path::from_path(dir.path()).unwrap());
        let docs = root.join("docs");
        std::fs::create_dir_all(docs.join("a/b")).unwrap();
        std::fs::write(docs.join("a/b/deep.md"), "x").unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("README.md"), "x").unwrap();
        std::fs::write(app.join("secret.md"), "x").unwrap();
        let gone = root.join("gone");
        let request = AssistantRequest {
            session_dir: root.join("session"),
            spec: String::new(),
            prompt: String::new(),
            model: "sonnet".into(),
            codex_model: None,
            effort: None,
            web_access: false,
            resume: None,
            read_paths: vec![],
            reference_paths: vec![docs.clone(), app.join("README.md"), gone.clone()],
            project_summary: String::new(),
            media: vec![],
            cutline: None,
            helper: None,
            extra_env: BTreeMap::new(),
            auto_context: None,
        };
        let s = prepare_session(&request).unwrap();
        let read = |p: Utf8PathBuf| s.policy.decide("Read", &json!({"file_path": p.to_string()}));
        assert_eq!(read(app.join("README.md")), Decision::Allow);
        assert!(matches!(read(app.join("secret.md")), Decision::Deny(_)), "a sibling of a shared file stays private");
        assert_eq!(read(docs.join("a/b/deep.md")), Decision::Allow);
        assert!(!s.reference_paths.contains(&gone), "a missing entry is skipped");
        assert!(s.system_prompt.contains("shared these files") && s.system_prompt.contains("README.md"));
        assert!(!s.system_prompt.contains("gone"));
    }

    #[test]
    fn prompt_context() {
        assert_eq!(compose_prompt("Tighten this", None, &[]), "Tighten this");
        let p = compose_prompt("Tighten this", Some(("- Duration: 5 s", 6, 6)), &["m-hero".into()]);
        assert!(p.contains("lines 6–6") && p.contains("media:m-hero") && p.starts_with("Tighten this\n\n---"));
    }
}
