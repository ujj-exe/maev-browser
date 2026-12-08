//! Motion and state for blocks ported from Bencho's free blocks (bencho.dev): the spring every block
//! settles on, rolling digits (Rolling counter / Context meter's figure), Slide to confirm, Liquid toggle,
//! Toast stack and Step player. Rebuilt for gpui; the drawing lives with the views in main.rs.
//!
//! Copyright (c) 2026 Lorenzo Cabra
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
//! associated documentation files (the "Software"), to deal in the Software without restriction,
//! including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense,
//! and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so,
//! subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all copies or substantial
//! portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
//! LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
//! WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
//! SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::time::{Duration, Instant};

/// Bencho's lab/spring: velocity toward the target, damped per 60th of a second (damping raised to dt,
/// so a dropped frame loses the same energy as the frames it replaced). `tune` 0..100: 0 heavy, 100 lively.
#[derive(Clone, Copy, Debug)]
pub struct Spring { pub pos: f32, pub vel: f32, pub target: f32, tune: f32, eps: f32 }

impl Spring {
    pub fn new(v: f32, tune: f32, eps: f32) -> Self { Self { pos: v, vel: 0., target: v, tune, eps } }
    pub fn busy(&self) -> bool { self.pos != self.target || self.vel != 0. }
    pub fn snap(&mut self, v: f32) { self.pos = v; self.target = v; self.vel = 0.; }
    /// One step of `dt` 60ths of a second; true while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if !self.busy() { return false; }
        let k = 0.08 + self.tune / 100. * 0.16;
        let d = 0.62 + self.tune / 100. * 0.2;
        self.vel += (self.target - self.pos) * k * dt;
        self.vel *= d.powf(dt);
        self.pos += self.vel * dt;
        if (self.target - self.pos).abs() < self.eps && self.vel.abs() < self.eps { self.snap(self.target); return false; }
        true
    }
}

/// Frame clock: 60ths of a second since the last frame, capped at 2.5 like Bencho's loops.
#[derive(Default)]
pub struct Clock(Option<Instant>);
impl Clock {
    pub fn tick(&mut self) -> f32 {
        let now = Instant::now();
        let dt = self.0.map_or(1., |t| (now - t).as_secs_f32() * 60.).clamp(0., 2.5);
        self.0 = Some(now);
        dt
    }
    /// Parks the clock when nothing moves, so the next start is one frame, not the idle gap.
    pub fn park(&mut self) { self.0 = None; }
}

// ---------- Rolling counter ----------

/// Each digit is a 0–9 strip behind a window. A column counts rather than shows: 9 → 0 rolls forward
/// one step, never back through eight digits. Columns move from the right, 45 ms apart, so a carry
/// ripples up the number.
#[derive(Default)]
pub struct Roll { cols: Vec<Col> } // index 0 = rightmost character

struct Col { s: Spring, due: Vec<(Instant, f32)> }

const STAGGER: Duration = Duration::from_millis(45);

impl Roll {
    /// Points the strips at `text`; `up` rolls forward (growing), else back.
    /// Returns true if anything has to roll.
    pub fn set(&mut self, text: &str, up: bool) -> bool {
        let mut moved = false;
        let digits: Vec<Option<u32>> = text.chars().rev().map(|c| c.to_digit(10)).collect();
        let fresh = self.cols.is_empty();
        self.cols.resize_with(digits.len(), || Col { s: Spring::new(0., 45., 0.004), due: vec![] });
        let now = Instant::now();
        for (i, (col, d)) in self.cols.iter_mut().zip(digits).enumerate() {
            let Some(d) = d else { continue };
            let last = col.due.last().map_or(col.s.target, |x| x.1);
            let cur = last.round() as i64;
            let have = cur.rem_euclid(10);
            if have == d as i64 { continue; }
            let mut t = cur - have + d as i64;
            if up && t < cur { t += 10; }
            if !up && t > cur { t -= 10; }
            if fresh { col.s.snap(t as f32); } else { col.due.push((now + STAGGER * i as u32, t as f32)); moved = true; }
        }
        moved
    }
    /// Advances the strips; true while any moves.
    pub fn step(&mut self, dt: f32) -> bool {
        let now = Instant::now();
        let mut busy = false;
        for c in &mut self.cols {
            while c.due.first().is_some_and(|d| d.0 <= now) { c.s.target = c.due.remove(0).1; }
            busy |= !c.due.is_empty();
            busy |= c.s.step(dt);
        }
        busy
    }
    /// Strip offset of the character `i` places from the right, in digits (0.0..10.0).
    pub fn at(&self, i: usize) -> f32 { self.cols.get(i).map_or(0., |c| c.s.pos.rem_euclid(10.)) }
}

// ---------- Slide to confirm ----------

pub const SLIDE_W: f32 = 280.;
pub const SLIDE_H: f32 = 56.;
pub const SLIDE_PAD: f32 = 4.;
pub const SLIDE_GRIP: f32 = SLIDE_H - SLIDE_PAD * 2.;
pub const SLIDE_TRAVEL: f32 = SLIDE_W - SLIDE_PAD * 2. - SLIDE_GRIP;

/// The handle follows the pointer exactly; the end of the track is the commit (no knock-able
/// threshold). On commit the handle unfurls left to fill the track and its arrow becomes a check.
pub struct Slide { pub x: Spring, pub grab: Option<(f32, f32)>, pub fill: Spring, pub done: Option<Instant> }

impl Default for Slide {
    fn default() -> Self { Self { x: Spring::new(0., 30., 0.05), grab: None, fill: Spring::new(0., 20., 0.05), done: None } }
}

impl Slide {
    pub fn press(&mut self, mouse_x: f32) { if self.done.is_none() { self.grab = Some((mouse_x, self.x.pos)); } }
    /// Drag; true when this move reached the end and committed.
    pub fn drag(&mut self, mouse_x: f32) -> bool {
        let Some((m0, x0)) = self.grab else { return false };
        self.x.snap((x0 + mouse_x - m0).clamp(0., SLIDE_TRAVEL));
        if self.x.pos >= SLIDE_TRAVEL - 0.5 { self.commit(); return true; }
        false
    }
    /// Let go short of the end: it goes home (the return is under-damped; the clamp turns that into a give).
    pub fn release(&mut self) { if self.grab.take().is_some() && self.done.is_none() { self.x.target = 0.; } }
    fn commit(&mut self) {
        self.grab = None;
        self.done = Some(Instant::now());
        self.fill.target = SLIDE_TRAVEL;
    }
    pub fn step(&mut self, dt: f32) -> bool { self.x.step(dt) | self.fill.step(dt) }
    /// Left edge and width of the handle: during the unfurl the right edge stays put by arithmetic.
    pub fn handle(&self) -> (f32, f32) {
        if self.done.is_some() { let f = self.fill.pos; (SLIDE_TRAVEL - f, SLIDE_GRIP + f) } else { (self.x.pos.clamp(0., SLIDE_TRAVEL), SLIDE_GRIP) }
    }
    /// The label gives up its ink over the first 55% of the travel.
    pub fn label_alpha(&self) -> f32 { if self.done.is_some() { 1. } else { 1. - (self.x.pos / (SLIDE_TRAVEL * 0.55)).clamp(0., 1.) } }
}

// ---------- Liquid toggle ----------

pub const TOGGLE_W: f32 = 40.;
pub const TOGGLE_H: f32 = 22.;
pub const TOGGLE_THUMB: f32 = 16.;
const TOGGLE_PAD: f32 = (TOGGLE_H - TOGGLE_THUMB) / 2.;

/// Two blobs: the thumb crosses at once and a smaller drop follows late, so mid-crossing the pair reads
/// as one waisted capsule. (Bencho thresholds an SVG blur; here the waist is drawn as a bridge.)
pub struct Toggle { pub thumb: Spring, pub drop: Spring }

impl Toggle {
    pub fn new(on: bool) -> Self { let x = Self::x(on); Self { thumb: Spring::new(x, 22., 0.05), drop: Spring::new(x, 4., 0.05) } }
    fn x(on: bool) -> f32 { if on { TOGGLE_W - TOGGLE_THUMB - TOGGLE_PAD } else { TOGGLE_PAD } }
    pub fn set(&mut self, on: bool) { self.thumb.target = Self::x(on); self.drop.target = Self::x(on); }
    pub fn step(&mut self, dt: f32) -> bool { self.thumb.step(dt) | self.drop.step(dt) }
    pub fn pad() -> f32 { TOGGLE_PAD }
}

// ---------- Toast stack ----------

pub const TOAST_H: f32 = 64.;
const TOAST_LIFE: Duration = Duration::from_secs(8);

pub struct Toast { pub id: usize, pub icon: &'static str, pub title: String, pub body: String, pub task: Option<usize>, pub born: Instant, pub y: Spring }

/// Newest in front; the two before it tucked behind, a sliver of each showing, a step smaller each.
/// Hover the stack and it fans out into a list. Every move is the same spring to a new place.
#[derive(Default)]
pub struct Toasts { pub list: Vec<Toast>, pub open: bool, next: usize }

impl Toasts {
    pub fn push(&mut self, icon: &'static str, title: String, body: String, task: Option<usize>) {
        self.next += 1;
        self.list.push(Toast { id: self.next, icon, title, body, task, born: Instant::now(), y: Spring::new(-TOAST_H, 35., 0.05) });
    }
    pub fn dismiss(&mut self, id: usize) { self.list.retain(|t| t.id != id); }
    /// Depth 0 is the front toast.
    pub fn shown(&self) -> impl Iterator<Item = (usize, &Toast)> { self.list.iter().rev().take(3).enumerate() }
    pub fn step(&mut self, dt: f32) -> bool {
        if !self.open { self.list.retain(|t| t.born.elapsed() < TOAST_LIFE); }
        let open = self.open;
        let mut busy = !self.list.is_empty() && !open; // keep ticking to expire them
        let n = self.list.len();
        for (i, t) in self.list.iter_mut().enumerate() {
            let depth = (n - 1 - i) as f32;
            t.y.target = if open { depth * (TOAST_H + 8.) } else { depth * 10. };
            busy |= t.y.step(dt);
        }
        busy
    }
}

// ---------- Step player ----------

pub const STEP_DOT: f32 = 8.;
pub const STEP_BAR: f32 = 36.;
pub const STEP_GAP: f32 = 8.;
const STEP_HOLD: Duration = Duration::from_millis(1200);

/// A row of dots, the current step stretched into a bar that fills while it shows; full, the bar
/// eases over to the next dot. Here each dot is a step of the agent's run and the bar replays its picture.
#[derive(Default)]
pub struct Player { pub at: Option<usize>, pub since: Option<Instant> }

impl Player {
    pub fn playing(&self) -> bool { self.since.is_some() }
    pub fn play(&mut self, count: usize) {
        if count == 0 { return; }
        if self.at.is_none_or(|a| a + 1 >= count) { self.at = Some(0); }
        self.since = Some(Instant::now());
    }
    pub fn pause(&mut self) { self.since = None; }
    pub fn pick(&mut self, i: Option<usize>) { self.at = i; self.since = None; }
    /// Fill of the current bar 0..1; moves on when full, back to live after the last step.
    pub fn step(&mut self, count: usize) -> f32 {
        let Some(t) = self.since else { return 0. };
        let p = t.elapsed().as_secs_f32() / STEP_HOLD.as_secs_f32();
        if p < 1. { return p; }
        match self.at { Some(a) if a + 1 < count => { self.at = Some(a + 1); self.since = Some(Instant::now()); 0. } _ => { self.at = None; self.since = None; 0. } }
    }
}

#[test]
fn blocks_motion() {
    let mut s = Spring::new(0., 45., 0.004);
    s.target = 1.;
    let mut n = 0;
    while s.step(1.) { n += 1; assert!(n < 400); }
    assert_eq!(s.pos, 1.);

    let mut r = Roll::default();
    r.set("09", true);
    assert_eq!((r.at(1), r.at(0)), (0., 9.));
    r.set("10", true); // ones roll forward 9 → 10 (shows 0), tens 0 → 1
    std::thread::sleep(STAGGER * 2);
    for _ in 0..600 { r.step(1.); }
    assert_eq!((r.at(1), r.at(0)), (1., 0.));
    assert_eq!(r.cols[0].s.pos, 10.);

    let mut sl = Slide::default();
    sl.press(100.);
    assert!(!sl.drag(150.));
    assert_eq!(sl.handle(), (50., SLIDE_GRIP));
    assert!(sl.drag(100. + SLIDE_TRAVEL + 30.));
    assert!(sl.done.is_some());
    for _ in 0..600 { sl.step(1.); }
    assert_eq!(sl.handle(), (0., SLIDE_GRIP + SLIDE_TRAVEL)); // fills the track, right edge unmoved

    let mut p = Player::default();
    p.play(3);
    assert_eq!(p.at, Some(0));
}
