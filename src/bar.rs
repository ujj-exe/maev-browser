//! The ⌃⌥ prompt bar: a floating bar that rises just above the bottom edge of the page (a small window attached to Maev's). What you type goes to Maev's ongoing conversation
//! (so it remembers what happened before), with the page you're on; Maev's browser tools act on that tab.
//! The latest answer floats above the bar for a few seconds (click it to keep it and read); the bar shows what Maev is
//! doing and any approval it needs.

use crate::{Maev, md_style, native, orb, runner::Step, ui};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};

pub const W: f32 = 640.;
/// Room above and beside the bar for its shadow.
const PAD: f32 = 16.;
/// Gap between the bar and the page's bottom edge: it floats.
const GAP: f32 = 14.;
/// The window's height before the bar is measured: just the prompt row.
pub const H: f32 = 56. + PAD + GAP;

pub struct Bar {
    maev: WeakEntity<Maev>,
    input: Entity<InputState>,
    born: Instant,
    /// Set when closing: the bar plays its exit, then the window goes.
    leaving: Option<Instant>,
    /// The bar's measured height (set while painting) and the window height last applied.
    measured: Rc<Cell<f32>>,
    fit: f32,
    /// Steps already in the conversation when the bar opened: their answers stay in the chat, not here.
    since: usize,
    /// ⌃⌥ held with nothing else: releasing it closes the bar (the app-wide monitor may miss it while the bar has focus).
    chord: bool,
    /// The answer on show, when it finished, and whether you clicked it open to read (then it stays).
    reply_seen: String,
    reply_at: Option<Instant>,
    pinned: bool,
    _subs: Vec<Subscription>,
}

/// An answer shows this long, then the bar goes back to just the prompt (unless you click it to read).
const SHOW: f32 = 5.;

impl Bar {
    pub fn new(maev: Entity<Maev>, parent: *mut std::ffi::c_void, window: &mut Window, cx: &mut Context<Self>) -> Self {
        native::plain_panel(native::content_view(window));
        native::attach(native::content_view(window), parent);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Ask about this page, or tell Maev what to do"));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe_in(&input, window, |b: &mut Self, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) { b.send(window, cx); }
        });
        let obs = cx.observe(&maev, |_, _, cx| cx.notify());
        let since = maev.read(cx).tasks[0].state().steps.len();
        Self { maev: maev.downgrade(), input, born: Instant::now(), leaving: None, measured: Rc::new(Cell::new(0.)), fit: H, since, chord: false, reply_seen: String::new(), reply_at: None, pinned: false, _subs: vec![sub, obs] }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        let Some(m) = self.maev.upgrade() else { return };
        if !text.is_empty() && m.update(cx, |m, cx| m.ask_bar(&text, cx)) { self.input.update(cx, |i, cx| i.set_value("", window, cx)); }
    }

    pub fn close(&mut self, window: &mut Window, _: &mut Context<Self>) {
        if self.leaving.is_none() { self.leaving = Some(Instant::now()); window.refresh(); }
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(task) = self.maev.upgrade().map(|m| m.read(cx).tasks[0].clone()) else { return div() };
        let st = task.state();
        // The latest turn: everything after your last message.
        let from = st.steps.iter().rposition(|s| matches!(s, Step::User(_))).map_or(st.steps.len(), |i| i + 1);
        let turn = &st.steps[from..];
        // Opens as just the prompt: an answer shows only for what you asked since.
        let reply = (from > self.since).then(|| turn.iter().rev().find_map(|s| if let Step::Text(t) = s { Some(t.clone()) } else { None })).flatten();
        let doing = st.running.then(|| {
            let l = turn.iter().rev().find_map(|s| match s { Step::Tool { label, done: false, .. } => Some(label.clone()), _ => None });
            let secs = st.started.map_or(0, |t| t.elapsed().as_secs());
            format!("{} · {secs}s", l.unwrap_or_else(|| "Thinking".into()))
        });
        let ask = st.approval.as_ref().map(|a| a.0.clone());
        let running = st.running;
        drop(st);

        // Entrance: floats up from the page's bottom edge, fading in. While Maev works the spinner turns.
        let t = (self.born.elapsed().as_secs_f32() / 0.38).min(1.);
        let mut e = 1. - (1. - t).powi(3);
        // Exit: sinks and fades the way it came, a bit quicker.
        if let Some(l) = self.leaving {
            let k = (l.elapsed().as_secs_f32() / 0.2).min(1.);
            e = e.min(1. - k * k);
            if k >= 1. {
                window.remove_window();
                let m = self.maev.clone();
                cx.defer(move |cx| { if let Some(m) = m.upgrade() { m.update(cx, |m, cx| m.bar_closed(cx)); } });
                return div();
            }
        }
        // A new answer resets the clock, which starts once it's complete.
        if let Some(r) = reply.as_ref().filter(|r| **r != self.reply_seen) { self.reply_seen = r.clone(); self.reply_at = None; self.pinned = false; }
        if reply.is_some() && !running && self.reply_at.is_none() { self.reply_at = Some(Instant::now()); }
        let age = self.reply_at.map_or(0., |t| t.elapsed().as_secs_f32());
        let shown = if self.pinned || running { 1. } else { ((SHOW - age) / 0.35).clamp(0., 1.) };
        let reply = reply.filter(|_| shown > 0.);
        let pinned = self.pinned;
        if t < 1. || running || self.leaving.is_some() || (reply.is_some() && !pinned) { window.request_animation_frame(); }
        // Fit the window to the bar, bottom edge fixed (measured last frame).
        let want = self.measured.get() + PAD + GAP;
        if self.measured.get() > 0. && (want - self.fit).abs() > 0.5 {
            self.fit = want;
            // After this frame: a resize during drawing is dropped by gpui, which then draws at the old size.
            let view = native::content_view(window) as usize;
            cx.defer(move |_| native::fit_height(view as *mut std::ffi::c_void, want as f64));
        }
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let spin = svg().path("icons/loader-circle.svg").size_4().flex_none().text_color(rgb(ui::BLUE))
            .with_transformation(Transformation::rotate(radians((ms % 1000) as f32 / 1000. * std::f32::consts::TAU)));
        let icon = |name: &str, c: Rgba| svg().path(format!("icons/{name}.svg")).size_4().text_color(c);
        let btn = |id: &'static str, strong: bool| div().id(id).px_3().h(px(30.)).rounded(px(8.)).flex().items_center().text_sm()
            .bg(if strong { ui::text() } else { ui::hover() }).text_color(if strong { ui::card() } else { ui::text() });
        let measured = self.measured.clone();
        let t2 = task.clone();

        let rise = (1. - e) * 24.;
        let card = || div().w_full().rounded(px(20.)).bg(ui::card()).border_1().border_color(ui::hairline()).shadow_lg().overflow_hidden();
        div().size_full().pt(px(PAD)).px(px(PAD)).pb(px(GAP)).flex().flex_col().justify_end().overflow_hidden()
            .on_key_down(cx.listener(|b, e: &KeyDownEvent, window, cx| { b.chord = false; if e.keystroke.key == "escape" { b.close(window, cx) } }))
            .on_modifiers_changed(cx.listener(|b, e: &ModifiersChangedEvent, window, cx| {
                let m = e.modifiers;
                if m.control && m.alt && !m.shift && !m.platform { b.chord = true; }
                else if !(m.control || m.alt || m.shift || m.platform) && std::mem::take(&mut b.chord) { b.close(window, cx); }
                else if m.shift || m.platform { b.chord = false; }
            }))
            // The answer floats above the bar as its own card; the window fits both (measured here).
            .child((div().relative().top(px(rise)).opacity(e).w_full().flex().flex_col().gap_2().flex_none())
                .child(canvas(move |b, window, _| {
                    let h = f32::from(b.size.height);
                    if (measured.get() - h).abs() > 0.5 { measured.set(h); window.request_animation_frame(); }
                }, |_, _, _, _| {}).absolute().top_0().left_0().size_full())
                // A glance: three lines, gone after a few seconds. Click to read it all; click again to put it away.
                .when_some(reply, |d, text| d.child(card().id("bar-reply").opacity(shown).cursor_pointer()
                    .px_5().py_3().text_size(px(14.)).line_height(px(22.)).text_color(ui::text())
                    .map(|c| if pinned { c.max_h(px(340.)).overflow_y_scroll() } else { c.max_h(px(22. * 3. + 24.)) })
                    .child(gpui_kit::component::text::TextView::markdown("bar-md", text).style(md_style()))
                    .on_click(cx.listener(|b, _, _, cx| {
                        if b.pinned { b.pinned = false; b.reply_at = Instant::now().checked_sub(std::time::Duration::from_secs(60)); }
                        else { b.pinned = true; }
                        cx.notify();
                    }))))
                .child(card().flex().flex_col()
                    .child(div().flex().items_center().gap_3().pl_4().pr(px(8.)).h(px(56.))
                        .child(if running { spin.size(px(22.)).into_any_element() } else { img(orb::image(0)).size(px(22.)).into_any_element() })
                        .child(div().flex_1().min_w_0().text_base().child(Input::new(&self.input).appearance(false)))
                        .when_some(doing, |d, l| d.child(div().max_w(px(220.)).truncate().text_sm().text_color(ui::muted()).child(l)))
                        .child(div().id("bar-send").size(px(34.)).rounded_full().flex().items_center().justify_center()
                            .bg(if running { ui::text() } else { ui::hover() })
                            .child(icon(if running { "square" } else { "arrow-up" }, if running { ui::card() } else { ui::muted() }))
                            .on_click(cx.listener(move |b, _, window, cx| if t2.state().running { t2.interrupt() } else { b.send(window, cx) }))))
                    .when_some(ask, |d, what| {
                        let (a, b) = (task.clone(), task.clone());
                        d.child(div().flex().items_center().gap_2().px_4().pb_3()
                            .child(div().flex_1().min_w_0().text_sm().text_color(ui::text()).child(what))
                            .child(btn("bar-deny", false).child("Deny").on_click(move |_, _, _| a.answer(false)))
                            .child(btn("bar-allow", true).child("Allow").on_click(move |_, _, _| b.answer(true))))
                    })))
    }
}
