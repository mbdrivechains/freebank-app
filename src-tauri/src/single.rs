//! One FreeBank window per app folder (v0.7.15; ux's FRICTION 103: a second copy took the first for its background
//! part, and closing both left a background part the next start didn't stop, as `phone.pid` holds one).
//!
//! The open app holds `app.lock` (flock) in the top folder for its whole life. A second start asks it to come forward
//! (`front-please`); once it has, the second start quits. A copy that is quitting doesn't answer, so a start meanwhile
//! waits for it to finish, as does a start the app made itself (an update, a network switch: front.rs's mark).
//! Unix only, as the app is; the background part (`--phone-background`) never takes the lock.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const LOCK: &str = "app.lock";
const ASK: &str = "front-please";
/// How long the open copy has to answer before it counts as quitting.
const ANSWER_WAIT: Duration = Duration::from_secs(3);
/// How long a start waits for a copy that is quitting (its node may take a while to stop).
const QUIT_WAIT: Duration = Duration::from_secs(180);
static QUITTING: AtomicBool = AtomicBool::new(false);

/// The lock, held while the app runs (managed state); None when its file couldn't be opened (the app runs anyway).
pub struct Held(#[allow(dead_code)] Option<File>);

pub enum Start {
    /// This is the one copy.
    Go(Held),
    /// Another copy is open and came forward, or never let go: this one quits.
    Quit,
}

enum Lock {
    Got(File),
    Busy,
    /// The file can't be opened (a read-only folder, say): no guard rather than no app.
    NoFile,
}

fn try_lock(top: &Path) -> Lock {
    let _ = std::fs::create_dir_all(top);
    let Ok(f) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(top.join(LOCK)) else {
        return Lock::NoFile;
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: flock on a descriptor this File owns; released when it closes (opened close-on-exec, so neither the
        // node nor the background part inherits it).
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Lock::Busy;
        }
    }
    Lock::Got(f)
}

/// At start, before anything else. `restarted`: the app restarted itself (front.rs's mark is there).
pub fn start(top: &Path, restarted: bool) -> Start {
    start_with(top, restarted, ANSWER_WAIT, QUIT_WAIT)
}

fn start_with(top: &Path, restarted: bool, answer: Duration, wait: Duration) -> Start {
    let ask = top.join(ASK);
    let deadline = Instant::now() + wait;
    let mut asked: Option<Instant> = None;
    loop {
        match try_lock(top) {
            Lock::Got(f) => {
                // An ask left by a start that gave up, or this one's own.
                let _ = std::fs::remove_file(&ask);
                return Start::Go(Held(Some(f)));
            }
            Lock::NoFile => return Start::Go(Held(None)),
            Lock::Busy => {}
        }
        if !restarted {
            match asked {
                None => {
                    let _ = std::fs::write(&ask, b"");
                    asked = Some(Instant::now());
                }
                // The open copy took the ask: it's in front now.
                Some(_) if !ask.exists() => return Start::Quit,
                // No answer: it's quitting. Ask again, for whichever copy holds the lock next.
                Some(t) if t.elapsed() > answer => {
                    let _ = std::fs::write(&ask, b"");
                    asked = Some(Instant::now());
                }
                Some(_) => {}
            }
        }
        if Instant::now() > deadline {
            return Start::Quit;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// The app is quitting or restarting: it answers no more asks, so a start waits for it.
pub fn quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

/// Another start asked this copy to come forward (and it isn't quitting): the ask is taken.
fn take_ask(top: &Path) -> bool {
    !QUITTING.load(Ordering::SeqCst) && std::fs::remove_file(top.join(ASK)).is_ok()
}

/// The open copy: comes forward when another start asks.
pub fn answer_asks(app: &tauri::AppHandle, top: &Path) {
    use tauri::Manager;
    let (app, top) = (app.clone(), top.to_path_buf());
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(500));
        if QUITTING.load(Ordering::SeqCst) {
            return;
        }
        if take_ask(&top) {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
            crate::activity::note("another start: this window to the front");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fb-single-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_second_start_brings_the_open_one_forward_and_quits() {
        let top = dir("second");
        let Start::Go(_held) = start_with(&top, false, MS(300), MS(3000)) else { panic!("the first start runs") };
        // The open copy answers: it takes the ask.
        let t = top.clone();
        let answer = std::thread::spawn(move || {
            for _ in 0..40 {
                std::thread::sleep(MS(50));
                if std::fs::remove_file(t.join(ASK)).is_ok() {
                    return true;
                }
            }
            false
        });
        let started = Instant::now();
        assert!(matches!(start_with(&top, false, MS(300), MS(3000)), Start::Quit));
        assert!(answer.join().unwrap(), "it asked");
        assert!(started.elapsed() < MS(1500), "quits once answered");
    }

    #[test]
    fn a_start_waits_for_a_copy_that_is_quitting() {
        let top = dir("quitting");
        let Start::Go(held) = start_with(&top, false, MS(200), MS(3000)) else { panic!() };
        // Nobody answers (quitting), and the lock goes a moment later.
        let drop_later = std::thread::spawn(move || {
            std::thread::sleep(MS(700));
            drop(held);
        });
        assert!(matches!(start_with(&top, false, MS(200), MS(3000)), Start::Go(_)));
        drop_later.join().unwrap();
        assert!(!top.join(ASK).exists(), "no ask left behind");
    }

    #[test]
    fn a_restart_never_asks_and_gives_up_at_the_deadline() {
        let top = dir("restart");
        let Start::Go(_held) = start_with(&top, false, MS(200), MS(3000)) else { panic!() };
        assert!(matches!(start_with(&top, true, MS(200), MS(400)), Start::Quit));
        assert!(!top.join(ASK).exists(), "a restart doesn't ask the old copy forward");
    }

    #[test]
    fn the_first_start_makes_the_folder() {
        let top = dir("fresh").join("not-yet");
        assert!(matches!(start_with(&top, false, MS(200), MS(400)), Start::Go(Held(Some(_)))));
    }

    #[test]
    fn a_quitting_copy_takes_no_asks() {
        let top = dir("take");
        std::fs::write(top.join(ASK), b"").unwrap();
        quitting();
        assert!(!take_ask(&top));
        assert!(top.join(ASK).exists());
        QUITTING.store(false, Ordering::SeqCst);
        assert!(take_ask(&top));
    }
}
