use super::*;
use crate::media::{MediaItem, MediaKind};
use crate::validation::FixLink;

struct Fx {
    _dir: tempfile::TempDir,
    lib: camino::Utf8PathBuf,
    settings: Settings,
    platforms: Platforms,
}

impl Fx {
    fn new() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let lib = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        Fx { _dir: dir, lib, settings: Settings::default(), platforms: Platforms::bundled() }
    }
    fn env(&self) -> Env<'_> {
        Env { settings: &self.settings, platforms: &self.platforms, library: &self.lib }
    }
}

fn issue(rule: &str, severity: Severity, kind: &str, target: Option<&str>) -> Issue {
    Issue {
        id: target.map(|t| format!("{rule}:{t}")).unwrap_or(rule.into()),
        rule: rule.into(),
        severity,
        category: if rule.starts_with("spec_") { "spec" } else { "environment" }.into(),
        title: format!("{rule} happened"),
        detail: None,
        fix: Some(FixLink { kind: kind.into(), target: target.map(str::to_string), line: None }),
    }
}

fn report(issues: Vec<Issue>) -> Report {
    let mut r = Report { issues, ..Report::default() };
    r.recount();
    r
}

fn project() -> Project {
    let mut p = Project::new("Launch");
    p.mode = ProjectMode::Auto;
    p.prompt = "A teaser.".into();
    p.spec = "# Launch\n\n## Scene 1: Hook\nText\n".into();
    p.intent.kind = IntentKind::Marketing;
    p.auto.spec_source = source_hash(&p);
    p
}

#[test]
fn old_projects_stay_expert_and_unchanged() {
    let mut p = Project::new("Old");
    let json = p.to_json().unwrap();
    for key in ["\"mode\"", "\"prompt\"", "\"auto\""] {
        assert!(!json.contains(key), "{key} in {json}");
    }
    assert!(Project::from_json(&json).unwrap().mode.is_expert());
    p.mode = ProjectMode::Auto;
    p.prompt = "Make it".into();
    p.auto.media_only = true;
    p.auto.answers.push(Answer { question: "Q".into(), answer: "A".into(), asked: "now".into() });
    let back = Project::from_json(&p.to_json().unwrap()).unwrap();
    assert_eq!((back.mode, &back.prompt, &back.auto), (ProjectMode::Auto, &p.prompt, &p.auto));
    assert!(!back.capture_allowed() && back.app_capture.enabled);
}

#[test]
fn the_spec_goes_stale_with_its_sources() {
    let mut p = project();
    assert!(!is_stale(&p));
    p.media.push(MediaItem::with_path("m-a", MediaKind::Video, "/x/a.mov"));
    assert!(!is_stale(&p), "media without a description says nothing new");
    p.media[0].notes = Some("The CEO speaking".into());
    assert!(is_stale(&p));
    p.auto.spec_source = source_hash(&p);
    answered(&mut p, &[("Length?".to_string(), "30 s".to_string())].into());
    assert!(is_stale(&p));
    p.auto.spec_source = source_hash(&p);
    p.prompt.push('!');
    assert!(is_stale(&p));
}

#[test]
fn the_settings_block_travels_with_the_spec_only() {
    let fx = Fx::new();
    let mut p = Project::new("Launch");
    let mut flow = Flow::default();
    let t = send(&mut p, &mut flow, &fx.env(), " A teaser with my clips only ");
    assert_eq!(p.prompt, "A teaser with my clips only");
    assert!(t.spec.starts_with(OPEN) && t.auto_context.contains("Template:"));
    let file = "# Launch\n\n## Scene 1\nHi\n\n<!-- video-studio\n{\"intent\": {\"kind\": \"marketing\", \"target_length_s\": 30, \"tone\": 5}, \"outputs\": [\"youtube_shorts\"], \"media_only\": true}\n-->\n";
    let w = turn_finished(&mut p, &mut flow, Some(file), true);
    assert_eq!(p.spec, "# Launch\n\n## Scene 1\nHi\n");
    // the bad field is dropped, the others are kept
    assert_eq!(
        (p.intent.kind, p.intent.target_length_s, p.intent.tone.clone()),
        (IntentKind::Marketing, Some(30.0), None)
    );
    assert!(p.auto.media_only && !is_stale(&p) && w.round.is_none());
    assert_eq!(flow.suggested, ["youtube_shorts"]);
    assert_eq!(w.sections, ["Launch", "Scene 1"]);
    // later instructions refine; they don't replace the prompt
    let t = send(&mut p, &mut flow, &fx.env(), "Make it faster");
    assert_eq!(p.prompt, "A teaser with my clips only");
    assert!(!t.auto_context.contains("edited spec.md themselves"));
    p.spec.push_str("\nMy own line\n");
    assert!(send(&mut p, &mut flow, &fx.env(), "Again").auto_context.contains("edited spec.md themselves"));
    // a broken block loses nothing
    let before = p.intent.clone();
    turn_finished(&mut p, &mut flow, Some("# Launch\n\n<!-- video-studio\n{oops\n-->\n"), true);
    assert_eq!((p.spec.as_str(), &p.intent), ("# Launch\n", &before));
}

#[test]
fn findings_are_classed_by_rule() {
    let mut p = project();
    p.media.push(MediaItem::with_path("m-a", MediaKind::Video, "/x/a.mov"));
    p.media.push(MediaItem::with_path("m-a-2", MediaKind::Video, "/x/b.mov"));
    p.prompt = "Open with ![b](media:m-a-2)".into();
    let b = |rule: &str, kind: &str, t: Option<&str>| classify(&p, &issue(rule, Severity::Blocker, kind, t));
    for rule in [
        "claude_missing",
        "claude_unsupported",
        "claude_signed_out",
        "git_bash_missing",
        "codex_missing",
        "codex_signed_out",
        "cutline_missing",
        "cutline_stale",
        "cutline_doctor",
        "cartesia_key_missing",
        "eleven_key_missing",
        "eleven_key_rejected",
        "eleven_credits_low",
        "budget_eleven_cap",
        "output_folder_unwritable",
        "disk_space",
    ] {
        assert_eq!(b(rule, "settings", None), Class::Critical, "{rule}");
    }
    assert_eq!(b("media_missing", "media", Some("m-a-2")), Class::Critical, "the prompt asks for it");
    assert_eq!(b("media_missing", "media", Some("m-a")), Class::Fixable);
    for rule in ["spec_unresolved_media", "intent_unset", "output_duration_limit", "brand_color_invalid"] {
        assert_eq!(b(rule, "spec", None), Class::Fixable, "{rule}");
    }
    let w = |rule: &str| classify(&p, &issue(rule, Severity::Warning, "spec", None));
    assert_eq!(w("capture_permission"), Class::Critical);
    assert_eq!(w("spec_vo_too_long"), Class::Fixable);
    for rule in ["output_aspect", "disk_space", "eleven_key_missing", "media_missing", "voice_unset"] {
        assert_eq!(w(rule), Class::Note, "{rule}");
    }
}

#[test]
fn warnings_are_fixed_while_a_critical_issue_is_open_and_a_round_can_be_undone() {
    let fx = Fx::new();
    let (mut p, mut flow) = (project(), Flow::default());
    p.media.push(MediaItem::with_path("m-a", MediaKind::Video, "/x/hero.mov"));
    p.prompt = "Show hero.mov".into();
    let missing = issue("media_missing", Severity::Blocker, "media", Some("m-a"));
    let long = issue("spec_vo_too_long", Severity::Warning, "spec", None);
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![missing.clone(), long.clone()]));
    assert_eq!((c.next, c.cards.len(), c.cards[0].button.as_str()), (Next::Fix, 1, "Relink…"));
    assert!(c.fix.unwrap().prompt.contains("spec_vo_too_long") && c.start.is_none());
    let before = p.spec.clone();
    let w = turn_finished(&mut p, &mut flow, Some("# Launch\n\nShorter\n"), true);
    assert_eq!(w.round.as_ref().unwrap().summary, "Fixed 1 issue");
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![missing.clone()]));
    assert_eq!((c.next, c.cards.len()), (Next::Blocked, 1));
    // relinked: the card is resolved and the Start card follows by itself
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![]));
    assert_eq!((c.next, c.resolved.len()), (Next::Start, 1));
    assert!(undo(&mut p, &mut flow, &w.round.unwrap().at));
    assert_eq!(p.spec, before);
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![long.clone()]));
    assert_eq!(c.next, Next::Start, "an undone fix isn't made again");
    assert!(c.start.unwrap().notes.iter().any(|n| n.contains("spec_vo_too_long")));
}

#[test]
fn after_three_rounds_a_fallback_is_applied() {
    let fx = Fx::new();
    let (mut p, mut flow) = (project(), Flow::default());
    p.media.push(MediaItem::with_path("m-a", MediaKind::Video, "/x/hero.mov"));
    p.spec = "# Launch\n\n- **Media:** ![the hero](media:m-a)\n".into();
    let mut validate = |q: &Project| {
        let gone = q.media.iter().any(|m| m.id == "m-a");
        report(gone.then(|| issue("media_missing", Severity::Blocker, "media", Some("m-a"))).into_iter().collect())
    };
    for round in 1..=MAX_ROUNDS {
        let c = check(&mut p, &mut flow, &fx.env(), false, &mut validate);
        assert_eq!((c.next, flow.rounds), (Next::Fix, round));
        turn_finished(&mut p, &mut flow, None, true);
    }
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut validate);
    assert_eq!(c.next, Next::Start);
    assert!(c.start.unwrap().notes[0].contains("hero.mov couldn't be used") && c.cards.is_empty());
    assert_eq!(p.spec, "# Launch\n\n- **Media:** the hero\n");

    // no fallback: a Critical card says so, and Start isn't offered
    flow.rounds = MAX_ROUNDS;
    let stuck = issue("spec_strange", Severity::Blocker, "spec", None);
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![stuck.clone()]));
    assert_eq!((c.next, c.cards.len()), (Next::Blocked, 1));
    assert!(c.cards[0].detail.contains("tried to fix this 3 times"));
}

#[test]
fn recording_permissions_are_waived_for_media_only() {
    use crate::validation::{validate, FakeEnv, ValidateInput};
    let fx = Fx::new();
    let (mut p, mut flow) = (project(), Flow::default());
    p.spec =
        "# Launch\n\n## Scene 1: Demo\n- **Duration:** 8 s\n- **Record:** Safari\n\n## Call to action\nTry it\n".into();
    let env = FakeEnv {
        capture: Some(crate::capture::Permissions { supported: true, ..Default::default() }),
        ..FakeEnv::default()
    };
    let models = crate::models::ModelList::load(&fx.lib);
    let mut run = |q: &Project| {
        let mut r = validate(&ValidateInput {
            project: q,
            project_path: None,
            run_config: q.run_config(RUN_CONFIG),
            kind: RunKind::Production,
            settings: &fx.settings,
            platforms: &fx.platforms,
            models: &models,
            library: &fx.lib,
            resolutions: &[],
            env: &env,
            output_override: Some(&fx.lib),
        });
        // only what this test is about
        r.issues.retain(|i| i.rule.starts_with("capture"));
        r.recount();
        r
    };
    if cfg!(windows) {
        return;
    }
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut run);
    let targets: Vec<&str> = c.cards.iter().filter_map(|c| c.target.as_deref()).collect();
    assert_eq!((c.next, targets), (Next::Blocked, vec!["screen_recording", "accessibility", "automation"]));
    // "just use my media": the cards go away without counting as resolved
    p.auto.media_only = true;
    p.spec = "# Launch\n\n## Scene 1: Clip\n- **Duration:** 8 s\n".into();
    let c = check(&mut p, &mut flow, &fx.env(), false, &mut run);
    assert_eq!((c.next, c.cards.len(), c.resolved.len()), (Next::Start, 0, 0));
    // without recordings in the spec nothing is asked either
    p.auto.media_only = false;
    assert!(check(&mut p, &mut flow, &fx.env(), false, &mut run).cards.is_empty());
}

#[test]
fn start_writes_the_auto_run_config_and_revises_after_a_success() {
    let fx = Fx::new();
    let (mut p, mut flow) = (project(), Flow::default());
    flow.suggested = vec!["youtube_shorts".into(), "no_such_output".into()];
    let Start::Launch { run_config, revise } = start(&mut p, &mut flow, &fx.env()) else { panic!() };
    assert_eq!((run_config.as_str(), revise), (RUN_CONFIG, None));
    let rc = p.run_config(RUN_CONFIG).unwrap().clone();
    assert_eq!((rc.name.as_str(), rc.outputs.len(), rc.dry_run_first), ("Auto", 1, false));
    flow.choice.outputs = Some(vec!["linkedin".into(), rc.outputs[0].clone()]);
    flow.choice.credit_cap = Some(9);
    start(&mut p, &mut flow, &fx.env());
    let rc2 = p.run_config(RUN_CONFIG).unwrap();
    assert_eq!((rc2.outputs.len(), rc2.eleven_credit_cap, p.run_configs.len()), (2, 9, 1));

    p.runs.push(
        serde_json::from_value(serde_json::json!({"id": "r1", "run_config": RUN_CONFIG, "kind": "production",
            "folder": "/x", "status": "succeeded", "started": "2026-12-04T00:00:00Z"}))
        .unwrap(),
    );
    send(&mut p, &mut flow, &fx.env(), "Make it shorter");
    let Start::Launch { revise: Some(r), .. } = start(&mut p, &mut flow, &fx.env()) else { panic!() };
    assert!(r.previous_run == "r1" && r.feedback.contains("Make it shorter"));
    assert_eq!(p.run_config(RUN_CONFIG).unwrap().outputs.len(), 2, "the previous choices are kept");

    // a stale spec is updated first, then launched without pressing Start again
    p.prompt.push_str(" In blue.");
    assert!(matches!(start(&mut p, &mut flow, &fx.env()), Start::Update(_)));
    turn_finished(&mut p, &mut flow, None, true);
    assert_eq!(check(&mut p, &mut flow, &fx.env(), false, &mut |_| report(vec![])).next, Next::Launch);
    assert!(matches!(start(&mut p, &mut flow, &fx.env()), Start::Launch { .. }));
}

#[test]
fn only_critical_questions_reach_the_user_during_a_run() {
    let q = |header: Option<&str>, text: &str| Question {
        question: text.into(),
        header: header.map(str::to_string),
        options: vec![],
        multi_select: false,
    };
    assert!(is_critical_question(&[q(Some("Critical"), "The key was refused")]));
    assert!(is_critical_question(&[q(None, "Critical: allow Screen Recording?")]));
    assert!(!is_critical_question(&[q(Some("Music"), "How critical is the music?")]));
    assert!(claim("p", "a") && claim("p", "a") && !claim("p", "b"));
    release("p", "b");
    assert!(!claim("p", "b"));
    release("p", "a");
    assert!(claim("p", "b"));
}
