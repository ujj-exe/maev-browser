//! One motion system for the whole app: the same easing and timings everywhere, so every change
//! (pages, toggles, steps, popups) moves with one feel. Immediate mode: ask for a value with its target
//! each frame; when the target changes, the value glides there from wherever it is.

use std::{cell::{Cell, RefCell}, collections::HashMap, time::Instant};

/// Seconds. Slow enough to be seen, quick enough never to wait on.
pub const PAGE: f32 = 0.5;
pub const SLIDE: f32 = 0.42;
pub const ENTER: f32 = 0.45;
/// Small moves that follow a click (the open-tab shape).
pub const FAST: f32 = 0.18;

/// Ease-out quint: fast start, long soft landing (cubic-bezier(0.22, 1, 0.36, 1)-like).
pub fn ease(t: f32) -> f32 { 1. - (1. - t.clamp(0., 1.)).powi(5) }
/// Ease-in-out cubic: soft start and landing, for things that slide a long way in plain sight.
pub fn ease_io(t: f32) -> f32 { let t = t.clamp(0., 1.); if t < 0.5 { 4. * t * t * t } else { 1. - (-2. * t + 2.).powi(3) / 2. } }

struct Tween { from: f32, to: f32, at: Instant, dur: f32, io: bool }

#[derive(Default)]
pub struct Motion { tw: RefCell<HashMap<(&'static str, usize), Tween>>, moving: Cell<bool> }

impl Motion {
    /// The value for `key` heading to `target`; the first ask lands at once.
    pub fn to(&self, key: &'static str, i: usize, target: f32, dur: f32) -> f32 { self.tween(key, i, target, dur, false) }
    /// Like `to`, eased in and out.
    pub fn glide(&self, key: &'static str, i: usize, target: f32, dur: f32) -> f32 { self.tween(key, i, target, dur, true) }
    fn tween(&self, key: &'static str, i: usize, target: f32, dur: f32, io: bool) -> f32 {
        let mut tw = self.tw.borrow_mut();
        let t = tw.entry((key, i)).or_insert(Tween { from: target, to: target, at: Instant::now(), dur, io });
        let now = |t: &Tween| { let x = t.at.elapsed().as_secs_f32() / t.dur; t.from + (t.to - t.from) * if t.io { ease_io(x) } else { ease(x) } };
        if t.to != target { *t = Tween { from: now(t), to: target, at: Instant::now(), dur, io }; }
        if t.at.elapsed().as_secs_f32() < t.dur { self.moving.set(true); }
        now(t)
    }
    /// Puts `key` at `v` at once, with no glide.
    pub fn jump(&self, key: &'static str, i: usize, v: f32) {
        self.tw.borrow_mut().insert((key, i), Tween { from: v, to: v, at: Instant::now(), dur: 0., io: false });
    }
    /// Plays `key` from 0 to 1 again (a page coming in).
    pub fn kick(&self, key: &'static str) {
        self.tw.borrow_mut().insert((key, 0), Tween { from: 0., to: 1., at: Instant::now(), dur: PAGE, io: false });
    }
    /// 0 → 1 for a kicked key (1 if never kicked).
    pub fn play(&self, key: &'static str) -> f32 {
        let tw = self.tw.borrow();
        let Some(t) = tw.get(&(key, 0)) else { return 1. };
        let x = t.at.elapsed().as_secs_f32() / t.dur;
        if x < 1. { self.moving.set(true); }
        ease(x)
    }
    /// True if anything asked this frame is still moving; clears for the next frame.
    pub fn moving(&self) -> bool { self.moving.replace(false) }
}

#[test]
fn motion_glides() {
    let m = Motion::default();
    assert_eq!(m.to("x", 0, 5., 0.1), 5.); // first ask lands
    let v = m.to("x", 0, 10., 0.1);
    assert!((5. ..10.).contains(&v) && m.moving());
    std::thread::sleep(std::time::Duration::from_millis(120));
    assert_eq!(m.to("x", 0, 10., 0.1), 10.);
    assert!(!m.moving());
    assert!((ease(0.) - 0.).abs() < 1e-6 && (ease(1.) - 1.).abs() < 1e-6);
}
