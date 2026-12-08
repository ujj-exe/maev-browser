//! Updates. Maev is built from source by install.sh, so updating is running it again: the copy in
//! /Applications checks GitHub for a newer commit than the one it was built from, and a toolbar button
//! rebuilds it in the background, then restarts into the new build.

use std::{process::Command, sync::atomic::{AtomicU8, Ordering::Relaxed}, time::Duration};

pub const NONE: u8 = 0;
pub const AVAILABLE: u8 = 1;
pub const INSTALLING: u8 = 2;
pub const READY: u8 = 3;
pub const FAILED: u8 = 4;
pub static STATE: AtomicU8 = AtomicU8::new(NONE);

const APP: &str = "/Applications/Maev.app";
const REPO: &str = "https://api.github.com/repos/ujj-exe/maev-browser/commits/main";
const INSTALL: &str = "https://raw.githubusercontent.com/ujj-exe/maev-browser/main/install.sh";

/// The commit this build came from (written by the bundler). Only the installed copy updates itself;
/// a dev build in target/ never does.
fn built() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    if !exe.starts_with(APP) { return None; }
    let c = std::fs::read_to_string(exe.parent()?.parent()?.join("Resources/commit")).ok()?;
    Some(c.trim().to_string()).filter(|c| c.len() == 40)
}

fn newer(built: &str, latest: &str) -> bool { latest.len() == 40 && latest != built }

/// Checks at launch, then every 6 hours (well under GitHub's 60 unauthenticated calls an hour).
pub fn watch() {
    let Some(b) = built() else { return };
    std::thread::spawn(move || loop {
        if STATE.load(Relaxed) == NONE {
            let out = Command::new("curl").args(["-fsS", "-m", "15", "-H", "Accept: application/vnd.github.sha", REPO]).output();
            if let Some(o) = out.ok().filter(|o| o.status.success()) {
                if newer(&b, String::from_utf8_lossy(&o.stdout).trim()) { STATE.store(AVAILABLE, Relaxed); }
            }
        }
        std::thread::sleep(Duration::from_secs(6 * 3600));
    });
}

/// Rebuilds and replaces /Applications/Maev.app; the running app keeps going until restart().
pub fn install() {
    if STATE.swap(INSTALLING, Relaxed) == INSTALLING { return; }
    std::thread::spawn(|| {
        let ok = Command::new("sh").args(["-c", &format!("set -o pipefail; curl -fsSL {INSTALL} | MAEV_UPDATE=1 sh")])
            .status().is_ok_and(|s| s.success());
        STATE.store(if ok { READY } else { FAILED }, Relaxed);
    });
}

/// Opens the new build once this one has quit.
pub fn restart() {
    let pid = std::process::id();
    let _ = Command::new("sh").args(["-c", &format!("while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; open {APP}")]).spawn();
}

#[test]
fn update_check() {
    let a = "a".repeat(40);
    assert!(!newer(&a, &a));
    assert!(newer(&a, &"b".repeat(40)));
    assert!(!newer(&a, "rate limited"));
}
