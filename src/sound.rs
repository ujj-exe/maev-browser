//! Interface sounds, synthesized at first use (no sound files): typing, a few clicks, agent outcomes.
//! Each cue is a short tone or noise burst with a fast attack and exponential decay, played from memory by NSSound.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::NSSound;
use objc2_foundation::NSData;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub static ON: AtomicBool = AtomicBool::new(true);
/// A tab is playing sound (video, music, a call): cues drop to a third so they never talk over it.
pub static DUCK: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub enum Cue { Key, Space, Tap, ToggleOn, ToggleOff, Open, Close, Success, Error }

const RATE: f32 = 44_100.;

/// A sine `f` Hz (sliding to `f2`) mixed with muffled noise, `ms` long, decaying with time constant `tau` ms.
fn tone(f: f32, f2: f32, ms: f32, tau: f32, noise: f32, vol: f32, seed: &mut u32) -> Vec<f32> {
    let n = (RATE * ms / 1000.) as usize;
    let (mut phase, mut lp) = (0f32, 0f32);
    (0..n).map(|i| {
        let t = i as f32 / n as f32;
        phase += std::f32::consts::TAU * (f + (f2 - f) * t) / RATE;
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (*seed >> 8) as f32 / (1u32 << 24) as f32 * 2. - 1.;
        lp += 0.3 * (white - lp); // one-pole low-pass near 2.5 kHz: hiss without the sharp top
        let env = (1. - (-(i as f32) / (RATE * 0.002)).exp()) * (-(i as f32) / (RATE * tau / 1000.)).exp(); // 2 ms attack: no click edge
        vol * env * (phase.sin() * (1. - noise) + lp * 2. * noise)
    }).collect()
}

/// A keyboard thock: a body whose pitch falls fast from `f0` to `f1`, a muffled click, a small plastic ring at `ring` Hz,
/// then everything above ~2.5 kHz filtered off (that top end is what sounds sharp). Peak normalised to `peak`.
fn thock(f0: f32, f1: f32, body_tau: f32, ms: f32, ring: f32, peak: f32, seed: &mut u32) -> Vec<f32> {
    let n = (RATE * ms / 1000.) as usize;
    let lp = |fc: f32| 1. - (-std::f32::consts::TAU * fc / RATE).exp();
    let (ca, ta) = (lp(1200.), lp(2500.));
    let (mut ph, mut c1, mut c2, mut t1, mut t2) = (0f32, 0f32, 0f32, 0f32, 0f32);
    let mut out: Vec<f32> = (0..n).map(|i| {
        let t = i as f32 / RATE;
        ph += std::f32::consts::TAU * (f1 + (f0 - f1) * (-t * 1000. / 6.).exp()) / RATE;
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (*seed >> 8) as f32 / (1u32 << 24) as f32 * 2. - 1.;
        c1 += ca * (white - c1); c2 += ca * (c1 - c2);
        let x = (1. - (-t / 0.0015).exp())
            * (ph.sin() * (-t * 1000. / body_tau).exp() + c2 * 1.8 * (-t * 1000. / 3.).exp()
               + 0.25 * (std::f32::consts::TAU * ring * t).sin() * (-t * 1000. / 3.).exp());
        t1 += ta * (x - t1); t2 += ta * (t1 - t2);
        t2
    }).collect();
    let max = out.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
    for v in &mut out { *v *= peak / max; }
    out
}

fn cat(parts: &[Vec<f32>], gap_ms: f32) -> Vec<f32> {
    let gap = vec![0.; (RATE * gap_ms / 1000.) as usize];
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() { if i > 0 { out.extend(&gap); } out.extend(p); }
    out
}

fn samples(c: Cue) -> Vec<f32> {
    let s = &mut 0x9E37_79B9u32;
    match c {
        // A creamy thock (picked by ear); Space is the same key, deeper and longer.
        Cue::Key => thock(260., 130., 10., 70., 650., 0.3, s),
        Cue::Space => thock(200., 100., 13., 90., 520., 0.36, s),
        // Glassy tap over a soft knock.
        Cue::Tap => { let mut a = tone(2400., 2300., 40., 9., 0.1, 0.16, s); for (x, k) in a.iter_mut().zip(tone(190., 150., 40., 10., 0.2, 0.3, s)) { *x += k; } a }
        Cue::ToggleOn => cat(&[tone(1300., 1300., 18., 4., 0.4, 0.22, s), tone(1800., 1800., 22., 5., 0.4, 0.22, s)], 22.),
        Cue::ToggleOff => cat(&[tone(1800., 1800., 18., 4., 0.4, 0.22, s), tone(1300., 1300., 22., 5., 0.4, 0.22, s)], 22.),
        Cue::Open => tone(620., 940., 90., 30., 0.05, 0.2, s),
        Cue::Close => tone(940., 620., 90., 30., 0.05, 0.2, s),
        Cue::Success => cat(&[tone(880., 880., 90., 40., 0.02, 0.2, s), tone(1320., 1320., 160., 70., 0.02, 0.2, s)], 10.),
        Cue::Error => cat(&[tone(330., 330., 110., 45., 0.05, 0.24, s), tone(247., 247., 170., 70., 0.05, 0.24, s)], 15.),
    }
}

/// 16-bit mono WAV bytes.
fn wav(x: &[f32]) -> Vec<u8> {
    let data = (x.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    for (tag, v) in [(&b"RIFF"[..], 36 + data), (b"WAVEfmt ", 16)] { b.extend(tag); b.extend(v.to_le_bytes()); }
    b.extend(1u16.to_le_bytes()); b.extend(1u16.to_le_bytes()); // PCM, mono
    b.extend((RATE as u32).to_le_bytes()); b.extend((RATE as u32 * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes()); b.extend(16u16.to_le_bytes());
    b.extend(b"data"); b.extend(data.to_le_bytes());
    for s in x { b.extend(((s.clamp(-1., 1.) * 32767.) as i16).to_le_bytes()); }
    b
}

thread_local! {
    static CACHE: RefCell<Vec<Option<Retained<NSData>>>> = RefCell::new(vec![None; 9]);
    /// Playing sounds: NSSound stops if released, so the last few are kept alive.
    static PLAYING: RefCell<Vec<Retained<NSSound>>> = const { RefCell::new(Vec::new()) };
    static LAST_KEY: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Plays `c` (main thread). Keys typed fast play softer, like a light touch; everything is softer under a playing tab.
pub fn play(c: Cue) {
    if !ON.load(Ordering::Relaxed) { return; }
    let mut vol = if DUCK.load(Ordering::Relaxed) { 0.35 } else { 1. };
    if matches!(c, Cue::Key | Cue::Space) {
        let fast = LAST_KEY.get().is_some_and(|t| t.elapsed().as_millis() < 90);
        LAST_KEY.set(Some(Instant::now()));
        if fast { vol *= 0.6; }
    }
    let data = CACHE.with_borrow_mut(|cache| cache[c as usize].get_or_insert_with(|| NSData::with_bytes(&wav(&samples(c)))).clone());
    let Some(snd) = NSSound::initWithData(NSSound::alloc(), &data) else { return };
    snd.setVolume(vol);
    snd.play();
    PLAYING.with_borrow_mut(|p| { p.retain(|s| s.isPlaying()); p.push(snd); });
}

/// A typed character: Space lands bigger, other printing keys and Backspace click.
pub fn key(ch: &str) {
    match ch {
        " " => play(Cue::Space),
        "backspace" | "delete" | "enter" => play(Cue::Key),
        k if k.chars().count() == 1 => play(Cue::Key),
        _ => {}
    }
}

#[test]
fn wav_header() {
    let b = wav(&samples(Cue::Key));
    assert_eq!(&b[0..4], b"RIFF");
    assert_eq!(&b[8..16], b"WAVEfmt ");
    assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize, b.len() - 44);
    assert!(samples(Cue::Success).iter().all(|x| x.abs() <= 1.));
}
