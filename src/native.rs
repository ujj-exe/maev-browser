//! AppKit glue for the gpui window: glass, theme, placing web views, key routing.

use objc2::{ffi, msg_send, runtime::{AnyClass, AnyObject, Bool, Sel}, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};

/// The NSView gpui draws the window into.
pub fn content_view(window: &gpui_kit::Window) -> *mut std::ffi::c_void {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr(),
        _ => std::ptr::null_mut(),
    }
}

/// The red close button: put the window away with macOS's own close animation, keeping it (and its tabs) for the Dock.
static PUT_AWAY: std::sync::atomic::AtomicPtr<AnyObject> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
pub fn put_away(window: &gpui_kit::Window) {
    let v = content_view(window) as *mut AnyObject;
    if v.is_null() { return; }
    unsafe { let w: *mut AnyObject = msg_send![v, window]; PUT_AWAY.store(w, Ordering::Relaxed); let _: () = msg_send![w, orderOut: std::ptr::null_mut::<AnyObject>()]; }
}
/// A Dock click: bring the put-away window back.
pub fn bring_back() {
    let w = PUT_AWAY.swap(std::ptr::null_mut(), Ordering::Relaxed);
    if !w.is_null() { unsafe { let _: () = msg_send![w, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()]; } }
}

/// Apple's Liquid Glass (macOS 26 NSGlassEffectView) behind gpui, tinted a light blue-white.
/// Falls back to the classic blur view on older macOS. Inserted like gpui's own blur view.
/// Returns the window's corner radius, so inner corners can be drawn concentric with it.
pub fn install_glass(window: &gpui_kit::Window, dark: bool) -> f64 {
    let gpui_view = content_view(window) as *mut AnyObject;
    if gpui_view.is_null() { return 16.; }
    unsafe {
        let ns_window: *mut AnyObject = msg_send![gpui_view, window];
        let content: *mut AnyObject = msg_send![ns_window, contentView];
        let bounds: CGRect = msg_send![content, bounds];
        // shortcut: private NSWindow._cornerRadius (macOS draws it, no public getter); 16 if it ever goes away.
        let responds: Bool = msg_send![ns_window, respondsToSelector: sel!(_cornerRadius)];
        let radius = if responds.as_bool() {
            let r: f64 = msg_send![ns_window, _cornerRadius];
            if r > 0. { r } else { 16. }
        } else { 16. };
        let (cls, glass) = match AnyClass::get(c"NSGlassEffectView") {
            Some(c) => (c, true),
            None => (AnyClass::get(c"NSVisualEffectView").unwrap(), false),
        };
        let view: *mut AnyObject = msg_send![cls, alloc];
        let view: *mut AnyObject = msg_send![view, initWithFrame: bounds];
        let _: () = msg_send![view, setAutoresizingMask: 18u64]; // width + height sizable
        if glass {
            let _: () = msg_send![view, setCornerRadius: radius];
        } else {
            let _: () = msg_send![view, setMaterial: 12i64]; // underWindowBackground
            let _: () = msg_send![view, setBlendingMode: 0i64]; // behindWindow
        }
        let _: () = msg_send![content, addSubview: view, positioned: -1i64, relativeTo: std::ptr::null_mut::<AnyObject>()];
        GLASS.store(view as *mut _, Ordering::Relaxed);
        set_theme(window, dark);
        // Drag only from the title bar, not from any background (glass, sidebar, card).
        let _: () = msg_send![ns_window, setMovableByWindowBackground: Bool::NO];
        // A non-opaque NSView answers mouseDownCanMoveWindow = YES by default; gpui's view is non-opaque.
        let cls: *const AnyClass = msg_send![gpui_view, class];
        ffi::class_addMethod(cls as *mut _, sel!(mouseDownCanMoveWindow), std::mem::transmute(no as extern "C-unwind" fn(_, _) -> _), c"c@:".as_ptr());
        radius
    }
}

static GLASS: std::sync::atomic::AtomicPtr<std::ffi::c_void> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// Sizes the window's glass: the whole window, or just a band along the top (tabs on top, where the page
/// covers the rest). Less glass under changing content is less blur for the window server to redo.
pub fn set_glass_band(band: Option<f64>) {
    let glass = GLASS.load(Ordering::Relaxed) as *mut AnyObject;
    if glass.is_null() { return; }
    unsafe {
        let content: *mut AnyObject = msg_send![glass, superview];
        if content.is_null() { return; }
        let b: CGRect = msg_send![content, bounds];
        let flipped: Bool = msg_send![content, isFlipped];
        let (rect, mask) = match band {
            None => (b, 18u64), // width + height sizable
            Some(h) => {
                let y = if flipped.as_bool() { b.origin.y } else { b.origin.y + b.size.height - h };
                (CGRect { origin: CGPoint { x: b.origin.x, y }, size: CGSize { width: b.size.width, height: h } }, if flipped.as_bool() { 2 | 32 } else { 2 | 8 }) // width sizable, pinned to the top
            }
        };
        let now: CGRect = msg_send![glass, frame];
        if now == rect { return; }
        let _: () = msg_send![glass, setFrame: rect];
        let _: () = msg_send![glass, setAutoresizingMask: mask];
    }
}

/// Rounds the window's glass to `r` (0 in full screen, where the window is square).
pub fn set_glass_radius(r: f64) {
    let glass = GLASS.load(Ordering::Relaxed) as *mut AnyObject;
    if glass.is_null() { return; }
    unsafe {
        let responds: Bool = msg_send![glass, respondsToSelector: sel!(setCornerRadius:)];
        if responds.as_bool() { let _: () = msg_send![glass, setCornerRadius: r]; }
    }
}

/// Applies Maev's theme to AppKit: glass tint and the window appearance (traffic lights, scrollbars).
pub fn set_theme(window: &gpui_kit::Window, dark: bool) {
    let gpui_view = content_view(window) as *mut AnyObject;
    if gpui_view.is_null() { return; }
    unsafe {
        let ns_window: *mut AnyObject = msg_send![gpui_view, window];
        let glass = GLASS.load(Ordering::Relaxed) as *mut AnyObject;
        let responds: Bool = if glass.is_null() { Bool::NO } else { msg_send![glass, respondsToSelector: sel!(setTintColor:)] };
        if responds.as_bool() {
            let (c, a) = if dark { (0.11f64, 0.72f64) } else { (0.94f64, 0.75f64) };
            let tint: *mut AnyObject = msg_send![AnyClass::get(c"NSColor").unwrap(), colorWithSRGBRed: c, green: c, blue: c + 0.01, alpha: a];
            let _: () = msg_send![glass, setTintColor: tint];
        }
        let name = if dark { c"NSAppearanceNameDarkAqua" } else { c"NSAppearanceNameAqua" };
        let name: *mut AnyObject = msg_send![AnyClass::get(c"NSString").unwrap(), stringWithUTF8String: name.as_ptr()];
        let appearance: *mut AnyObject = msg_send![AnyClass::get(c"NSAppearance").unwrap(), appearanceNamed: name];
        let _: () = msg_send![ns_window, setAppearance: appearance];
        // Web pages follow NSApp's appearance: this drives prefers-color-scheme.
        let app: *mut AnyObject = msg_send![AnyClass::get(c"NSApplication").unwrap(), sharedApplication];
        let _: () = msg_send![app, setAppearance: appearance];
    }
}

/// Places a web view in the content view. `y` is from the top; AppKit's origin is bottom-left.
/// `all`: round all four corners (a split-view page) instead of just the bottom two.
pub fn set_frame(view: *mut std::ffi::c_void, parent_h: f64, x: f64, y: f64, w: f64, h: f64, radius: f64, all: bool) {
    if view.is_null() { return; }
    let view = view as *mut AnyObject;
    unsafe {
        let superview: *mut AnyObject = msg_send![view, superview];
        if superview.is_null() { return; }
        // A video in fullscreen: WebKit has moved the page into its own screen-sized window. Sizing it back
        // to the card left the video window-sized in a corner of a black screen.
        let fs: Bool = msg_send![view, respondsToSelector: sel!(fullscreenState)];
        if fs.as_bool() && { let s: isize = msg_send![view, fullscreenState]; s != 0 } { return; }
        let flipped: Bool = msg_send![superview, isFlipped];
        let oy = if flipped.as_bool() { y } else { parent_h - y - h };
        let rect = CGRect { origin: CGPoint { x, y: oy }, size: CGSize { width: w, height: h } };
        // Called on every redraw: touch AppKit only when something changed, so the page's layers stay still.
        let now: CGRect = msg_send![view, frame];
        let layer: *mut AnyObject = msg_send![view, layer];
        let r_now: f64 = if layer.is_null() { -1. } else { msg_send![layer, cornerRadius] };
        if now == rect && r_now == radius { return; }
        let _: () = msg_send![view, setFrame: rect];
        // Round the page's bottom corners to sit inside the bevelled card.
        let _: () = msg_send![view, setWantsLayer: Bool::YES];
        let layer: *mut AnyObject = msg_send![view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: radius];
            // MinY corners (1|2) are the bottom unless the layer itself is drawn flipped (y down), then MaxY (4|8).
            // The page view's own layer decides, not its superview's.
            let down: Bool = msg_send![layer, contentsAreFlipped];
            let bottom: u64 = if all { 1 | 2 | 4 | 8 } else if down.as_bool() { 4 | 8 } else { 1 | 2 };
            let _: () = msg_send![layer, setMaskedCorners: bottom];
            // Clipping a page's layers costs an extra GPU pass on every scroll frame: only when there's a corner to round.
            let _: () = msg_send![layer, setMasksToBounds: Bool::new(radius > 0.)];
        }
    }
}

/// Shows or hides a native view (the web page while the start page is up).
pub fn set_hidden(view: *mut std::ffi::c_void, hidden: bool) {
    if view.is_null() { return; }
    let view = view as *mut AnyObject;
    unsafe {
        let _: () = msg_send![view, setHidden: Bool::new(hidden)];
        if !hidden { return; }
        // A hidden web view can stay first responder and swallow keys; give them back to gpui's view.
        let window: *mut AnyObject = msg_send![view, window];
        let parent: *mut AnyObject = msg_send![view, superview];
        if window.is_null() || parent.is_null() { return; }
        let current: *mut AnyObject = msg_send![window, firstResponder];
        if current.is_null() || current == parent { return; }
        let is_view: Bool = msg_send![current, respondsToSelector: sel!(isDescendantOf:)];
        let inside: Bool = if is_view.as_bool() { msg_send![current, isDescendantOf: view] } else { Bool::NO };
        if inside.as_bool() { let _: Bool = msg_send![window, makeFirstResponder: parent]; }
    }
}

/// Routes keyboard input to `view` (gpui's content view, or a web view).
/// Whether gpui's view has the keyboard (not a page).
pub fn gpui_has_keys(window: &gpui_kit::Window) -> bool {
    let v = content_view(window) as *mut AnyObject;
    if v.is_null() { return false; }
    unsafe { let w: *mut AnyObject = msg_send![v, window]; !w.is_null() && { let r: *mut AnyObject = msg_send![w, firstResponder]; r == v } }
}

pub fn take_keys(view: *mut std::ffi::c_void) {
    if view.is_null() { return; }
    let view = view as *mut AnyObject;
    unsafe {
        let window: *mut AnyObject = msg_send![view, window];
        if window.is_null() { return; }
        let current: *mut AnyObject = msg_send![window, firstResponder];
        if current != view { let _: Bool = msg_send![window, makeFirstResponder: view]; }
    }
}

extern "C-unwind" fn no(_: *mut AnyObject, _: Sel) -> Bool { Bool::NO }

/// A web page coming into view: fades in from a soft blur (Core Animation, on the web view's layer).
pub fn reveal(view: *mut std::ffi::c_void, secs: f64) {
    if view.is_null() { return; }
    let view = view as *mut AnyObject;
    let (Some(ns), Some(num), Some(anim), Some(filter), Some(timing)) = (AnyClass::get(c"NSString"), AnyClass::get(c"NSNumber"),
        AnyClass::get(c"CABasicAnimation"), AnyClass::get(c"CIFilter"), AnyClass::get(c"CAMediaTimingFunction")) else { return };
    unsafe {
        let s = |t: &std::ffi::CStr| -> *mut AnyObject { msg_send![ns, stringWithUTF8String: t.as_ptr()] };
        let n = |v: f64| -> *mut AnyObject { msg_send![num, numberWithDouble: v] };
        let _: () = msg_send![view, setWantsLayer: Bool::YES];
        let _: () = msg_send![view, setLayerUsesCoreImageFilters: Bool::YES];
        let layer: *mut AnyObject = msg_send![view, layer];
        if layer.is_null() { return; }
        let curve: *mut AnyObject = msg_send![timing, functionWithName: s(c"easeOut")];
        let play = |path: &std::ffi::CStr, from: f64| {
            let a: *mut AnyObject = msg_send![anim, animationWithKeyPath: s(path)];
            let _: () = msg_send![a, setFromValue: n(from)];
            let _: () = msg_send![a, setDuration: secs];
            let _: () = msg_send![a, setTimingFunction: curve];
            let _: () = msg_send![layer, addAnimation: a, forKey: s(path)];
        };
        let blur: *mut AnyObject = msg_send![filter, filterWithName: s(c"CIGaussianBlur")];
        if !blur.is_null() {
            let _: () = msg_send![blur, setName: s(c"blur")];
            let _: () = msg_send![blur, setValue: n(0.), forKey: s(c"inputRadius")];
            let arr: *mut AnyObject = msg_send![AnyClass::get(c"NSArray").unwrap(), arrayWithObject: blur];
            let _: () = msg_send![layer, setFilters: arr];
            play(c"filters.blur.inputRadius", 14.);
        }
        play(c"opacity", 0.);
    }
}

/// Calls `fire` (main thread) when ⌃⌥ is pressed and released with no other key, anywhere in the app: web pages,
/// Maev's own UI, the prompt bar. One AppKit monitor sees every window, whoever has the keyboard.
pub fn watch_chord(fire: fn()) {
    static ARMED: AtomicBool = AtomicBool::new(false);
    const KEY_DOWN: usize = 10;
    const CTRL: usize = 1 << 18;
    const OPT: usize = 1 << 19;
    const MODS: usize = (1 << 17) | CTRL | OPT | (1 << 20); // shift, control, option, command
    let handler = block2::RcBlock::new(move |ev: *mut AnyObject| -> *mut AnyObject {
        if ev.is_null() { return ev; }
        let ty: usize = unsafe { msg_send![ev, type] };
        if ty == KEY_DOWN { ARMED.store(false, Ordering::Relaxed); return ev; }
        let flags: usize = unsafe { msg_send![ev, modifierFlags] };
        match flags & MODS {
            f if f == CTRL | OPT => ARMED.store(true, Ordering::Relaxed),
            0 => if ARMED.swap(false, Ordering::Relaxed) { fire() },
            f if f & !(CTRL | OPT) != 0 => ARMED.store(false, Ordering::Relaxed),
            _ => {} // one of the two released first: still armed until both are up
        }
        ev
    });
    // NSEventMaskFlagsChanged (1 << 12) | NSEventMaskKeyDown (1 << 10). The monitor lives as long as the app.
    let _: *mut AnyObject = unsafe { msg_send![AnyClass::get(c"NSEvent").unwrap(), addLocalMonitorForEventsMatchingMask: (1usize << 12) | (1 << 10), handler: &*handler] };
    std::mem::forget(handler);
}

fn ns_window(view: *mut std::ffi::c_void) -> *mut AnyObject {
    if view.is_null() { return std::ptr::null_mut(); }
    unsafe { msg_send![view as *mut AnyObject, window] }
}

/// The prompt bar's window: no AppKit shadow (the bar draws its own, so the see-through margin stays invisible).
pub fn plain_panel(view: *mut std::ffi::c_void) {
    let w = ns_window(view);
    if !w.is_null() { unsafe { let _: () = msg_send![w, setHasShadow: Bool::NO]; } }
}

/// Resizes a window to `h` points tall, its bottom edge staying put (it grows upward).
pub fn fit_height(view: *mut std::ffi::c_void, h: f64) {
    let w = ns_window(view);
    if w.is_null() { return; }
    // Kept alive until the resize runs, even if the bar closes first.
    struct Win(objc2::rc::Retained<AnyObject>);
    unsafe impl Send for Win {}
    let Some(w) = (unsafe { objc2::rc::Retained::retain(w) }).map(Win) else { return };
    // On the next turn of the main queue, never inside gpui's drawing: gpui drops a resize notice that arrives
    // while it draws, then keeps drawing at the old height (the answer cut off, or a sliver of an old card left).
    dispatch2::DispatchQueue::main().exec_async(move || unsafe {
        let win = w; // the whole Win (Send), not just its field
        let w = &*win.0;
        let f: CGRect = msg_send![w, frame];
        if (f.size.height - h).abs() < 0.5 { return; }
        let r = CGRect { origin: f.origin, size: CGSize { width: f.size.width, height: h } };
        // No forced redraw: gpui draws the new size itself (forcing it every frame of a glide is what lagged).
        let _: () = msg_send![w, setFrame: r, display: Bool::NO];
    });
}

/// Makes `child`'s window ride along with `parent`'s (moves with it, stays just above it, no lag).
pub fn attach(child: *mut std::ffi::c_void, parent: *mut std::ffi::c_void) {
    let (c, p) = (ns_window(child), ns_window(parent));
    if c.is_null() || p.is_null() { return; }
    unsafe { let _: () = msg_send![p, addChildWindow: c, ordered: 1isize]; } // NSWindowAbove
}


/// Maev as the Mac's default web browser (http and https links from other apps open here).
/// macOS says memory is tight (pressure level warn or critical), as Activity Monitor's yellow/red graph.
pub fn memory_pressure() -> bool {
    unsafe extern "C" { fn sysctlbyname(name: *const std::ffi::c_char, old: *mut std::ffi::c_void, len: *mut usize, new: *const std::ffi::c_void, newlen: usize) -> i32; }
    let (mut level, mut len) = (0i32, std::mem::size_of::<i32>());
    let ok = unsafe { sysctlbyname(c"kern.memorystatus_vm_pressure_level".as_ptr(), (&raw mut level).cast(), &mut len, std::ptr::null(), 0) } == 0;
    ok && level >= 2
}

/// Open at login: a LaunchAgent that opens this app bundle when you log in. Not SMAppService, which wants a signed app.
pub mod login_item {
    fn plist() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/LaunchAgents/app.maev.browser.login.plist")
    }
    /// Rewritten each launch, so it follows the app if it moves. Skipped outside an .app (cargo run).
    pub fn set(on: bool) {
        if !on { let _ = std::fs::remove_file(plist()); return; }
        let Some(app) = std::env::current_exe().ok().and_then(|e| e.ancestors().nth(3).map(|p| p.to_path_buf())).filter(|p| p.extension().is_some_and(|x| x == "app")) else { return };
        let esc = app.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>app.maev.browser.login</string>
<key>ProgramArguments</key><array><string>/usr/bin/open</string><string>{esc}</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#);
        if let Some(d) = plist().parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(plist(), xml);
    }
}

pub mod default_browser {
    use std::ffi::{c_char, c_void, CString};
    type Str = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const ID: &str = "app.maev.browser"; // bundle identifier, see src/bin/bundle.rs
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, enc: u32) -> Str;
        fn CFStringGetCString(s: Str, buf: *mut c_char, len: isize, enc: u32) -> bool;
        fn CFRelease(p: *const c_void);
    }
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSSetDefaultHandlerForURLScheme(scheme: Str, bundle: Str) -> i32;
        fn LSCopyDefaultHandlerForURLScheme(scheme: Str) -> Str;
    }
    fn cf(s: &str) -> Str { let c = CString::new(s).unwrap(); unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) } }

    pub fn is_default() -> bool {
        unsafe {
            let s = cf("https");
            let h = LSCopyDefaultHandlerForURLScheme(s);
            CFRelease(s);
            if h.is_null() { return false; }
            let mut buf = [0 as c_char; 256];
            let ok = CFStringGetCString(h, buf.as_mut_ptr(), 256, UTF8);
            CFRelease(h);
            ok && std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().eq_ignore_ascii_case(ID)
        }
    }

    /// macOS asks the user to confirm the change.
    pub fn make_default() {
        unsafe {
            let id = cf(ID);
            for scheme in ["http", "https"] { let s = cf(scheme); LSSetDefaultHandlerForURLScheme(s, id); CFRelease(s); }
            CFRelease(id);
        }
    }
}

/// A Liquid Glass pane behind gpui in a small window (the ⌃⌥ bar's cards), hidden until placed.
/// 0 before macOS 26, where there's no NSGlassEffectView: the caller draws solid cards instead.
pub fn glass_pane(view: *mut std::ffi::c_void, radius: f64, dark: bool) -> usize {
    let view = view as *mut AnyObject;
    let Some(cls) = AnyClass::get(c"NSGlassEffectView") else { return 0 };
    if view.is_null() { return 0; }
    unsafe {
        let pane: *mut AnyObject = msg_send![cls, alloc];
        let pane: *mut AnyObject = msg_send![pane, initWithFrame: CGRect::default()];
        let _: () = msg_send![pane, setCornerRadius: radius];
        // Tinted like the main window's glass, a little denser: text over a busy page must stay readable.
        let (c, a) = if dark { (0.11f64, 0.82f64) } else { (0.96f64, 0.82f64) };
        let tint: *mut AnyObject = msg_send![AnyClass::get(c"NSColor").unwrap(), colorWithSRGBRed: c, green: c, blue: c + 0.01, alpha: a];
        let _: () = msg_send![pane, setTintColor: tint];
        let _: () = msg_send![pane, setHidden: Bool::YES];
        // Behind gpui, in the window's content view, the way install_glass does it.
        let w: *mut AnyObject = msg_send![view, window];
        let content: *mut AnyObject = msg_send![w, contentView];
        let _: () = msg_send![content, addSubview: pane, positioned: -1i64, relativeTo: std::ptr::null_mut::<AnyObject>()];
        pane as usize
    }
}

/// Puts a glass pane at a rect in gpui's top-left coordinates, with an opacity (0 hides it).
pub fn place_pane(pane: usize, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
    let pane = pane as *mut AnyObject;
    if pane.is_null() { return; }
    unsafe {
        let parent: *mut AnyObject = msg_send![pane, superview];
        if parent.is_null() { return; }
        let b: CGRect = msg_send![parent, bounds];
        let flipped: Bool = msg_send![parent, isFlipped];
        let y = if flipped.as_bool() { y as f64 } else { b.size.height - (y + h) as f64 };
        let r = CGRect { origin: CGPoint { x: x as f64, y }, size: CGSize { width: w as f64, height: h as f64 } };
        // Only what changed: touching a glass view makes the window server redraw its glass.
        let now: CGRect = msg_send![pane, frame];
        if now != r { let _: () = msg_send![pane, setFrame: r]; }
        let a: f64 = msg_send![pane, alphaValue];
        if (a - alpha as f64).abs() > 0.001 { let _: () = msg_send![pane, setAlphaValue: alpha as f64]; }
        let hide = alpha <= 0. || w <= 0.;
        let hidden: Bool = msg_send![pane, isHidden];
        if hidden.as_bool() != hide { let _: () = msg_send![pane, setHidden: Bool::new(hide)]; }
    }
}

/// Fades a whole window: everything in it (text, shadows, glass) together.
pub fn set_alpha(view: *mut std::ffi::c_void, a: f32) {
    let w = ns_window(view);
    if w.is_null() { return; }
    unsafe {
        let now: f64 = msg_send![w, alphaValue];
        if (now - a as f64).abs() > 0.001 { let _: () = msg_send![w, setAlphaValue: a as f64]; }
    }
}


// ---------- context menu ----------

thread_local! { static PICKED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) }; }

objc2::define_class!(
    #[unsafe(super(objc2_foundation::NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "MaevMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(pick:))]
        fn pick(&self, item: *mut AnyObject) {
            let tag: isize = unsafe { msg_send![item, tag] };
            PICKED.set(Some(tag as usize));
        }
    }
);

/// A native menu at (x, y), top-left points in `view`, drawn above the pages. Blocks until it closes;
/// returns the chosen item's index. Call it outside gpui's event handling (it runs its own event loop).
pub fn popup_menu(view: *mut std::ffi::c_void, items: &[&str], x: f64, y: f64) -> Option<usize> {
    let mtm = objc2::MainThreadMarker::new()?;
    if view.is_null() { return None; }
    let view = view as *mut AnyObject;
    let target: objc2::rc::Retained<MenuTarget> = unsafe { msg_send![<MenuTarget as objc2::MainThreadOnly>::alloc(mtm), init] };
    PICKED.set(None);
    unsafe {
        let menu: *mut AnyObject = msg_send![AnyClass::get(c"NSMenu")?, new];
        let none = objc2_foundation::NSString::from_str("");
        for (i, t) in items.iter().enumerate() {
            let title = objc2_foundation::NSString::from_str(t);
            let item: *mut AnyObject = msg_send![menu, addItemWithTitle: &*title, action: sel!(pick:), keyEquivalent: &*none];
            let _: () = msg_send![item, setTag: i as isize];
            let _: () = msg_send![item, setTarget: &*target];
        }
        let flipped: Bool = msg_send![view, isFlipped];
        let b: CGRect = msg_send![view, bounds];
        let at = CGPoint { x, y: if flipped.as_bool() { y } else { b.size.height - y } };
        let _: Bool = msg_send![menu, popUpMenuPositioningItem: std::ptr::null_mut::<AnyObject>(), atLocation: at, inView: view];
        let _: () = msg_send![menu, release];
    }
    PICKED.take()
}
