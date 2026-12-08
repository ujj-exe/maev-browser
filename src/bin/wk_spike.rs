//! Spike: can a hidden WKWebView be driven fast? Trusted input, JS in its own world, snapshots, no throttling.
//! cargo run --bin wk_spike -- <visible|alpha0|offscreen|out> [url]   (SPIKE_OUT=dir for snapshots)
use block2::RcBlock;
use objc2::{MainThreadMarker, msg_send, runtime::AnyObject};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_web_kit::*;
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};

const W: f64 = 1440.;
const H: f64 = 900.;
const HTML: &str = r#"<form onsubmit="log.push('submit'); return false"><input id=i style="margin:40px"></form><button id=b>go</button>
<script>
window.log = []; window.secret = 'page'; window.ticks = 0; window.raf = 0;
b.addEventListener('click', e => log.push('click:' + e.isTrusted));
i.addEventListener('keydown', e => log.push('key:' + e.key + ':' + e.isTrusted));
i.addEventListener('keypress', e => log.push('press:' + e.key));
setInterval(() => ticks++, 10);
(function f() { raf++; requestAnimationFrame(f) })();
</script>"#;

fn pump(secs: f64, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        if done() { return true; }
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    }
    done()
}

/// Runs `code` (an async function body) in `world`, returns its JSON-stringified result.
fn js(wv: &WKWebView, world: &WKContentWorld, code: &str) -> String {
    let out: Rc<RefCell<Option<String>>> = Default::default();
    let o = out.clone();
    let done = RcBlock::new(move |res: *mut AnyObject, err: *mut NSError| {
        *o.borrow_mut() = Some(if !err.is_null() { format!("ERR {}", unsafe { &*err }.localizedDescription()) }
            else if res.is_null() { "null".into() } else { unsafe { &*(res as *const NSString) }.to_string() });
    });
    let code = NSString::from_str(&format!("return JSON.stringify(await (async () => {{ {code} }})())"));
    unsafe { wv.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(&code, None, None, world, Some(&done)) };
    pump(5., || out.borrow().is_some());
    out.borrow_mut().take().unwrap_or_else(|| "TIMEOUT".into())
}

fn nums(s: &str) -> Vec<f64> { s.trim_matches(['[', ']']).split(',').filter_map(|n| n.trim().parse().ok()).collect() }

/// Page coords (top-left origin) → a trusted click through the window, as if from the trackpad.
fn click(win: &NSWindow, x: f64, y: f64) {
    for t in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            t, NSPoint::new(x, H - y), NSEventModifierFlags::empty(), 0., win.windowNumber(), None, 0, 1, 1.).unwrap();
        send(win, &e);
    }
}

/// `DIRECT=1` hands events to the web view itself instead of routing them through the window.
fn send(win: &NSWindow, e: &NSEvent) {
    if !on("DIRECT") { return win.sendEvent(e); }
    let v = win.contentView().unwrap();
    unsafe { match e.r#type() {
        NSEventType::LeftMouseDown => v.mouseDown(e), NSEventType::LeftMouseUp => v.mouseUp(e),
        NSEventType::KeyDown => v.keyDown(e), _ => v.keyUp(e),
    } }
}

fn key(win: &NSWindow, ch: &str, code: u16) {
    let s = NSString::from_str(ch);
    for t in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            t, NSPoint::new(0., 0.), NSEventModifierFlags::empty(), 0., win.windowNumber(), None, &s, &s, false, code).unwrap();
        send(win, &e);
    }
}

/// Private WebKit switch, if this macOS has it. `SPI=1` turns these on.
fn spi(obj: &AnyObject, sel: &str, v: bool) -> bool {
    let sel = objc2::runtime::Sel::register(&std::ffi::CString::new(sel).unwrap());
    if !obj.class().responds_to(sel) { return false; }
    unsafe { objc2::runtime::MessageReceiver::send_message::<_, ()>(obj, sel, (objc2::runtime::Bool::new(v),)) };
    true
}

fn on(k: &str) -> bool { std::env::var(k).is_ok_and(|v| v == "1") }

fn wait_load(wv: &WKWebView) -> Duration {
    let t = Instant::now();
    pump(1., || unsafe { wv.isLoading() });
    pump(30., || unsafe { !wv.isLoading() });
    t.elapsed()
}

fn snapshot(wv: &WKWebView, name: &str) {
    let out: Rc<RefCell<Option<String>>> = Default::default();
    let o = out.clone();
    let path = std::path::Path::new(&std::env::var("SPIKE_OUT").unwrap_or("/tmp".into())).join(format!("{name}.tiff"));
    let p = path.clone();
    let t = Instant::now();
    let done = RcBlock::new(move |img: *mut NSImage, err: *mut NSError| {
        *o.borrow_mut() = Some(if img.is_null() { format!("ERR {:?}", (!err.is_null()).then(|| unsafe { &*err }.localizedDescription())) } else {
            let img = unsafe { &*img };
            if let Some(d) = img.TIFFRepresentation() { let _ = std::fs::write(&p, d.to_vec()); }
            format!("{:?}", img.size())
        });
    });
    unsafe { wv.takeSnapshotWithConfiguration_completionHandler(None, &done) };
    pump(10., || out.borrow().is_some());
    println!("snapshot {name}: {} in {:?} -> {}", out.borrow().clone().unwrap_or("TIMEOUT".into()), t.elapsed(), path.display());
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or("out".into());
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    unsafe { app.finishLaunching() };

    let frame = NSRect::new(NSPoint::new(100., 100.), NSSize::new(W, H));
    let win = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(mtm.alloc(), frame, NSWindowStyleMask::Titled, NSBackingStoreType::Buffered, false) };
    unsafe { win.setReleasedWhenClosed(false) };
    let cfg = unsafe { WKWebViewConfiguration::new(mtm) };
    if on("SPI") {
        let prefs = unsafe { cfg.preferences() };
        println!("spi prefs: timers {} suppression {}", spi(&prefs, "_setHiddenPageDOMTimerThrottlingEnabled:", false),
            spi(&prefs, "_setPageVisibilityBasedProcessSuppressionEnabled:", false));
    }
    let wv = unsafe { WKWebView::initWithFrame_configuration(mtm.alloc(), NSRect::new(NSPoint::new(0., 0.), NSSize::new(W, H)), &cfg) };
    win.setContentView(Some(&wv));
    match mode.as_str() {
        "visible" => win.orderFrontRegardless(),
        "alpha0" => { win.setAlphaValue(0.); win.orderFrontRegardless() }
        "offscreen" => { win.orderFrontRegardless(); win.setFrameOrigin(NSPoint::new(-20000., -20000.)) }
        _ => {}
    }
    if on("SPI") { println!("spi occlusion detection off: {}", spi(&wv, "_setWindowOcclusionDetectionEnabled:", false)); }
    if on("ACTIVATE") { app.activate(); }
    win.makeKeyWindow();
    win.makeFirstResponder(Some(&wv));
    let page = unsafe { WKContentWorld::pageWorld(mtm) };
    let maev = unsafe { WKContentWorld::worldWithName(&NSString::from_str("maev"), mtm) };

    unsafe { wv.loadHTMLString_baseURL(&NSString::from_str(HTML), None) };
    println!("mode {mode}: load {:?}, frame {:?}, key {}, occlusion {:?}", wait_load(&wv), win.frame(), win.isKeyWindow(), win.occlusionState());

    let t = Instant::now();
    for _ in 0..50 { js(&wv, &maev, "return 1"); }
    println!("page: visibility {}, focus {}", js(&wv, &page, "return document.visibilityState"), js(&wv, &page, "return document.hasFocus()"));
    println!("js round trip: {:?} avg", t.elapsed() / 50);

    js(&wv, &maev, "window.__maev = 1");
    println!("isolation: maev sees page secret = {}, page sees __maev = {}",
        js(&wv, &maev, "return typeof window.secret"), js(&wv, &page, "return typeof window.__maev"));

    let a = nums(&js(&wv, &page, "return [ticks, raf]"));
    pump(3., || false);
    let b = nums(&js(&wv, &page, "return [ticks, raf]"));
    println!("timers/s {:.0} (unthrottled ~100), rAF/s {:.0} (unthrottled ~60)", (b[0] - a[0]) / 3., (b[1] - a[1]) / 3.);

    let r = |id: &str| nums(&js(&wv, &maev, &format!("const r = document.getElementById('{id}').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]")));
    let bb = r("b");
    click(&win, bb[0], bb[1]);
    let ii = r("i");
    if on("JSFOCUS") { js(&wv, &maev, "document.getElementById('i').focus(); document.getElementById('i').select()"); } else { click(&win, ii[0], ii[1]); }
    key(&win, "h", 4);
    key(&win, "i", 34);
    if on("FR") { win.makeFirstResponder(Some(&wv)); }
    key(&win, "\r", 36);
    let _: () = unsafe { msg_send![&*wv, insertText: &*NSString::from_str(" there")] };
    pump(0.3, || false);
    println!("input: log = {}, value = {}", js(&wv, &page, "return log"), js(&wv, &page, "return i.value"));
    snapshot(&wv, &format!("spike-{mode}-test"));

    if let Some(url) = std::env::args().nth(2) {
        unsafe { wv.loadRequest(&NSURLRequest::requestWithURL(&NSURL::URLWithString(&NSString::from_str(&url)).unwrap())) };
        println!("{url}: load {:?}, title {}", wait_load(&wv), js(&wv, &maev, "return document.title"));
        snapshot(&wv, &format!("spike-{mode}-site"));
    }
}
