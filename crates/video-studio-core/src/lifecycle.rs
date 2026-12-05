//! Quitting the app (BUG-frank-koala-TEA9): stops the runs and assistant turns this process
//! started, and everything they left running, before the process exits.
//!
//! Stopping a run or a turn only raises a flag; a thread of this process then interrupts the
//! agent and, after a grace period, kills its tree. An app that exits right after raising the flag
//! takes that thread with it, and the agent and its helpers go on under `launchd`. So the shell
//! calls [`shutdown`] and exits only when it returns.
//!
//! Only process groups this process created are signalled ([`ProcessGroup`](crate::platform)
//! records them): a `video-studio` started on its own, in a terminal say, is left alone.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// How long runs and turns get to stop by themselves. An agent is killed 5 seconds after its
/// interrupt (runs) or 2.5 (assistant turns), so this leaves time to write the run's record.
pub const GRACE: Duration = Duration::from_secs(8);
/// How long killed processes get to be reaped and their runs to write their records.
pub const AFTER_KILL: Duration = Duration::from_secs(2);

static CLOSING: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);
type Stop = Arc<dyn Fn() + Send + Sync>;
static WORK: Mutex<BTreeMap<u64, Stop>> = Mutex::new(BTreeMap::new());

/// A run or turn in progress. Dropping it says the work has ended.
pub struct Work(u64);

impl Drop for Work {
    fn drop(&mut self) {
        WORK.lock().unwrap().remove(&self.0);
    }
}

/// Registers work that [`shutdown`] stops and waits for. Refused once the app is quitting.
pub fn begin(stop: impl Fn() + Send + Sync + 'static) -> Result<Work> {
    let mut work = WORK.lock().unwrap();
    // checked under the lock, so shutdown sees every piece of work that got in
    if closing() {
        return Err(Error::Environment("Syncfusion Video Studio is quitting.".into()));
    }
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    work.insert(id, Arc::new(stop));
    Ok(Work(id))
}

/// Whether the app is quitting: nothing new may start.
pub fn closing() -> bool {
    CLOSING.load(Ordering::SeqCst)
}

/// Stops all work, waits for it up to `grace`, then kills what is left. Returns within
/// `grace` + [`AFTER_KILL`]; true when nothing had to be killed.
pub fn shutdown(grace: Duration) -> bool {
    let stops: Vec<Stop> = {
        let work = WORK.lock().unwrap();
        CLOSING.store(true, Ordering::SeqCst);
        work.values().cloned().collect()
    };
    for stop in stops {
        stop();
    }
    let idle = || WORK.lock().unwrap().is_empty();
    let wait = |limit: Duration| {
        let deadline = Instant::now() + limit;
        while !idle() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        idle()
    };
    let clean = wait(grace);
    let killed = crate::platform::ProcessGroup::kill_owned();
    if !clean {
        wait(AFTER_KILL);
    }
    clean && killed == 0
}
