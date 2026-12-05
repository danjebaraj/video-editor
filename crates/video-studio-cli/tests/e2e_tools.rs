//! End-to-end tests of the smaller commands and of the core APIs the app uses directly:
//! list / relink on a moved project, the ElevenLabs helper against a fake server, the hook, the
//! spec assistant with per-hunk review, answering questions in a run, and Revise.

// The fakes run commands through `sh`, as Claude Code does on macOS and Linux, and through Git
// Bash on Windows, as Claude Code does there.

mod common;

use std::collections::BTreeMap;
use std::io::Write;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use camino::{Utf8Path, Utf8PathBuf};
use common::*;
use serde_json::{json, Value};
use video_studio_core::assistant::{self, AssistantEvent, AssistantRequest, AssistantSink};
use video_studio_core::claude::broker::{Mode, Policy};
use video_studio_core::claude::locate::{ClaudeInfo, CutlineInfo};
use video_studio_core::eleven::HelperContext;
use video_studio_core::models::ModelList;
use video_studio_core::platform::NoFileRefs;
use video_studio_core::presets::Platforms;
use video_studio_core::project::{RunKind, RunStatus};
use video_studio_core::run::events::{EventKind, MemorySink};
use video_studio_core::run::prepare::Revise;
use video_studio_core::run::{start_run, RunEnv, RunRequest};
use video_studio_core::settings::Settings;

#[test]
fn list_and_relink_a_project_moved_to_a_new_machine() {
    let w = World::new();
    // more media, then everything moves: the footage to another volume, the project elsewhere
    std::fs::create_dir_all(w.root.join("footage/music")).unwrap();
    std::fs::write(w.root.join("footage/music/track.wav"), b"music bytes").unwrap();
    std::fs::write(w.root.join("footage/logo.png"), b"png bytes").unwrap();
    w.edit_project(|p| {
        video_studio_core::media::add_folder(p, Some(&w.project), &w.root.join("footage"), None, &NoFileRefs).unwrap();
    });
    let listing = w.run(&["list", w.project.as_str()]);
    assert_eq!(listing.status.code(), Some(0));
    let text = stdout(&listing);
    assert!(
        text.contains("Social pack")
            && text.contains("YouTube Shorts  1080×1920 9:16 (shorts)")
            && text.contains("ok       m-hero")
            && text.contains("m-track"),
        "{text}"
    );

    std::fs::create_dir_all(w.root.join("Volumes/Work")).unwrap();
    std::fs::rename(w.root.join("footage"), w.root.join("Volumes/Work/footage")).unwrap();
    std::fs::create_dir_all(w.root.join("new-home")).unwrap();
    let moved = w.root.join("new-home/launch.cutproj");
    std::fs::rename(&w.project, &moved).unwrap();
    let j: Value = serde_json::from_str(&stdout(&w.run(&["list", moved.as_str(), "--json"]))).unwrap();
    assert!(j["media"].as_array().unwrap().iter().all(|m| m["status"] == "missing"), "{j}");
    assert_eq!(j["run_configs"][0]["outputs"].as_array().unwrap().len(), 2);

    // a prefix rewrite: shown first, saved only with --write
    let prefix = format!("{}={}", w.root, w.root.join("Volumes/Work"));
    let dry = w.run(&["relink", moved.as_str(), "--prefix", &prefix]);
    assert_eq!(dry.status.code(), Some(0), "{}", stdout(&dry));
    assert!(stdout(&dry).contains("3 relinked, 0 still missing.") && stdout(&dry).contains("Nothing was saved"));
    let still: Value = serde_json::from_str(&stdout(&w.run(&["list", moved.as_str(), "--json"]))).unwrap();
    assert!(
        still["media"].as_array().unwrap().iter().all(|m| m["status"] == "missing"),
        "nothing was written without --write"
    );
    // one file is renamed on the way: only a folder search (by fingerprint) finds it
    std::fs::rename(w.root.join("Volumes/Work/footage/logo.png"), w.root.join("Volumes/Work/footage/brand-logo.png"))
        .unwrap();
    let partial = w.run(&["relink", moved.as_str(), "--prefix", &prefix, "--json"]);
    assert_eq!(partial.status.code(), Some(1), "one item is still missing");
    let pj: Value = serde_json::from_str(&stdout(&partial)).unwrap();
    assert_eq!(pj["still_missing"], json!(["m-logo"]));
    let search = w.run(&["relink", moved.as_str(), "--search", w.root.join("Volumes").as_str(), "--write"]);
    assert_eq!(search.status.code(), Some(0), "{}", stdout(&search));
    assert!(
        stdout(&search).contains("relinked  m-logo")
            && stdout(&search).contains("brand-logo.png")
            && stdout(&search).contains("Saved")
    );
    let after: Value = serde_json::from_str(&stdout(&w.run(&["list", moved.as_str(), "--json"]))).unwrap();
    assert!(after["media"].as_array().unwrap().iter().all(|m| m["status"] == "ok"), "{after}");
    let p = video_studio_core::project::Project::load(&moved).unwrap();
    assert_eq!(p.media_by_id("m-hero").unwrap().paths.relative.as_deref(), Some("../Volumes/Work/footage/hero.mov"));
}

#[test]
fn new_creates_a_project_from_the_intent_template() {
    let w = World::new();
    let path = w.root.join("demo.cutproj");
    let o = w.run(&[
        "new",
        path.as_str(),
        "--intent",
        "product_demo",
        "--name",
        "Grid demo",
        "--media",
        w.root.join("footage").as_str(),
    ]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let p = video_studio_core::project::Project::load(&path).unwrap();
    assert!(p.spec.starts_with("# Grid demo: product demo\n"));
    assert_eq!(
        p.output_configs.iter().map(|o| o.preset.as_str()).collect::<Vec<_>>(),
        vec!["youtube_1080p", "linkedin"]
    );
    assert_eq!((p.run_configs.len(), p.media.len()), (1, 1));
    assert_eq!(w.run(&["new", path.as_str()]).status.code(), Some(2), "an existing file isn't overwritten");
    // the template's placeholders are warnings, not blockers
    let v = w.run(&["validate", path.as_str(), "--config", "Default"]);
    assert_eq!(v.status.code(), Some(1), "{}", stdout(&v));
    assert!(stdout(&v).contains("Placeholder text"));
}

fn helper_context(w: &World, url: &str, cap: u64, mode: Mode) -> (Utf8PathBuf, Utf8PathBuf) {
    let run = w.root.join("run");
    std::fs::create_dir_all(run.join("logs")).unwrap();
    let ctx = HelperContext {
        run_id: "run_t".into(),
        run_folder: run.clone(),
        mode,
        logs_dir: run.join("logs"),
        cutline: Some(FAKE_CUTLINE.into()),
        credit_cap: cap,
        cache_dir: w.lib.join("cache/eleven"),
        cache_limit_bytes: 0,
        default_voice: Some("v1".into()),
        default_voice_settings: None,
        default_model: None,
        voice_preference: Default::default(),
        voice_gender: Default::default(),
        voice_provider: Default::default(),
        cartesia_base_url: None,
        cartesia_test_key: None,
        base_url: Some(url.to_string()),
        test_api_key: None,
        capture: Some(Default::default()),
        relay_dir: None,
    };
    let file = w.root.join("context.json");
    std::fs::write(&file, serde_json::to_string(&ctx).unwrap()).unwrap();
    (run, file)
}

/// From a run's log: six passages voiced one request at a time came back at six different
/// paces. Each request now carries its neighbours' text, which ElevenLabs reads as context —
/// on the models that take it (before v3); those that perform audio tags don't.
#[test]
fn a_passage_is_voiced_with_its_neighbours_as_context() {
    let w = World::new();
    let server = fake_eleven();
    let (run, ctx) = helper_context(&w, &server.url, 1000, Mode::Production);
    let eleven = |args: &[&str]| {
        let mut full = vec!["eleven"];
        full.extend_from_slice(args);
        w.command(&full).env("VIDEO_STUDIO_RUN_CONTEXT", ctx.as_str()).current_dir(&run).output().unwrap()
    };
    for (name, text) in [("vo1", "Your app needs a chart."), ("vo2", "Drop one in."), ("vo3", "Start today.")] {
        std::fs::write(run.join(format!("{name}.txt")), text).unwrap();
    }
    let middle = eleven(&[
        "tts",
        "--model",
        "eleven_multilingual_v2",
        "--text-file",
        "vo2.txt",
        "--before-file",
        "vo1.txt",
        "--after-file",
        "vo3.txt",
        "--out",
        "vo2.mp3",
    ]);
    assert_eq!(middle.status.code(), Some(0), "{}", stderr(&middle));
    // only the passage itself is paid for
    assert_eq!(stdout(&middle).trim(), "audio/vo2.mp3 (12 credits; 12 of 1000 used in this run)");
    assert_eq!(
        std::fs::read_to_string(run.join("audio/vo2.mp3")).unwrap(),
        "FAKE-MP3 voice text: Drop one in. [previous: Your app needs a chart.] [next: Start today.]"
    );
    // the neighbours are part of the request: the same text alone is a different take
    let alone =
        eleven(&["tts", "--model", "eleven_multilingual_v2", "--text-file", "vo2.txt", "--out", "vo2-alone.mp3"]);
    assert!(stdout(&alone).contains("(12 credits; 24 of 1000"), "{}", stdout(&alone));
    let log = ndjson(&run.join("logs/eleven.ndjson"));
    assert_eq!(log[0]["request"]["before"], "Your app needs a chart.");
    assert_eq!(log[0]["request"]["after"], "Start today.");
    assert!(log[1]["request"].get("before").is_none());
    // another take: same text, voice and settings, a new reading (and a new charge)
    let retake = eleven(&[
        "tts",
        "--model",
        "eleven_multilingual_v2",
        "--text-file",
        "vo2.txt",
        "--take",
        "2",
        "--out",
        "vo2-take2.mp3",
    ]);
    assert!(stdout(&retake).contains("(12 credits; 36 of 1000"), "{}", stdout(&retake));
    assert_eq!(
        std::fs::read_to_string(run.join("audio/vo2-take2.mp3")).unwrap(),
        "FAKE-MP3 voice text: Drop one in. [take 2]"
    );
    let missing = eleven(&["tts", "--text-file", "vo2.txt", "--before-file", "nope.txt", "--out", "x.mp3"]);
    assert!(stderr(&missing).contains("couldn't read nope.txt"), "{}", stderr(&missing));
    // the default model (Eleven v4) performs audio tags, so they go out; it takes no neighbours,
    // and the neighbours' own tags never would
    std::fs::write(run.join("vo1.txt"), "[curious] Your app needs a chart?").unwrap();
    std::fs::write(run.join("vo2t.txt"), "[confident] Drop one in. <break time=\"1s\"/>").unwrap();
    let tagged = eleven(&["tts", "--text-file", "vo2t.txt", "--before-file", "vo1.txt", "--out", "vo2-tagged.mp3"]);
    assert_eq!(tagged.status.code(), Some(0), "{}", stderr(&tagged));
    assert_eq!(
        std::fs::read_to_string(run.join("audio/vo2-tagged.mp3")).unwrap(),
        "FAKE-MP3 voice text: [confident] Drop one in."
    );
    // a model before v3 would read the tags aloud: they are taken out
    let plain = eleven(&[
        "tts",
        "--model",
        "eleven_multilingual_v2",
        "--text-file",
        "vo2t.txt",
        "--before-file",
        "vo1.txt",
        "--out",
        "vo2-plain.mp3",
    ]);
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    assert_eq!(
        std::fs::read_to_string(run.join("audio/vo2-plain.mp3")).unwrap(),
        "FAKE-MP3 voice text: Drop one in. [previous: Your app needs a chart?]"
    );
}

/// Settings › Voice set to Cartesia: the same helper commands reach Cartesia for the voice and
/// its list of voices, under the same budget, cache and log; music stays with ElevenLabs.
#[test]
fn cartesia_speaks_the_voice_over_through_the_same_helper() {
    let w = World::new();
    let server = fake_eleven();
    let (run, ctx_file) = helper_context(&w, &server.url, 1000, Mode::Production);
    let mut ctx: HelperContext = serde_json::from_str(&std::fs::read_to_string(&ctx_file).unwrap()).unwrap();
    ctx.voice_provider = video_studio_core::eleven::VoiceProvider::Cartesia;
    ctx.cartesia_base_url = Some(server.url.clone());
    ctx.default_voice = Some("c1".into());
    // the brand's ElevenLabs settings: only their speed means anything to Cartesia
    ctx.default_voice_settings = Some(serde_json::json!({"stability": 0.5, "speed": 1.03}));
    std::fs::write(&ctx_file, serde_json::to_string(&ctx).unwrap()).unwrap();
    let secrets_file = w.root.join("secrets.json");
    let eleven = |args: &[&str]| {
        let mut full = vec!["eleven"];
        full.extend_from_slice(args);
        w.command(&full)
            .env("VIDEO_STUDIO_RUN_CONTEXT", ctx_file.as_str())
            .env("VIDEO_STUDIO_TEST_SECRETS", secrets_file.as_str())
            .current_dir(&run)
            .output()
            .unwrap()
    };
    std::fs::write(run.join("vo.txt"), "Meet the fastest way to ship.\n").unwrap();
    // no Cartesia key yet: the helper says where to add one, and nothing is charged
    let no_key = eleven(&["tts", "--text-file", "vo.txt", "--out", "vo.mp3"]);
    assert_ne!(no_key.status.code(), Some(0));
    assert!(stderr(&no_key).contains("No Cartesia API key is set"), "{}", stderr(&no_key));
    std::fs::write(&secrets_file, r#"{"cartesia-api-key": "test-key"}"#).unwrap();

    let tts = eleven(&["tts", "--text-file", "vo.txt", "--out", "vo.mp3"]);
    assert_eq!(tts.status.code(), Some(0), "{}", stderr(&tts));
    assert_eq!(stdout(&tts).trim(), "audio/vo.mp3 (29 credits; 29 of 1000 used in this run)");
    assert_eq!(
        std::fs::read_to_string(run.join("audio/vo.mp3")).unwrap(),
        r#"FAKE-CARTESIA voice c1 model sonic-3.6 text: Meet the fastest way to ship. [{"speed":1.03}]"#
    );
    assert_eq!(server.count("/tts/bytes"), 1);
    assert_eq!(server.count("/v1/text-to-speech"), 0, "ElevenLabs isn't asked for the voice");
    // Cartesia's own settings, and the cache
    let own = eleven(&[
        "tts",
        "--text-file",
        "vo.txt",
        "--settings",
        r#"{"speed": 1.1, "emotion": "excited"}"#,
        "--out",
        "vo-b.mp3",
    ]);
    assert_eq!(own.status.code(), Some(0), "{}", stderr(&own));
    assert!(std::fs::read_to_string(run.join("audio/vo-b.mp3"))
        .unwrap()
        .ends_with(r#"[{"emotion":"excited","speed":1.1}]"#));
    let again = eleven(&["tts", "--text-file", "vo.txt", "--out", "vo-copy.mp3"]);
    assert!(stdout(&again).contains("from cache"), "{}", stdout(&again));
    assert_eq!(server.count("/tts/bytes"), 2);

    // the list of voices is Cartesia's, narrowed and printed like the other
    let voices = stdout(&eleven(&["voices", "--gender", "female"]));
    let lines: Vec<&str> = voices.lines().collect();
    assert!(lines[0].starts_with("# Cartesia female voices"), "{voices}");
    assert_eq!(lines[1], "c1  Skylar  (female)  [library]  used 3×  — Approachable narrator");
    assert_eq!(lines.len(), 2, "{voices}");
    assert!(stdout(&eleven(&["voices"])).contains("c2  Ronan  (male)  [yours]"));

    // music is still ElevenLabs, which has no key here
    let music = eleven(&["music", "--prompt", "calm", "--length", "5", "--out", "bed.mp3"]);
    assert!(stderr(&music).contains("No ElevenLabs API key is set"), "{}", stderr(&music));
    let log = ndjson(&run.join("logs/eleven.ndjson"));
    assert_eq!(log[0]["request"]["model"], "sonic-3.6");
    assert!(!std::fs::read_to_string(run.join("logs/eleven.ndjson")).unwrap().contains("test-key"));
}

#[test]
fn eleven_helper_budget_cache_and_logging() {
    let w = World::new();
    let server = fake_eleven();
    let (run, ctx) = helper_context(&w, &server.url, 60, Mode::Production);
    let eleven = |args: &[&str]| {
        let mut full = vec!["eleven"];
        full.extend_from_slice(args);
        w.command(&full).env("VIDEO_STUDIO_RUN_CONTEXT", ctx.as_str()).current_dir(&run).output().unwrap()
    };
    // outside a run the helper refuses
    let outside = w.run(&["eleven", "voices"]);
    assert_eq!(outside.status.code(), Some(126));
    assert!(stderr(&outside).contains("only works inside a Syncfusion Video Studio run"));

    std::fs::write(run.join("vo.txt"), "Meet the fastest way to ship.\n").unwrap();
    let quote = eleven(&["quote", "tts", "--text-file", "vo.txt"]);
    assert_eq!(stdout(&quote).trim(), "about 29 credits (0 of 60 used in this run, 60 left)");
    assert_eq!(server.count("/v1/text-to-speech"), 0, "a quote generates nothing");
    // the brand's default voice is used when none is given
    let tts = eleven(&["tts", "--text-file", "vo.txt", "--out", "scene1.mp3"]);
    assert_eq!(tts.status.code(), Some(0), "{}", stderr(&tts));
    assert_eq!(stdout(&tts).trim(), "audio/scene1.mp3 (29 credits; 29 of 60 used in this run)");
    assert_eq!(
        std::fs::read_to_string(run.join("audio/scene1.mp3")).unwrap(),
        "FAKE-MP3 voice text: Meet the fastest way to ship."
    );
    assert!(server.requests.lock().unwrap().iter().any(|r| r.contains("/v1/text-to-speech/v1?")));
    // identical request: cache hit, no API call, 0 credits
    let again = eleven(&["tts", "--text-file", "vo.txt", "--out", "scene1-copy.mp3"]);
    assert_eq!(stdout(&again).trim(), "audio/scene1-copy.mp3 (from cache, 0 credits; 29 of 60 used in this run)");
    assert_eq!(server.count("/v1/text-to-speech"), 1);
    // a call that would pass the cap fails with a message Claude can act on
    let over = eleven(&[
        "tts",
        "--voice",
        "v2",
        "--text",
        "This second line is long enough to pass the cap.",
        "--out",
        "scene2.mp3",
    ]);
    assert_eq!(over.status.code(), Some(3));
    assert!(
        stderr(&over).contains("about 48 credits")
            && stderr(&over).contains("used 29 of its 60 credit cap (31 left)")
            && stderr(&over).contains("Shorten the text"),
        "{}",
        stderr(&over)
    );
    assert_eq!(server.count("/v1/text-to-speech"), 1, "the API isn't called for a refused request");
    assert!(!run.join("audio/scene2.mp3").exists());
    // a shorter text fits
    let fits = eleven(&["tts", "--voice", "v2", "--text", "Short line.", "--out", "scene2.mp3"]);
    assert_eq!(stdout(&fits).trim(), "audio/scene2.mp3 (11 credits; 40 of 60 used in this run)");
    // sound effects, transcripts and voices; music is over the remaining budget
    assert!(stderr(&eleven(&["music", "--prompt", "calm piano", "--length", "30", "--out", "bed.mp3"]))
        .contains("about 900 credits"));
    assert_eq!(eleven(&["sfx", "--prompt", "whoosh", "--length", "0.4", "--out", "whoosh.mp3"]).status.code(), Some(0));
    assert_eq!(
        eleven(&["sfx", "--prompt", "whoosh", "--length", "90", "--out", "long.mp3"]).status.code(),
        Some(1),
        "length is checked"
    );
    let voices = stdout(&eleven(&["voices", "--search", "narrator"]));
    // Settings' defaults: either gender, voices this app has used before at the top
    let lines: Vec<&str> = voices.lines().collect();
    assert!(lines[0].starts_with("# voices of either gender; voices used in earlier videos first"), "{voices}");
    assert_eq!(lines[1], "v1  Aria  (female)  [premade]  used 2×  — Warm narrator", "the most used voice leads");
    assert_eq!(lines[2], "v2  Bram  (male)  [premade]  used 1×");
    let female = stdout(&eleven(&["voices", "--gender", "female", "--prefer", "latest"]));
    assert!(
        female.contains("v1  Aria") && !female.contains("Bram") && female.contains("most recently added"),
        "{female}"
    );
    assert_eq!(eleven(&["voices", "--gender", "robot"]).status.code(), Some(1));
    // out paths can't leave the run folder
    let escape = eleven(&["tts", "--text", "Hi", "--out", "../../stolen.mp3"]);
    assert_eq!(escape.status.code(), Some(126));
    assert!(stderr(&escape).contains("inside the run folder"));
    // every call is logged, and the key never appears
    let log = ndjson(&run.join("logs/eleven.ndjson"));
    let rows: Vec<(String, bool, u64, String)> = log
        .iter()
        .map(|l| {
            (
                l["command"].as_str().unwrap().to_string(),
                l["ok"].as_bool().unwrap(),
                l["credits"].as_u64().unwrap(),
                l["cache"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(rows[0], ("tts".into(), true, 29, "miss".into()));
    assert_eq!(rows[1], ("tts".into(), true, 0, "hit".into()));
    assert_eq!((rows[2].1, rows[2].2), (false, 0));
    assert_eq!(rows[3], ("tts".into(), true, 11, "miss".into()));
    assert!(
        log[0]["request"]["text"].as_str().unwrap().contains("fastest way")
            && Utf8Path::new(log[0]["out"].as_str().unwrap()).ends_with("audio/scene1.mp3")
            && log[0]["response"]["request_id"] == "req-test"
    );
    assert!(!std::fs::read_to_string(run.join("logs/eleven.ndjson")).unwrap().contains("test-key"));

    // scribe with enough budget, in a fresh run context
    let (run2, ctx2) = {
        std::fs::remove_dir_all(&run).unwrap();
        helper_context(&w, &server.url, 10_000, Mode::Production)
    };
    std::fs::create_dir_all(run2.join("audio")).unwrap();
    std::fs::write(run2.join("audio/vo.mp3"), b"audio").unwrap();
    let scribe = w
        .command(&["eleven", "scribe", "--in", "audio/vo.mp3", "--out", "vo.json"])
        .env("VIDEO_STUDIO_RUN_CONTEXT", ctx2.as_str())
        .current_dir(&run2)
        .output()
        .unwrap();
    assert_eq!(scribe.status.code(), Some(0), "{}", stderr(&scribe));
    let words: Value = serde_json::from_str(&std::fs::read_to_string(run2.join("audio/vo.json")).unwrap()).unwrap();
    assert_eq!(words["words"][1]["text"], "there");

    // a wrong key is reported from the API's own message; no key at all is explained
    std::fs::write(&w.secrets, json!({"elevenlabs-api-key": "wrong"}).to_string()).unwrap();
    let bad = w
        .command(&["eleven", "tts", "--text", "Fresh text", "--out", "x.mp3"])
        .env("VIDEO_STUDIO_RUN_CONTEXT", ctx2.as_str())
        .current_dir(&run2)
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(stderr(&bad).trim(), "ElevenLabs returned 401 (the API key was rejected): Invalid API key");
    std::fs::write(&w.secrets, "{}").unwrap();
    let none = w
        .command(&["eleven", "tts", "--text", "Fresh text", "--out", "x.mp3"])
        .env("VIDEO_STUDIO_RUN_CONTEXT", ctx2.as_str())
        .current_dir(&run2)
        .output()
        .unwrap();
    assert!(stderr(&none).contains("No ElevenLabs API key is set"));
}

#[test]
fn secret_command_stores_masks_and_tests_the_key() {
    let mut w = World::new();
    let server = fake_eleven();
    w.eleven_url = Some(server.url.clone());
    std::fs::write(&w.secrets, "{}").unwrap();
    assert!(stdout(&w.run(&["secret", "status"])).contains("No ElevenLabs key is stored."));
    let mut set = w.command(&["secret", "set"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    set.stdin.take().unwrap().write_all(b"test-key\n").unwrap();
    assert!(set.wait().unwrap().success());
    let status = stdout(&w.run(&["secret", "status", "--json"]));
    assert_eq!(serde_json::from_str::<Value>(&status).unwrap(), json!({"present": true, "masked": "••••-key"}));
    assert!(!status.contains("test-key"), "the key is only ever shown masked");
    let test: Value = serde_json::from_str(&stdout(&w.run(&["secret", "test", "--json"]))).unwrap();
    assert_eq!((test["ok"].as_bool(), test["remaining"].as_u64()), (Some(true), Some(99_000)));
    assert!(w.run(&["secret", "delete"]).status.success());
    assert_eq!(w.run(&["secret", "test"]).status.code(), Some(5));
}

#[test]
fn hook_command_applies_the_policy_file() {
    let w = World::new();
    let work = w.root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let policy = Policy {
        mode: Mode::Assistant,
        work_dir: work.clone(),
        read_paths: vec![],
        write_files: Some(vec![work.join("spec.md")]),
        cutline: None,
        helper: None,
        capture: false,
        audio_review: false,
        path_dirs: vec![],
        web_access: false,
        log: Some(w.root.join("perm.ndjson")),
    };
    let file = w.root.join("policy.json");
    std::fs::write(&file, serde_json::to_string(&policy).unwrap()).unwrap();
    let call = |input: Value| -> Value {
        let mut c = w
            .command(&["hook", "--policy", file.as_str()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        serde_json::from_slice(&c.wait_with_output().unwrap().stdout).unwrap()
    };
    assert_eq!(
        call(json!({"tool_name": "Edit", "tool_input": {"file_path": "spec.md"}}))["hookSpecificOutput"]
            ["permissionDecision"],
        "allow"
    );
    let deny = call(json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}));
    assert_eq!(deny["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(deny["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("spec assistant"));
    assert_eq!(call(json!({"tool_name": "AskUserQuestion", "tool_input": {}})), json!({}));
    assert_eq!(ndjson(&w.root.join("perm.ndjson")).len(), 3);
    // a missing policy blocks everything rather than allowing it
    std::fs::remove_file(&file).unwrap();
    assert_eq!(
        call(json!({"tool_name": "Read", "tool_input": {"file_path": "spec.md"}}))["hookSpecificOutput"]
            ["permissionDecision"],
        "deny"
    );
}

#[derive(Default)]
struct Collect(Mutex<Vec<AssistantEvent>>);
impl AssistantSink for Collect {
    fn emit(&self, e: &AssistantEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
}

fn fake_claude_info() -> ClaudeInfo {
    ClaudeInfo {
        path: FAKE_CLAUDE.into(),
        version: "2.1.311".into(),
        version_text: "2.1.311 (Claude Code)".into(),
        effort_levels: vec!["low".into(), "high".into()],
        login_path: None,
        supported: true,
        git_bash: video_studio_core::claude::locate::find_git_bash().map(|b| b.to_string()),
    }
}

#[test]
fn assistant_edits_arrive_as_hunks_and_accepted_hunks_reach_the_spec() {
    let w = World::new();
    let session = w.root.join("assistant/s1");
    let spec_path = session.join("spec.md");
    let docs = w.root.join("docs-shared");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("brief.md"), "The brief.").unwrap();
    w.set_script(json!([
        {"say": "I'll tighten the hook and add a shot."},
        {"tool": "Read", "input": {"file_path": spec_path.to_string()}},
        {"tool": "AskUserQuestion", "input": {"questions": [{"question": "How long should the hook be?", "multiSelect": false, "options": [{"label": "10 s"}, {"label": "20 s"}]}]}},
        {"tool": "Edit", "input": {"file_path": spec_path.to_string(), "old_string": "- **Duration:** 20 s", "new_string": "- **Duration:** 10 s"}},
        {"tool": "Edit", "input": {"file_path": spec_path.to_string(), "old_string": "Start a free trial.", "new_string": "Start a free trial at example.com."}},
        {"tool": "Write", "input": {"file_path": session.join("notes.md").to_string(), "content": "x"}},
        {"tool": "Write", "input": {"file_path": w.project.to_string(), "content": "{}"}},
        {"tool": "Bash", "input": {"command": "rm -rf ~"}},
        {"tool": "Read", "input": {"file_path": w.root.join("footage/hero.mov").to_string()}},
        {"tool": "Read", "input": {"file_path": w.secrets.to_string()}},
        {"tool": "Read", "input": {"file_path": docs.join("brief.md").to_string()}},
        {"tool": "Write", "input": {"file_path": docs.join("scribble.md").to_string(), "content": "x"}},
        {"result": {"text": "Done.", "cost": 0.02}}
    ]));
    let mut extra_env = BTreeMap::new();
    extra_env.insert("FAKE_CLAUDE_SCRIPT".to_string(), w.script.to_string());
    extra_env.insert("FAKE_CLAUDE_TRACE".to_string(), w.trace.to_string());
    let request = AssistantRequest {
        session_dir: session.clone(),
        spec: SPEC.into(),
        prompt: "Tighten the hook.".into(),
        model: "sonnet".into(),
        codex_model: None,
        effort: Some("high".into()),
        web_access: false,
        resume: Some("earlier-session".into()),
        read_paths: vec![w.root.join("footage")],
        reference_paths: vec![docs.clone()],
        project_summary: "Project: Launch teaser".into(),
        helper: Some(VIDEO_STUDIO.into()),
        extra_env,
        auto_context: None,
        media: Vec::new(),
        cutline: None,
    };
    let sink = Arc::new(Collect::default());
    let handle = assistant::start(&request, &fake_claude_info(), sink.clone()).unwrap();
    // answer the question card when it appears
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let q = sink.0.lock().unwrap().iter().find_map(|e| match e {
            AssistantEvent::Question { id, questions } => Some((id.clone(), questions[0].question.clone())),
            _ => None,
        });
        if let Some((id, question)) = q {
            let mut a = BTreeMap::new();
            a.insert(question, "10 s".to_string());
            handle.answer(&id, a);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no question arrived: {:?}", sink.0.lock().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    handle.wait();
    let events = sink.0.lock().unwrap().clone();
    assert!(
        matches!(events.last(), Some(AssistantEvent::Finished { ok: true, stopped: false, session_id: Some(s) }) if s == "earlier-session"),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, AssistantEvent::Text { text } if text.contains("tighten the hook"))));
    assert!(events
        .iter()
        .any(|e| matches!(e, AssistantEvent::Usage { cost_usd: Some(c), .. } if (*c - 0.02).abs() < 1e-9)));
    let blocked: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            AssistantEvent::Blocked { reason } => Some(reason),
            _ => None,
        })
        .collect();
    assert!(blocked.is_empty(), "with the hook installed, denials come back as failed tool calls: {blocked:?}");
    // the session resumed, ran in its scratch folder, with the assistant's tools and no Bash
    let trace = w.trace();
    let args: Vec<&str> = trace[0]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert!(
        args.windows(2).any(|p| p == ["--resume", "earlier-session"])
            && args.windows(2).any(|p| p == ["--model", "sonnet"])
            && args.windows(2).any(|p| p == ["--effort", "high"])
    );
    assert!(
        args.windows(2).any(|p| p == ["--tools", "Read,Edit,Write,Glob,Grep,AskUserQuestion"])
            && args.windows(2).any(|p| p == ["--disallowed-tools", "Bash"])
    );
    let calls = w.tool_calls();
    let verdict = |needle: &str| calls.iter().find(|c| c.3.contains(needle)).map(|c| c.1.clone()).unwrap();
    assert_eq!(verdict("notes.md"), "deny", "only spec.md can be edited");
    assert_eq!(verdict("launch.cutproj"), "deny");
    assert_eq!(verdict("rm -rf"), "deny");
    assert_eq!(verdict("hero.mov"), "allow", "media folders are readable");
    assert_eq!(verdict("secrets.json"), "deny");
    assert_eq!(verdict("brief.md"), "allow", "folders the user shared are readable");
    assert_eq!(verdict("scribble.md"), "deny", "shared folders are read-only");
    assert!(!docs.join("scribble.md").exists());
    assert!(args.windows(2).any(|p| p[0] == "--add-dir" && p[1].ends_with("docs-shared")), "{args:?}");
    let ask = trace.iter().find(|t| t["tool"] == "AskUserQuestion").unwrap();
    assert_eq!(ask["input"]["answers"]["How long should the hook be?"], "10 s", "the answer reaches Claude");
    assert!(!session.join("notes.md").exists());
    assert_ne!(std::fs::read_to_string(&w.project).unwrap(), "{}");

    // The edits arrive as the whole new spec; the shell diffs it against the editor's text.
    let new_spec = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AssistantEvent::SpecChanged { spec } => Some(spec.clone()),
            _ => None,
        })
        .expect("a spec change");
    let hunks = assistant::diff_hunks(SPEC, &new_spec);
    assert_eq!(hunks.len(), 2);
    assert_eq!(hunks[0].new_lines, vec!["- **Duration:** 10 s"]);
    // Accept the first hunk, reject the second, and write the result back to the project.
    let reviewed = assistant::apply_hunks(SPEC, &hunks, &[true, false]);
    assert!(
        reviewed.contains("- **Duration:** 10 s")
            && reviewed.contains("Start a free trial.\n")
            && !reviewed.contains("example.com")
    );
    w.edit_project(|p| p.spec = reviewed.clone());
    assert_eq!(w.load_project().spec, reviewed, "accepted hunks are written to the project's spec field");
    assert_eq!(assistant::apply_hunks(SPEC, &hunks, &[false, false]), SPEC, "rejecting restores the previous text");
}

/// BUG-candid-wren-J4VX: a read outside the session is denied and comes back as an offer to
/// share the path; once it is shared, the same read is allowed.
#[test]
fn assistant_offers_to_share_what_it_may_not_read() {
    let w = World::new();
    let app = w.root.join("git/just-note");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("README.md"), "Just Notes: recurring tasks.").unwrap();
    std::fs::write(app.join("CHANGELOG.md"), "1.0").unwrap();
    let turn = |name: &str, reference_paths: Vec<Utf8PathBuf>, steps: Value| {
        w.set_script(steps);
        let mut extra_env = BTreeMap::new();
        extra_env.insert("FAKE_CLAUDE_SCRIPT".to_string(), w.script.to_string());
        extra_env.insert("FAKE_CLAUDE_TRACE".to_string(), w.trace.to_string());
        let request = AssistantRequest {
            session_dir: w.root.join("assistant").join(name),
            spec: SPEC.into(),
            prompt: "Make a tutorial for my app; the docs are in ~/git/just-note".into(),
            model: "sonnet".into(),
            codex_model: None,
            effort: None,
            web_access: false,
            resume: None,
            read_paths: vec![],
            reference_paths,
            project_summary: String::new(),
            helper: Some(VIDEO_STUDIO.into()),
            extra_env,
            auto_context: Some("Auto mode.".into()),
            media: Vec::new(),
            cutline: None,
        };
        let sink = Arc::new(Collect::default());
        let handle = assistant::start(&request, &fake_claude_info(), sink.clone()).unwrap();
        handle.wait();
        let events = sink.0.lock().unwrap().clone();
        events
            .into_iter()
            .filter_map(|e| match e {
                AssistantEvent::ShareRequest { path, folder, file } => Some((path, folder, file)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let readme = app.join("README.md");
    let read = |p: &Utf8PathBuf| json!({"tool": "Read", "input": {"file_path": p.to_string()}});

    let offers = turn("s1", vec![], json!([read(&readme), read(&readme), {"result": {"text": "Please share it."}}]));
    assert_eq!(
        offers,
        vec![(readme.to_string(), Some(app.to_string()), Some(readme.to_string()))],
        "one offer per path per turn, with the folder and the file"
    );
    let calls = w.tool_calls();
    assert!(calls.iter().all(|c| c.1 == "deny"), "{calls:?}");
    // the system prompt points at the control Auto mode has
    let trace = w.trace();
    let args = trace[0]["args"].to_string();
    assert!(args.contains("Reference in the Media panel") && !args.contains("Folders button"), "{args}");

    // shared as a single file: that file is readable, its sibling isn't and is offered in turn
    std::fs::remove_file(&w.trace).unwrap();
    let changelog = app.join("CHANGELOG.md");
    let offers =
        turn("s2", vec![readme.clone()], json!([read(&readme), read(&changelog), {"result": {"text": "Done."}}]));
    let calls = w.tool_calls();
    let verdict = |needle: &str| calls.iter().find(|c| c.3.contains(needle)).map(|c| c.1.clone()).unwrap();
    assert_eq!(verdict("README.md"), "allow", "a shared file is readable");
    assert_eq!(verdict("CHANGELOG.md"), "deny", "its sibling is not");
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].0, changelog.to_string());
}

#[test]
fn assistant_can_be_stopped() {
    let w = World::new();
    w.set_script(json!([{"say": "Thinking."}, {"hang": true}]));
    let mut extra_env = BTreeMap::new();
    extra_env.insert("FAKE_CLAUDE_SCRIPT".to_string(), w.script.to_string());
    let request = AssistantRequest {
        session_dir: w.root.join("assistant/s2"),
        spec: SPEC.into(),
        prompt: "Hi".into(),
        model: "sonnet".into(),
        codex_model: None,
        effort: None,
        web_access: false,
        resume: None,
        read_paths: vec![],
        reference_paths: vec![],
        project_summary: String::new(),
        helper: None,
        extra_env,
        auto_context: None,
        media: Vec::new(),
        cutline: None,
    };
    let sink = Arc::new(Collect::default());
    let handle = assistant::start(&request, &fake_claude_info(), sink.clone()).unwrap();
    while !sink.0.lock().unwrap().iter().any(|e| matches!(e, AssistantEvent::Text { .. })) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    handle.stop();
    handle.wait();
    assert!(handle.is_finished());
    let events = sink.0.lock().unwrap().clone();
    assert!(matches!(events.last(), Some(AssistantEvent::Finished { ok: false, stopped: true, .. })), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, AssistantEvent::Error { .. })), "stopping isn't an error");
}

fn run_env(w: &World, script: &Utf8Path) -> RunEnv {
    let mut extra_env = std::collections::HashMap::new();
    extra_env.insert("FAKE_CLAUDE_SCRIPT".to_string(), script.to_string());
    extra_env.insert("FAKE_CLAUDE_TRACE".to_string(), w.trace.to_string());
    RunEnv {
        library: w.lib.clone(),
        settings: Settings::default(),
        platforms: Platforms::bundled(),
        models: ModelList::bundled(),
        claude: fake_claude_info(),
        cutline: CutlineInfo {
            path: FAKE_CUTLINE.into(),
            version: "0.1.0-fake".into(),
            still: true,
            audio: true,
            source: Some(video_studio_core::claude::locate::EXPECTED_CUTLINE_SOURCE.into()),
        },
        helper: VIDEO_STUDIO.into(),
        cutline_home: None,
        cutline_doctor: None,
        eleven_base_url: Some("http://127.0.0.1:9".into()),
        eleven_test_key: None,
        eleven_key_present: false,
        cartesia_base_url: None,
        cartesia_test_key: None,
        cartesia_key_present: false,
        extra_env,
        file_refs: Arc::new(NoFileRefs),
    }
}

#[test]
fn a_question_answered_in_the_app_reaches_claude_and_revise_resumes_the_session() {
    let w = World::new();
    let mut steps = vec![
        json!({"tool": "AskUserQuestion", "input": {"questions": [{"question": "Which logo opens the video?", "multiSelect": false, "options": [{"label": "Horizontal"}, {"label": "Icon"}]}]}}),
    ];
    steps.extend(
        happy_script().as_array().unwrap().iter().filter(|s| !s.to_string().contains("eleven")).skip(2).cloned(),
    );
    w.set_script(Value::Array(steps));
    let env = run_env(&w, &w.script);
    let sink = Arc::new(MemorySink::default());
    let request = RunRequest {
        project_path: w.project.clone(),
        run_config: "rc_social".into(),
        kind: RunKind::Production,
        model: Some("claude-sonnet-5-5".into()),
        codex_model: None,
        output: None,
        revise: None,
        audio_output: None,
        assume_answers: false,
        auto: false,
        question_timeout_s: None,
        validation: None,
    };
    let handle = start_run(&request, &env, sink.clone()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let id = loop {
        let q = sink.events().iter().find_map(|e| match &e.kind {
            EventKind::Question { id, .. } => Some(id.clone()),
            _ => None,
        });
        if let Some(id) = q {
            break id;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(!handle.is_finished(), "the run waits for the answer");
    let mut answers = BTreeMap::new();
    answers.insert("Which logo opens the video?".to_string(), "Icon".to_string());
    handle.answer(&id, answers);
    let outcome = handle.wait();
    assert_eq!(outcome.status, RunStatus::Succeeded, "{:?}", outcome.message);
    assert_eq!(
        outcome.record.model.as_deref(),
        Some("claude-sonnet-5-5"),
        "the per-run model override is used and recorded"
    );
    assert!(sink.events().iter().any(|e| matches!(&e.kind, EventKind::QuestionAnswered { by, answers, .. } if by == "user" && answers.get("Which logo opens the video?").map(String::as_str) == Some("Icon"))));
    let ask = w.trace().into_iter().find(|t| t["tool"] == "AskUserQuestion").unwrap();
    assert_eq!(
        (ask["decision"].as_str(), ask["input"]["answers"]["Which logo opens the video?"].as_str()),
        (Some("allow"), Some("Icon"))
    );
    let first = w.load_project().runs[0].clone();

    // Revise: a new run folder that links to the previous one and resumes its Claude session.
    std::fs::remove_file(&w.trace).unwrap();
    let revise_script = w.root.join("revise.json");
    std::fs::write(&revise_script, json!([
        {"tool": "Read", "input": {"file_path": "previous-summary.md"}},
        {"tool": "Edit", "input": {"file_path": "project.json5", "old_string": "name: \"launch\"", "new_string": "name: \"launch v2\""}},
        {"tool": "Bash", "input": {"command": "cutline render project.json5"}},
        {"tool": "Write", "input": {"file_path": "summary.md", "content": "## What changed\nFaster hook.\n"}},
    ]).to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let env2 = run_env(&w, &revise_script);
    let request2 = RunRequest {
        revise: Some(Revise { previous_run: first.id.clone(), feedback: "Make the hook faster.".into() }),
        audio_output: None,
        model: None,
        ..request.clone()
    };
    let outcome2 = start_run(&request2, &env2, Arc::new(MemorySink::default())).unwrap().wait();
    assert_eq!(outcome2.status, RunStatus::Succeeded, "{:?}", outcome2.message);
    assert_ne!(outcome2.folder, first.folder);
    assert_eq!(outcome2.record.previous_run.as_deref(), Some(first.id.as_str()));
    let trace = w.trace();
    let args: Vec<&str> = trace[0]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert!(
        args.windows(2).any(|p| p[0] == "--resume" && p[1] == first.claude_session.as_deref().unwrap()),
        "{args:?}"
    );
    assert!(trace.iter().any(|t| t["prompt"]
        .as_str()
        .map(|p| p.contains("Make the hook faster.") && p.contains(&first.folder))
        .unwrap_or(false)));
    let folder2 = Utf8Path::new(&outcome2.folder);
    assert!(
        std::fs::read_to_string(folder2.join("project.json5")).unwrap().contains("launch v2"),
        "the previous project.json5 was carried over and edited"
    );
    let run_json: Value =
        serde_json::from_str(&std::fs::read_to_string(folder2.join("logs/run.json")).unwrap()).unwrap();
    assert_eq!(run_json["previous_run"]["id"], first.id.as_str());
    assert_eq!(run_json["revise_feedback"], "Make the hook faster.");
    assert_eq!(w.load_project().runs.len(), 2);
}

#[test]
fn a_question_times_out_onto_the_assumption_and_a_turn_limit_fails_the_run() {
    let w = World::new();
    let mut steps = vec![
        json!({"tool": "AskUserQuestion", "input": {"questions": [{"question": "Music or silence?", "multiSelect": false, "options": [{"label": "Music"}, {"label": "Silence"}]}]}}),
    ];
    steps.extend(
        happy_script().as_array().unwrap().iter().filter(|s| !s.to_string().contains("eleven")).skip(2).cloned(),
    );
    w.set_script(Value::Array(steps));
    let env = run_env(&w, &w.script);
    let sink = Arc::new(MemorySink::default());
    let request = RunRequest {
        project_path: w.project.clone(),
        run_config: "rc_social".into(),
        kind: RunKind::Production,
        model: None,
        codex_model: None,
        output: None,
        revise: None,
        audio_output: None,
        assume_answers: false,
        auto: false,
        question_timeout_s: Some(1),
        validation: None,
    };
    let outcome = start_run(&request, &env, sink.clone()).unwrap().wait();
    assert_eq!(outcome.status, RunStatus::SucceededWithWarnings);
    assert!(sink.events().iter().any(|e| matches!(&e.kind, EventKind::QuestionAnswered { by, .. } if by == "timeout")));
    assert!(outcome.warnings.iter().any(|w| w.contains("Music or silence?") && w.contains("no answer in time")));

    // a turn limit below what the script needs
    std::thread::sleep(std::time::Duration::from_millis(1100));
    w.edit_project(|p| p.run_configs[0].max_turns = Some(2));
    w.set_script(happy_script());
    let limited = RunRequest { question_timeout_s: None, ..request };
    let outcome = start_run(&limited, &env, Arc::new(MemorySink::default())).unwrap().wait();
    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(outcome.message.unwrap().contains("limit of 2 turns"));
}

#[test]
fn the_committed_project_schema_is_current() {
    let w = World::new();
    let printed = stdout(&w.run(&["schema"]));
    let committed = include_str!("../../../schema/cutproj.schema.json");
    assert_eq!(printed.trim(), committed.trim(), "run `video-studio schema > schema/cutproj.schema.json`");
    let v: Value = serde_json::from_str(committed).unwrap();
    assert!(v["properties"]["media"].is_object() && v["properties"]["run_configs"].is_object());
}

// MARK: HEIC/HEIF photos (FEAT-0004)

/// Calls the fake cutline's `still` logged in `dir` (its `.fake-still-calls`).
fn still_calls(dir: &Utf8Path) -> usize {
    std::fs::read_to_string(dir.join(".fake-still-calls")).map(|s| s.lines().count()).unwrap_or(0)
}

fn photo_entry(id: &str, path: Option<&Utf8Path>) -> video_studio_core::run::prepare::ManifestEntry {
    serde_json::from_value(
        json!({"id": id, "kind": "image", "path": path, "status": if path.is_some() { "ok" } else { "missing" }}),
    )
    .unwrap()
}

#[test]
fn heic_photos_get_viewable_copies_that_are_reused() {
    use video_studio_core::viewable;
    let w = World::new();
    let media = w.root.join("photos");
    std::fs::create_dir_all(&media).unwrap();
    let (heic, jpg, broken) = (media.join("IMG_1.HEIC"), media.join("shot.jpg"), media.join("bad.heif"));
    std::fs::write(&heic, b"heic bytes").unwrap();
    std::fs::write(&jpg, b"jpeg bytes").unwrap();
    std::fs::write(&broken, b"BROKEN heif").unwrap();
    let out = w.root.join("run");
    let cutline = Utf8Path::new(FAKE_CUTLINE);
    let mut entries = vec![
        photo_entry("m-heic", Some(&heic)),
        photo_entry("m-jpg", Some(&jpg)),
        photo_entry("m-gone", None),
        photo_entry("m-bad", Some(&broken)),
    ];
    assert!(!viewable::ensure_viewable_copies(&mut entries, &out, cutline), "one photo failed");
    let previews = out.join(viewable::PREVIEWS_DIR);
    let copy = previews.join("m-heic.jpg");
    assert_eq!(entries[0].viewable_path.as_deref().map(Utf8Path::new), Some(copy.as_path()));
    let img = image::open(&copy).expect("a JPEG");
    assert_eq!(img.width().max(img.height()), viewable::MAX_SIDE);
    assert_eq!(
        (entries[1].viewable_path.as_ref(), entries[1].viewable_error.as_ref()),
        (None, None),
        "a JPEG needs none"
    );
    assert_eq!(
        (entries[2].viewable_path.as_ref(), entries[2].viewable_error.as_ref()),
        (None, None),
        "missing: neither"
    );
    assert_eq!(entries[3].viewable_path, None);
    assert_eq!(entries[3].viewable_error.as_deref(), Some("E_IMAGE_DECODE: bad file"));
    // the manifest JSON carries the fields only when present
    let j = serde_json::to_value(&entries).unwrap();
    assert!(j[1].get("viewable_path").is_none() && j[1].get("viewable_error").is_none());
    // the media list Claude reads
    let summary = video_studio_core::run::prompt::manifest_summary(&entries);
    let line = |id: &str| summary.lines().find(|l| l.contains(&format!("`{id}`"))).unwrap().to_string();
    assert!(line("m-heic").ends_with("— view: media-previews/m-heic.jpg"), "{summary}");
    assert!(line("m-bad").ends_with("— can't be viewed: E_IMAGE_DECODE: bad file"), "{summary}");
    assert!(!line("m-jpg").contains("view"), "{summary}");
    assert_eq!(still_calls(&previews), 2);

    // again with nothing changed: the copy is reused (the broken one is tried again)
    let mut again = entries.clone();
    viewable::ensure_viewable_copies(&mut again, &out, cutline);
    assert_eq!(still_calls(&previews), 3);
    assert_eq!(again[0].viewable_path, entries[0].viewable_path);
    // a changed photo is converted again; a photo that left the list loses its copy
    std::fs::write(&heic, b"heic bytes, edited").unwrap();
    viewable::ensure_viewable_copies(&mut again[..1], &out, cutline);
    assert_eq!(still_calls(&previews), 4);
    let mut none: Vec<video_studio_core::run::prepare::ManifestEntry> = vec![];
    viewable::ensure_viewable_copies(&mut none, &out, cutline);
    assert!(!copy.exists(), "copies of media no longer listed are deleted");
    assert!(heic.exists() && std::fs::read(&heic).unwrap() == b"heic bytes, edited", "the original is untouched");
}

#[test]
fn a_run_lists_viewable_copies_in_its_manifest_and_prompt() {
    let w = World::new();
    let photo = w.root.join("footage/IMG_2.heic");
    std::fs::write(&photo, b"heic bytes").unwrap();
    let still = w.root.join("footage/still.jpg");
    std::fs::write(&still, b"jpeg bytes").unwrap();
    let gone = w.root.join("footage/gone.heic");
    std::fs::write(&gone, b"soon gone").unwrap();
    w.edit_project(|p| {
        for f in [&photo, &still, &gone] {
            video_studio_core::media::add_media(p, Some(&w.project), f, &NoFileRefs).unwrap();
        }
    });
    std::fs::remove_file(&gone).unwrap();
    let p = w.load_project();
    let id_of = |name: &str| {
        p.media.iter().find(|m| m.paths.absolute.as_deref().is_some_and(|a| a.ends_with(name))).unwrap().id.clone()
    };
    let (heic_id, jpg_id, gone_id) = (id_of("IMG_2.heic"), id_of("still.jpg"), id_of("gone.heic"));
    let env = run_env(&w, &w.script);
    let request = RunRequest {
        project_path: w.project.clone(),
        run_config: "rc_social".into(),
        kind: RunKind::DryRun,
        model: None,
        codex_model: None,
        output: None,
        revise: None,
        audio_output: None,
        assume_answers: false,
        auto: false,
        question_timeout_s: None,
        validation: None,
    };
    let prepared = video_studio_core::run::prepare::prepare(&request, &env).unwrap();
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(prepared.folder.join("media-manifest.json")).unwrap()).unwrap();
    let entry = |id: &str| manifest.as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone();
    let copy = prepared.folder.join(format!("media-previews/{heic_id}.jpg"));
    assert!(copy.is_file());
    assert_eq!(entry(&heic_id)["viewable_path"].as_str().map(Utf8Path::new), Some(copy.as_path()));
    for id in [&jpg_id, &gone_id] {
        assert!(entry(id).get("viewable_path").is_none() && entry(id).get("viewable_error").is_none(), "{id}");
    }
    let system = &prepared.options.system_prompt_append;
    assert!(system.contains(&format!("— view: media-previews/{heic_id}.jpg")), "{system}");
    assert!(system.contains("HEIC and HEIF photos can't be opened with Read"));
    assert_eq!(std::fs::read(&photo).unwrap(), b"heic bytes", "the photo is never modified");
}

#[test]
fn the_assistant_gets_viewable_copies_in_its_session_folder() {
    let w = World::new();
    w.set_script(json!([{"result": {"text": "Done.", "cost": 0.0}}]));
    let photo = w.root.join("footage/IMG_3.HEIC");
    std::fs::write(&photo, b"heic bytes").unwrap();
    let session = w.root.join("assistant/s3");
    let mut extra_env = BTreeMap::new();
    extra_env.insert("FAKE_CLAUDE_SCRIPT".to_string(), w.script.to_string());
    let request = AssistantRequest {
        session_dir: session.clone(),
        spec: SPEC.into(),
        prompt: "What does each photo show?".into(),
        model: "sonnet".into(),
        codex_model: None,
        effort: None,
        web_access: false,
        resume: None,
        read_paths: vec![w.root.join("footage")],
        reference_paths: vec![],
        project_summary: "Project: Launch teaser".into(),
        helper: None,
        extra_env,
        auto_context: None,
        media: vec![photo_entry("m-photo", Some(&photo))],
        cutline: Some(FAKE_CUTLINE.into()),
    };
    let sink = Arc::new(Collect::default());
    let handle = assistant::start(&request, &fake_claude_info(), sink.clone()).unwrap();
    handle.wait();
    assert!(session.join("media-previews/m-photo.jpg").is_file(), "the copy sits in the session folder");
    let list = video_studio_core::run::prompt::viewable_list(&[{
        let mut e = photo_entry("m-photo", Some(&photo));
        e.viewable_path = Some(session.join("media-previews/m-photo.jpg").to_string());
        e
    }]);
    assert!(list.contains("`m-photo` — view: media-previews/m-photo.jpg"), "{list}");
}

#[test]
fn the_windows_media_host_keeps_one_jpeg_per_version_of_a_photo() {
    use video_studio_core::viewable;
    let w = World::new();
    let photo = w.root.join("IMG_4.heic");
    std::fs::write(&photo, b"heic bytes").unwrap();
    let cache = w.root.join("cache/heic");
    let cutline = Utf8Path::new(FAKE_CUTLINE);
    let a = viewable::cached_copy(&photo, &cache, cutline).unwrap();
    assert!(a.is_file() && a.extension() == Some("jpg"));
    assert_eq!(viewable::cached_copy(&photo, &cache, cutline).unwrap(), a);
    assert_eq!(still_calls(&cache), 1, "the second request is served from the cache");
    let broken = w.root.join("bad.heic");
    std::fs::write(&broken, b"BROKEN").unwrap();
    assert_eq!(viewable::cached_copy(&broken, &cache, cutline).unwrap_err(), "E_IMAGE_DECODE: bad file");
    assert!(!std::fs::read_dir(&cache).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(".tmp.")));
}

/// TASK-honest-cedar-A73E step B: `capture scroll … --over <seconds>` spreads a scroll over time.
#[test]
fn a_timed_scroll_is_parsed_and_bounded() {
    let w = World::new();
    let (run, ctx) = helper_context(&w, "http://127.0.0.1:9", 1000, Mode::Production);
    let fake = w.root.join("capture.ndjson");
    let capture = |args: &[&str]| {
        let mut full = vec!["capture"];
        full.extend_from_slice(args);
        w.command(&full)
            .env("VIDEO_STUDIO_RUN_CONTEXT", ctx.as_str())
            .env(video_studio_core::capture::FAKE_ENV, fake.as_str())
            .current_dir(&run)
            .output()
            .unwrap()
    };
    assert_eq!(capture(&["open", "Notes"]).status.code(), Some(0));
    let ok = capture(&["scroll", "566", "700", "-12", "--over", "10"]);
    assert_eq!(ok.status.code(), Some(0), "{}", stderr(&ok));
    assert_eq!(stdout(&ok).trim(), "Scrolled down 12 lines at 566,700 over 10 s.");
    let log = ndjson(&fake);
    let last = log.last().unwrap();
    assert_eq!(
        (last["do"].as_str(), last["lines"].as_i64(), last["over"].as_f64()),
        (Some("scroll"), Some(-12), Some(10.0))
    );
    // without --over: as before
    let plain = capture(&["scroll", "566", "700", "-3"]);
    assert_eq!(stdout(&plain).trim(), "Scrolled down 3 lines at 566,700.");
    assert!(ndjson(&fake).last().unwrap()["over"].is_null());
    // a missing value is a usage error; out of range is refused
    let missing = capture(&["scroll", "566", "700", "-12", "--over"]);
    assert_eq!(missing.status.code(), Some(2), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("--over"), "{}", stderr(&missing));
    for bad in ["0", "0.05", "61", "abc"] {
        let o = capture(&["scroll", "566", "700", "-12", "--over", bad]);
        assert_ne!(o.status.code(), Some(0), "{bad}");
        assert!(stderr(&o).contains("--over"), "{bad}: {}", stderr(&o));
    }
}

/// FEAT-spry-alpaca-5RQZ: a revision under the other provider starts a fresh session with the
/// project and run context, and never resumes the other provider's session.
#[test]
fn a_revision_under_the_other_provider_starts_fresh_with_the_runs_context() {
    let w = World::new();
    let steps: Vec<Value> =
        happy_script().as_array().unwrap().iter().filter(|s| !s.to_string().contains("eleven")).cloned().collect();
    w.set_script(Value::Array(steps));
    let env = run_env(&w, &w.script);
    let request = RunRequest {
        project_path: w.project.clone(),
        run_config: "rc_social".into(),
        kind: RunKind::Production,
        model: None,
        codex_model: None,
        output: None,
        revise: None,
        audio_output: None,
        assume_answers: true,
        auto: false,
        question_timeout_s: None,
        validation: None,
    };
    let first = start_run(&request, &env, Arc::new(MemorySink::default())).unwrap().wait();
    assert_eq!(first.status, RunStatus::Succeeded, "{:?}", first.message);
    let claude_session = first.record.claude_session.clone().unwrap();
    assert!(!claude_session.starts_with("codex:"));

    // Revise the Claude run with Codex selected.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let codex_script = w.root.join("codex-revise.json");
    std::fs::write(
        &codex_script,
        json!([[
            {"command": "cutline render project.json5"},
            {"write": {"path": "summary.md", "content": "## What changed\nFaster hook.\n"}}
        ]])
        .to_string(),
    )
    .unwrap();
    let codex_log = w.root.join("codex-revise.ndjson");
    let mut env2 = run_env(&w, &w.script);
    env2.settings.provider = video_studio_core::codex::Provider::Codex;
    env2.settings.codex_path = env!("CARGO_BIN_EXE_vs-fake-codex").to_string();
    env2.extra_env.insert("FAKE_CODEX_SCRIPT".into(), codex_script.to_string());
    env2.extra_env.insert("FAKE_CODEX_LOG".into(), codex_log.to_string());
    let request2 = RunRequest {
        revise: Some(Revise { previous_run: first.record.id.clone(), feedback: "Make the hook faster.".into() }),
        ..request.clone()
    };
    let second = start_run(&request2, &env2, Arc::new(MemorySink::default())).unwrap().wait();
    assert_eq!(second.status, RunStatus::Succeeded, "{:?}", second.message);
    let sent = ndjson(&codex_log);
    assert!(sent.iter().any(|m| m["method"] == "thread/start"), "a fresh Codex thread");
    assert!(!sent.iter().any(|m| m["method"] == "thread/resume"), "the Claude session isn't resumed");
    let turn = sent.iter().find(|m| m["method"] == "turn/start").unwrap();
    let prompt = turn["params"]["input"][0]["text"].as_str().unwrap();
    assert!(prompt.contains("Make the hook faster.") && prompt.contains("previous-summary.md"), "{prompt}");
    assert!(prompt.contains("new session without its conversation"), "{prompt}");
    let codex_session = second.record.claude_session.clone().unwrap();
    assert!(codex_session.starts_with("codex:"), "{codex_session}");

    // Revise the Codex run with Claude selected again: no `--resume` of the Codex token.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let _ = std::fs::remove_file(&w.trace);
    let claude_script = w.root.join("claude-revise.json");
    std::fs::write(
        &claude_script,
        json!([
            {"tool": "Bash", "input": {"command": "cutline render project.json5"}},
            {"tool": "Write", "input": {"file_path": "summary.md", "content": "## What changed\nSlower hook.\n"}},
        ])
        .to_string(),
    )
    .unwrap();
    let env3 = run_env(&w, &claude_script);
    let request3 = RunRequest {
        revise: Some(Revise { previous_run: second.record.id.clone(), feedback: "Slow the hook down.".into() }),
        ..request.clone()
    };
    let third = start_run(&request3, &env3, Arc::new(MemorySink::default())).unwrap().wait();
    assert_eq!(third.status, RunStatus::Succeeded, "{:?}", third.message);
    let trace = w.trace();
    let args: Vec<&str> = trace[0]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert!(!args.contains(&"--resume"), "{args:?}");
    assert!(trace.iter().any(|t| t["prompt"]
        .as_str()
        .is_some_and(|p| p.contains("Slow the hook down.") && p.contains("new session without its conversation"))));
}

/// BUG-deft-lily-344X: a helper that runs inside Codex's sandbox with no host to hand the call
/// to can't read the key store; it says so instead of asking for a key the user already saved,
/// and spends nothing. A helper with truly no key still says no key is set.
#[test]
fn a_sandboxed_helper_says_the_key_store_is_out_of_reach_not_that_the_key_is_missing() {
    let w = World::new();
    let server = fake_eleven();
    let (run, ctx_file) = helper_context(&w, &server.url, 20_000, Mode::Production);
    let music = |sandboxed: bool| {
        let mut c = w.command(&["eleven", "music", "--prompt", "calm", "--length", "5", "--out", "bed.mp3"]);
        c.env("VIDEO_STUDIO_RUN_CONTEXT", ctx_file.as_str())
            .env("VIDEO_STUDIO_TEST_SECRETS", w.root.join("unreachable.json").as_str())
            .current_dir(&run);
        if sandboxed {
            c.env("CODEX_SANDBOX", "seatbelt").env("CODEX_SANDBOX_NETWORK_DISABLED", "1");
        }
        c.output().unwrap()
    };
    let inside = music(true);
    assert_ne!(inside.status.code(), Some(0), "{}", stderr(&inside));
    let err = stderr(&inside);
    assert!(err.contains("inside Codex's sandbox") && err.contains("don't ask the user to add it again"), "{err}");
    assert!(!err.contains("Ask the user to add one"), "{err}");
    let unset = music(false);
    assert!(stderr(&unset).contains("No ElevenLabs API key is set"), "{}", stderr(&unset));
    assert_eq!(server.count("/v1/music"), 0);
    let log = ndjson(&run.join("logs/eleven.ndjson"));
    assert_eq!(log.len(), 2);
    assert!(log.iter().all(|l| l["credits"] == 0 && l["ok"] == false), "{log:?}");
}
