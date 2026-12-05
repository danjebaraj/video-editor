//! BUG-frank-koala-TEA9: quitting the app ends everything it started, within a documented time,
//! and leaves other processes alone. One test per binary: shutting down is for good.
#![cfg(unix)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use camino::Utf8Path;
use common::*;
use serde_json::{json, Value};
use video_studio_core::lifecycle;
use video_studio_core::run::events::{Event, EventSink};
use video_studio_core::run::{start_run, RunEnv, RunRequest};

struct Log(Mutex<Vec<String>>);
impl EventSink for Log {
    fn emit(&self, event: &Event) {
        self.0.lock().unwrap().push(event.to_json());
    }
}

fn alive(pid: u64) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

#[test]
fn quitting_ends_owned_processes_and_only_those() {
    // one agent stops when asked; the other ignores the interrupt; both have a child of their own
    let polite = World::new();
    let stuck = World::new();
    for w in [&polite, &stuck] {
        w.set_script(json!([{"spawn": "exec sleep 600"}, {"say": "Busy."}, {"hang": true}]));
    }
    for (k, v) in polite.env() {
        std::env::set_var(k, v);
    }
    let mut control = std::process::Command::new("sleep").arg("600").spawn().unwrap();

    let start = |w: &World, stubborn: bool| {
        let mut env = RunEnv::detect(&w.lib, Utf8Path::new(VIDEO_STUDIO)).unwrap();
        env.eleven_key_present = true;
        env.extra_env = w.env().into_iter().collect();
        if stubborn {
            env.extra_env.insert("FAKE_CLAUDE_IGNORE_INTERRUPT".into(), "1".into());
        }
        let request: RunRequest = serde_json::from_value(
            json!({"project_path": w.project, "run_config": "rc_social", "kind": "production", "assume_answers": false}),
        )
        .unwrap();
        let log = Arc::new(Log(Mutex::new(Vec::new())));
        let handle = start_run(&request, &env, log.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !log.0.lock().unwrap().iter().any(|e| e.contains("Busy.")) {
            assert!(Instant::now() < deadline, "{:?}", log.0.lock().unwrap());
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = w.trace().iter().find_map(|t| t["spawned"].as_u64()).expect("a child of the agent");
        assert!(alive(pid));
        (handle, pid)
    };
    let (a, a_child) = start(&polite, false);
    let (b, b_child) = start(&stuck, true);

    let began = Instant::now();
    lifecycle::shutdown(lifecycle::GRACE);
    let took = began.elapsed();
    assert!(took < lifecycle::GRACE + lifecycle::AFTER_KILL + Duration::from_secs(1), "{took:?}");
    assert!(a.is_finished() && b.is_finished(), "both runs wrote their outcome before shutdown returned");
    assert!(!alive(a_child) && !alive(b_child), "nothing the agents started is left");
    assert!(alive(control.id() as u64), "a process started on its own is left alone");
    for (w, run) in [(&polite, &a), (&stuck, &b)] {
        assert_eq!(serde_json::to_value(run.wait()).unwrap()["status"], "cancelled");
        let events = ndjson(&w.run_folder().join("logs/events.ndjson"));
        assert!(events.iter().any(|e: &Value| e["event"] == "run_finished"), "the partial log is complete");
    }

    // nothing new starts once the app is quitting
    assert!(lifecycle::begin(|| {}).is_err());
    let _ = control.kill();
    let _ = control.wait();
}
