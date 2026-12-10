//! Updates. GitHub builds Maev on every push to main (.github/workflows/release.yml); the copy in
//! any downloaded copy checks that build's commit against its own, and a toolbar button runs install.sh, which
//! downloads the new build into /Applications, then restarts into it.

use std::{process::Command, sync::{OnceLock, atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed}}, time::Duration};

pub const NONE: u8 = 0;
pub const AVAILABLE: u8 = 1;
pub const INSTALLING: u8 = 2;
pub const READY: u8 = 3;
pub const FAILED: u8 = 4;
pub static STATE: AtomicU8 = AtomicU8::new(NONE);
/// The last check: when (unix seconds, 0 = never), whether GitHub answered, and whether one is running.
static LAST: AtomicU64 = AtomicU64::new(0);
static OK: AtomicBool = AtomicBool::new(false);
static CHECKING: AtomicBool = AtomicBool::new(false);
/// Check now waits this long after any check: at most 30 an hour, under GitHub's 60 unauthenticated calls an hour.
const GAP: u64 = 120;

const APP: &str = "/Applications/Maev.app";
/// The commit of the latest published build (not main's head: that would offer an update GitHub hasn't built yet).
const LATEST: &str = "https://github.com/ujj-exe/maev-browser/releases/download/latest/commit.txt";
const INSTALL: &str = "https://raw.githubusercontent.com/ujj-exe/maev-browser/main/install.sh";

/// The commit this build came from (written by the bundler). A dev build in target/ never updates itself.
fn built() -> Option<String> {
    static B: OnceLock<Option<String>> = OnceLock::new();
    B.get_or_init(read_built).clone()
}

fn read_built() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    // Any downloaded build updates, wherever it runs: /Applications/maev.app (the zip's own name, dragged in by hand),
    // Downloads, or macOS's translocated copy. Only a dev bundle in cargo's target/ doesn't. The update lands in APP.
    if exe.components().any(|c| c.as_os_str() == "target") { return None; }
    let c = std::fs::read_to_string(exe.parent()?.parent()?.join("Resources/commit")).ok()?;
    Some(c.trim().to_string()).filter(|c| c.len() == 40)
}

fn newer(built: &str, latest: &str) -> bool { latest.len() == 40 && latest != built }

/// Checks at launch, then every hour (well under GitHub's 60 unauthenticated calls an hour).
pub fn watch() {
    let Some(b) = built() else { return };
    std::thread::spawn(move || loop {
        if STATE.load(Relaxed) == NONE && !CHECKING.swap(true, Relaxed) { check(&b); }
        std::thread::sleep(Duration::from_secs(3600));
    });
}

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// One call to GitHub. The caller has set CHECKING.
fn check(b: &str) {
    let out = Command::new("curl").args(["-fsSL", "-m", "15", LATEST]).output();
    let latest = out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    OK.store(latest.is_some(), Relaxed);
    if latest.is_some_and(|l| newer(b, &l)) { STATE.store(AVAILABLE, Relaxed); }
    LAST.store(now(), Relaxed);
    CHECKING.store(false, Relaxed);
    crate::runner::DIRTY.store(true, Relaxed); // redraw the settings line
}

/// Downloaded builds update themselves (a dev build in target/ never does).
pub fn installed() -> bool { built().is_some() }

/// Settings' Check now. Does nothing within GAP of the last check, or while one runs.
pub fn check_now() {
    let Some(b) = built() else { return };
    if STATE.load(Relaxed) != NONE || now().saturating_sub(LAST.load(Relaxed)) < GAP || CHECKING.swap(true, Relaxed) { return; }
    std::thread::spawn(move || check(&b));
}

/// The settings line under Updates.
pub fn status() -> String {
    if built().is_none() { return "Development builds don't update themselves".into(); }
    if CHECKING.load(Relaxed) { return "Checking…".into(); }
    match STATE.load(Relaxed) {
        AVAILABLE => return "Update available: Update is in the toolbar".into(),
        INSTALLING => return "Updating…".into(),
        READY => return "Restart Maev to finish updating".into(),
        FAILED => return "The update failed".into(),
        _ => {}
    }
    let last = LAST.load(Relaxed);
    if last == 0 { return "Not checked yet".into(); }
    let mins = now().saturating_sub(last) / 60;
    let when = if mins == 0 { "just now".to_string() } else { format!("{mins} min ago") };
    if OK.load(Relaxed) { format!("Up to date · checked {when}") } else { format!("Couldn't reach GitHub · tried {when}") }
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
