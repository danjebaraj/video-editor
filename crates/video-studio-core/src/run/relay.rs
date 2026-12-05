//! The host relay for Codex runs (BUG-deft-lily-344X, BUG-stellar-lily-K8CN).
//!
//! Codex runs every command in its sandbox, approved or not. On macOS that sandbox denies the
//! Keychain (`mach-lookup com.apple.SecurityServer`), which the `keyring` crate reports as "no
//! entry", and it denies outbound network. So `video-studio eleven …` run by Codex can neither
//! read the stored key nor reach ElevenLabs. Instead, the helper hands the call to the run's host,
//! the process that started Codex and isn't sandboxed. The host runs the same command with the
//! same run context and passes back its output and exit code. The key never enters the sandbox,
//! and the agent never sees it.
//!
//! The exchange is files in `logs/relay/`, the only place both sides can write:
//! `<id>.request.json` (the helper's arguments and working folder), renamed to `<id>.taken` when
//! the host picks it up, then `<id>.response.json` (exit code, stdout, stderr). `closed` marks a
//! host that stopped serving. The host only runs `eleven` subcommands, in the run folder or a
//! folder inside it; the credit cap is still enforced by the helper it runs.
//!
//! The same sandbox stops Chrome at launch (it may not register its Mach services) and hides the
//! screen-recording and accessibility permissions the user gave the app. So the host also runs
//! `capture` subcommands, and the browser jobs cutline hands over (`browser-job`: an HTML graphic
//! or a browser recording, written only into the run folder; offline when the run has no web
//! access).

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};

use crate::paths;
use crate::platform::ProcessGroup;

/// The relay folder inside a run's logs folder.
pub const DIR: &str = "relay";
/// Set on the command the host runs, so it doesn't relay again.
pub const RELAYED_ENV: &str = "VIDEO_STUDIO_RELAYED";
const CLOSED: &str = "closed";
const POLL: Duration = Duration::from_millis(40);
/// The longest a helper waits for the host to answer one call.
const MAX_WAIT: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Serialize, Deserialize)]
pub struct RelayRequest {
    /// The helper's arguments after the program name (`eleven music …`).
    pub args: Vec<String>,
    /// Where the helper was run.
    pub cwd: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RelayResponse {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Whether this process runs inside Codex's sandbox, which marks the commands it runs.
pub fn sandboxed() -> bool {
    let set = |k: &str| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false);
    (set("CODEX_SANDBOX") || set("CODEX_SANDBOX_NETWORK_DISABLED")) && !set(RELAYED_ENV)
}

/// Helper side: hands `args` to the host and waits for its answer. Prints what the host's
/// command printed and returns its exit code.
pub fn forward(dir: &Utf8Path, args: &[String]) -> i32 {
    match exchange(dir, args, MAX_WAIT) {
        Ok(r) => {
            print!("{}", r.stdout);
            eprint!("{}", r.stderr);
            r.code
        }
        Err(e) => {
            eprintln!("error: {e}");
            crate::run::exit_code::ENVIRONMENT
        }
    }
}

fn exchange(dir: &Utf8Path, args: &[String], max_wait: Duration) -> Result<RelayResponse, String> {
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let id = format!("{}-{nanos}", std::process::id());
    let request = dir.join(format!("{id}.request.json"));
    let response = dir.join(format!("{id}.response.json"));
    paths::write_json_atomic(&request, &RelayRequest { args: args.to_vec(), cwd })
        .map_err(|e| format!("Couldn't hand the ElevenLabs call to Syncfusion Video Studio ({e})."))?;
    let started = Instant::now();
    loop {
        if response.is_file() {
            let r: RelayResponse = paths::read_json(&response).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&response);
            return Ok(r);
        }
        if dir.join(CLOSED).exists() && request.exists() {
            let _ = std::fs::remove_file(&request);
            return Err("The run has ended, so Syncfusion Video Studio didn't make this ElevenLabs call.".into());
        }
        if started.elapsed() > max_wait {
            let _ = std::fs::remove_file(&request);
            return Err(format!(
                "Syncfusion Video Studio didn't answer this ElevenLabs call within {} minutes.",
                max_wait.as_secs() / 60
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// Host side: serves a run's relay folder until stopped.
pub struct HostRelay {
    stop: Arc<AtomicBool>,
    setup: HostSetup,
    /// A screen recording was started for the agent.
    recorded: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// What the host needs to run a relayed call.
#[derive(Debug, Clone)]
pub struct HostSetup {
    pub dir: Utf8PathBuf,
    /// The `video-studio` binary.
    pub helper: Utf8PathBuf,
    /// The run context file (`VIDEO_STUDIO_RUN_CONTEXT`).
    pub context_file: Utf8PathBuf,
    pub run_folder: Utf8PathBuf,
    /// The run's web access: without it a relayed browser recording may load local pages only.
    pub web_access: bool,
}

impl HostRelay {
    pub fn start(setup: HostSetup) -> HostRelay {
        let _ = std::fs::create_dir_all(&setup.dir);
        let _ = std::fs::remove_file(setup.dir.join(CLOSED));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let recorded = Arc::new(AtomicBool::new(false));
        let (serve_setup, serve_recorded) = (setup.clone(), recorded.clone());
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                serve_once(&serve_setup, &serve_recorded);
                std::thread::sleep(POLL);
            }
        });
        HostRelay { stop, setup, recorded, thread: Some(thread) }
    }

    /// Stops taking calls. A call already taken still gets its answer.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::write(self.setup.dir.join(CLOSED), b"");
        // The recorder outlives the call that started it; it must not outlive the run.
        if self.recorded.load(Ordering::SeqCst) {
            let args = ["capture", "record", "cancel"].map(str::to_string).to_vec();
            run(&self.setup, &RelayRequest { args, cwd: String::new() });
        }
    }
}

fn serve_once(setup: &HostSetup, recorded: &Arc<AtomicBool>) {
    let Ok(rd) = std::fs::read_dir(&setup.dir) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(id) = name.strip_suffix(".request.json") else { continue };
        if id.starts_with('.') {
            continue;
        }
        let taken = setup.dir.join(format!("{id}.taken"));
        if std::fs::rename(setup.dir.join(&name), &taken).is_err() {
            continue;
        }
        let setup = setup.clone();
        let recorded = recorded.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            let response = match paths::read_json::<RelayRequest>(&taken) {
                Ok(_) if crate::lifecycle::closing() => refuse("Syncfusion Video Studio is quitting.".into()),
                Ok(req) => {
                    if req.args.iter().take(3).map(String::as_str).eq(["capture", "record", "start"]) {
                        recorded.store(true, Ordering::SeqCst);
                    }
                    run(&setup, &req)
                }
                Err(e) => refuse(format!("The ElevenLabs call couldn't be read ({e}).")),
            };
            let _ = paths::write_json_atomic(&setup.dir.join(format!("{id}.response.json")), &response);
            let _ = std::fs::remove_file(&taken);
        });
    }
}

fn refuse(message: String) -> RelayResponse {
    RelayResponse { code: 2, stdout: String::new(), stderr: format!("error: {message}\n") }
}

/// Runs one relayed call, in the run folder or a folder inside it: `video-studio eleven …`,
/// `video-studio capture …` (the sandbox can't see the app's screen-recording and accessibility
/// permissions), or
/// `video-studio browser-job <file>` for a browser job cutline couldn't run in the sandbox
/// (BUG-stellar-lily-K8CN), whose file and cache folder must be inside the run folder.
pub fn run(setup: &HostSetup, req: &RelayRequest) -> RelayResponse {
    match req.args.first().map(String::as_str) {
        Some("eleven" | "capture") => {}
        Some(BROWSER_JOB) => {
            if let Err(e) = check_browser_job(&setup.run_folder, &req.args) {
                return refuse(e);
            }
        }
        _ => {
            return refuse(
                "Only `video-studio eleven`, `video-studio capture` and browser-job calls are relayed.".into(),
            )
        }
    }
    let cwd = paths::normalize(Utf8Path::new(&req.cwd));
    let cwd = if !req.cwd.is_empty() && cwd.is_absolute() && paths::is_inside(&cwd, &setup.run_folder) && cwd.is_dir() {
        cwd
    } else {
        setup.run_folder.clone()
    };
    let mut cmd = Command::new(&setup.helper);
    cmd.args(&req.args)
        .current_dir(&cwd)
        .env(crate::eleven::CONTEXT_ENV, &setup.context_file)
        .env(RELAYED_ENV, "1")
        .env_remove("CODEX_SANDBOX")
        .env_remove("CODEX_SANDBOX_NETWORK_DISABLED")
        .env_remove(BROWSER_DELEGATE_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !setup.web_access {
        cmd.env(BROWSER_OFFLINE_ENV, "1");
    }
    // A tree of its own, so quitting the app ends a call still in flight (BUG-frank-koala-TEA9).
    // Its signals are reset too: a browser job waits for Chrome to exit by SIGCHLD.
    let output = ProcessGroup::spawn(&mut cmd).and_then(|child| {
        let pid = child.id();
        let out = child.wait_with_output();
        ProcessGroup::release(pid);
        out
    });
    match output {
        Ok(o) => RelayResponse {
            code: o.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Err(e) => refuse(format!("Syncfusion Video Studio couldn't run its helper ({e}).")),
    }
}

/// The helper subcommand that renders a browser job outside the sandbox.
pub const BROWSER_JOB: &str = "browser-job";
/// cutline's variable naming the program that renders its browser jobs (`cutline_html::delegate`).
pub const BROWSER_DELEGATE_ENV: &str = "CUTLINE_BROWSER_DELEGATE";
/// cutline's variable that keeps a browser recording to local pages.
pub const BROWSER_OFFLINE_ENV: &str = "CUTLINE_BROWSER_OFFLINE";

/// A browser job may only be read from, and only write, the run folder: `args` is
/// `["browser-job", <job file>]`, and the job's `cache_dir` is where it writes.
pub fn check_browser_job(run_folder: &Utf8Path, args: &[String]) -> Result<(), String> {
    let [_, file] = args else { return Err("A browser job takes one job file.".into()) };
    let inside = |p: &str| {
        let p = paths::normalize(Utf8Path::new(p));
        p.is_absolute() && paths::is_inside(&p, run_folder)
    };
    if !inside(file) || !Utf8Path::new(file).is_file() {
        return Err("The browser job isn't a file inside the run folder.".into());
    }
    let job: serde_json::Value = std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| "The browser job couldn't be read.".to_string())?;
    match job["cache_dir"].as_str() {
        Some(dir) if inside(dir) => Ok(()),
        _ => Err("A browser job may only write inside the run folder.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_relay_answers_at_once_and_other_commands_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap().to_owned();
        std::fs::write(dir.join(CLOSED), b"").unwrap();
        let err = exchange(&dir, &["eleven".into(), "music".into()], Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("The run has ended"), "{err}");

        let setup = HostSetup {
            dir: dir.clone(),
            helper: Utf8PathBuf::from("/nonexistent/video-studio"),
            context_file: dir.join("context.json"),
            run_folder: dir.clone(),
            web_access: false,
        };
        let r = run(&setup, &RelayRequest { args: vec!["secret".into(), "status".into()], cwd: dir.to_string() });
        assert_eq!(r.code, 2);
        assert!(r.stderr.contains("Only `video-studio eleven`"), "{}", r.stderr);
    }

    /// BUG-stellar-lily-K8CN: the host renders a browser job only when it writes inside the run.
    #[test]
    fn a_browser_job_must_stay_inside_the_run_folder() {
        let d = tempfile::tempdir().unwrap();
        let run = Utf8Path::from_path(d.path()).unwrap().join("run");
        std::fs::create_dir_all(run.join(".cutline/cache/html")).unwrap();
        let job = |name: &str, cache: &Utf8Path| {
            let f = run.join(format!(".cutline/cache/html/{name}.json"));
            std::fs::write(&f, serde_json::json!({"job": "html", "cache_dir": cache}).to_string()).unwrap();
            vec![BROWSER_JOB.to_string(), f.to_string()]
        };
        assert_eq!(check_browser_job(&run, &job("ok", &run.join(".cutline/cache/html"))), Ok(()));
        let out = Utf8Path::from_path(d.path()).unwrap().join("elsewhere");
        assert!(check_browser_job(&run, &job("out", &out)).unwrap_err().contains("only write inside"));
        assert!(check_browser_job(&run, &job("up", &run.join("../elsewhere")))
            .unwrap_err()
            .contains("only write inside"));
        let stray = Utf8Path::from_path(d.path()).unwrap().join("stray.json");
        std::fs::write(&stray, "{}").unwrap();
        let err = check_browser_job(&run, &[BROWSER_JOB.into(), stray.to_string()]).unwrap_err();
        assert!(err.contains("isn't a file inside the run folder"), "{err}");

        // the host refuses it before running anything
        let setup = HostSetup {
            dir: run.join("logs/relay"),
            helper: Utf8PathBuf::from("/nonexistent/video-studio"),
            context_file: run.join("context.json"),
            run_folder: run.clone(),
            web_access: false,
        };
        let r = super::run(&setup, &RelayRequest { args: job("bad", &out), cwd: run.to_string() });
        assert_eq!(r.code, 2);
        assert!(r.stderr.contains("only write inside"), "{}", r.stderr);
    }
}
