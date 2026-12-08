//! The agent's hands on the page it drives, from any thread: WebKit itself runs on the main thread.
//! Script runs in Maev's own world (the page can't see or tamper with it); input arrives as real,
//! trusted macOS events sent straight to the web view, so it works while the agent's tab is out of sight.

use crate::web;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_web_kit::*;
use serde_json::Value;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Runs `f` on the main thread and returns its result.
pub fn on_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    if MainThreadMarker::new().is_some() { return f(); }
    let (tx, rx) = mpsc::channel();
    dispatch2::DispatchQueue::main().exec_sync(move || { let _ = tx.send(f()); });
    rx.recv().expect("main thread answered")
}

/// Starts `start` on the main thread with a reply channel; waits up to `max` for the answer.
fn ask<R: Send + 'static>(max: Duration, start: impl FnOnce(mpsc::Sender<R>) + Send + 'static) -> Option<R> {
    let (tx, rx) = mpsc::channel();
    on_main(move || start(tx));
    rx.recv_timeout(max).ok()
}

fn ns(s: &str) -> Retained<NSString> { NSString::from_str(s) }

/// Runs a JS function body (it may `return` a promise) in Maev's world on the driven page; the result comes
/// back as JSON. A page that navigates away mid-call answers `Err("navigation: ...")`.
pub fn call(body: &str) -> Result<Value, String> {
    let src = format!("try {{ const r = await (async () => {{ {body}\n}})(); return JSON.stringify({{ v: r === undefined ? null : r }}); }}
        catch (e) {{ return JSON.stringify({{ e: String(e && e.message || e) }}); }}");
    let out = ask(Duration::from_secs(30), move |tx| {
        let mtm = MainThreadMarker::new().unwrap();
        let world = unsafe { WKContentWorld::worldWithName(&ns(web::WORLD), mtm) };
        let done = RcBlock::new(move |res: *mut AnyObject, err: *mut NSError| {
            let _ = tx.send(match unsafe { err.as_ref() } {
                Some(e) => Err(format!("navigation: {}", e.localizedDescription())),
                None => Ok(unsafe { res.as_ref() }.and_then(|r| r.downcast_ref::<NSString>()).map(|s| s.to_string()).unwrap_or_default()),
            });
        });
        unsafe { web::driven().web().callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(&ns(&src), None, None, &world, Some(&done)) };
    }).ok_or("the page did not answer")??;
    let v: Value = serde_json::from_str(&out).map_err(|_| "navigation: no result".to_string())?;
    match v.get("e") { Some(e) => Err(e.as_str().unwrap_or("page script error").chars().take(300).collect()), None => Ok(v["v"].clone()) }
}

/// Opens `url` and waits for it to load (at most `max`). Err with WebKit's reason if it couldn't.
pub fn navigate(url: &str, max: Duration) -> Result<(), String> {
    let url = url.to_string();
    wait_load(max, move |t| t.load_url(&url))
}

pub fn back() -> Result<(), String> { wait_load(Duration::from_secs(5), |t| t.go_back()) }

fn wait_load(max: Duration, go: impl FnOnce(&web::Tab) + Send + 'static) -> Result<(), String> {
    let (id, before) = on_main(move || { let t = web::driven(); let n = web::loads(t.identifier()).0; go(&t); (t.identifier(), n) });
    let until = Instant::now() + max;
    while Instant::now() < until {
        let (n, err) = on_main(move || web::loads(id));
        if n > before { return err.map_or(Ok(()), Err); }
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(()) // still loading: carry on with what's there
}

/// Waits until a page load the page asked for since `before` (page loads started, committed) shows its new
/// page, at most `max`; images and the rest are left to `settle`. The request arrives before our click or key
/// acknowledgement, so it's never missed or waited for blindly.
pub fn await_nav(before: (u32, u32), max: Duration) {
    let until = Instant::now() + max;
    let mut idle = None::<Instant>;
    while Instant::now() < until {
        let ((s, c), loading) = on_main(|| { let t = web::driven(); (web::navs(t.identifier()), unsafe { t.web().isLoading() }) });
        if s == before.0 || c > before.1 { return; }
        // A load that was asked for but never ran (cancelled by the page): don't wait it out.
        if loading { idle = None; } else if idle.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(300) { return; }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// (page loads started, committed) in the driven tab so far.
pub fn navs() -> (u32, u32) { on_main(|| web::navs(web::driven().identifier())) }

/// The driven page's address, from the browser (page script can't fake it).
pub fn url() -> String {
    on_main(|| unsafe { web::driven().web().URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default())
}

/// A trusted click at page point (x, y) in CSS pixels; returns once WebKit has handled it.
pub fn click(x: f64, y: f64) -> Result<(), String> {
    ask(Duration::from_secs(3), move |tx| {
        let t = web::driven();
        let wv = t.web();
        let Some(win) = wv.window() else { let _ = tx.send(()); return };
        let at = wv.convertPoint_toView(NSPoint::new(x, y), None);
        let now = NSProcessInfo::processInfo().systemUptime();
        for (ty, send) in [(NSEventType::MouseMoved, sel!(mouseMoved:)), (NSEventType::LeftMouseDown, sel!(mouseDown:)), (NSEventType::LeftMouseUp, sel!(mouseUp:))] {
            let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                ty, at, NSEventModifierFlags::empty(), now, win.windowNumber(), None, 0, 1, if ty == NSEventType::LeftMouseUp { 0. } else { 1. });
            if let Some(e) = e { deliver(wv, send, &e); }
        }
        // WebKit sends mouse events to the page one by one; this fires after the last one is handled.
        let sel = Sel::register(c"_doAfterProcessingAllPendingMouseEvents:");
        if wv.class().responds_to(sel) {
            let done = RcBlock::new(move || { let _ = tx.send(()); });
            unsafe { let _: () = msg_send![wv, _doAfterProcessingAllPendingMouseEvents: &*done]; }
        } else { let _ = tx.send(()); }
    }).ok_or_else(|| "the click was not handled".to_string())
}

fn deliver(wv: &WKWebView, sel: Sel, e: &NSEvent) {
    unsafe { objc2::runtime::MessageReceiver::send_message::<_, ()>(wv, sel, (e,)) }
}

/// Presses keys: (characters, macOS key code). Returns once the page has seen their key-ups (or 400 ms, for
/// keys going into a frame).
pub fn keys(list: Vec<(String, u16)>) -> Result<(), String> {
    let n = list.len() as i64;
    let before = call("return window.__maevKeys || 0")?.as_i64().unwrap_or(0);
    on_main(move || {
        let t = web::driven();
        let wv = t.web();
        // Key commands (Enter submits a form) run only in the window's first responder. Taken only in the
        // agent's invisible window, never from you in Maev's window.
        let win = match wv.window() {
            Some(w) => { if !w.isKeyWindow() { w.makeFirstResponder(Some(wv)); } w.windowNumber() }
            None => 0,
        };
        let now = NSProcessInfo::processInfo().systemUptime();
        for (chars, code) in &list {
            let s = ns(chars);
            for (ty, send) in [(NSEventType::KeyDown, sel!(keyDown:)), (NSEventType::KeyUp, sel!(keyUp:))] {
                let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    ty, NSPoint::new(0., 0.), NSEventModifierFlags::empty(), now, win, None, &s, &s, false, *code);
                if let Some(e) = e { deliver(wv, send, &e); }
            }
        }
    });
    let until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < until {
        if call("return window.__maevKeys || 0")?.as_i64().unwrap_or(0) >= before + n { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Types text into the focused field in one go, as an input method would.
pub fn insert_text(text: &str) {
    let text = text.to_string();
    on_main(move || { let t = web::driven(); unsafe { let _: () = msg_send![t.web(), insertText: &*ns(&text)]; } });
}

/// The driven page as JPEG, at most `max_w` pixels wide. Taken by WebKit, also while the tab is out of sight.
// shortcut: NSImage → TIFF → JPEG costs a few ms per picture; go via CGImage if it ever matters.
pub fn jpeg(max_w: f64) -> Option<Vec<u8>> {
    ask(Duration::from_secs(5), move |tx| {
        let t = web::driven();
        let wv = t.web();
        // snapshotWidth is in points; the picture comes back at the screen's scale.
        let scale = wv.window().map_or(1., |w| w.backingScaleFactor());
        let w = wv.bounds().size.width.min(max_w / scale);
        let cfg = unsafe { WKSnapshotConfiguration::new(MainThreadMarker::new().unwrap()) };
        unsafe { cfg.setSnapshotWidth(Some(&NSNumber::new_f64(w))) };
        let done = RcBlock::new(move |img: *mut NSImage, _e: *mut NSError| {
            let jpeg = unsafe { img.as_ref() }.and_then(|img| {
                let rep = NSBitmapImageRep::imageRepWithData(&*img.TIFFRepresentation()?)?;
                let q = NSNumber::new_f64(0.7);
                let props = NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[&*q as &AnyObject]);
                unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &props) }.map(|d| d.to_vec())
            });
            let _ = tx.send(jpeg);
        });
        unsafe { wv.takeSnapshotWithConfiguration_completionHandler(Some(&cfg), &done) };
    }).flatten()
}
