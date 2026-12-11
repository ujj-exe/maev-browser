//! Pages are system WebKit views (WKWebView) placed in gpui's window: native scrolling, IME, VoiceOver,
//! a light, shared engine. The agent's own tab lives in an invisible window while you're not looking at it,
//! with WebKit's throttling switched off, so it runs at full speed in the background.
//! Everything here runs on the main thread.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::{ClassType, MainThreadMarker, Message, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_web_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// Maev's own script world: page scripts can't see or change anything in it, and only it can message Maev.
pub const WORLD: &str = "maev";

/// Reader mode's page script: score each block by the paragraph text inside it, keep the best one, drop the rest.
const READER_JS: &str = r#"(() => {
  if (document.documentElement.dataset.maevReader) return location.reload();
  const score = new Map(), add = (e, n) => e && score.set(e, (score.get(e) || 0) + n);
  for (const p of document.querySelectorAll('p, pre')) {
    const n = p.textContent.trim().length; if (n < 60) continue;
    add(p.parentElement, n); add(p.parentElement && p.parentElement.parentElement, n / 2);
  }
  let best = null, top = 0; for (const [e, n] of score) if (n > top) { best = e; top = n; }
  if (!best || top < 500) return alert('There is no article on this page to read.');
  const body = best.cloneNode(true);
  body.querySelectorAll('script,style,noscript,iframe,form,button,input,nav,aside,footer,header,svg,[aria-hidden=true],[hidden]').forEach(e => e.remove());
  body.querySelectorAll('*').forEach(e => { for (const a of [...e.attributes]) if (!['href', 'src', 'srcset', 'alt'].includes(a.name)) e.removeAttribute(a.name); });
  const h1 = document.querySelector('h1'), title = (h1 && h1.textContent.trim()) || document.title;
  const css = `:root{color-scheme:light dark}body{margin:0;background:#fbfbf8;color:#1d1d1f}
    article{max-width:680px;margin:0 auto;padding:56px 24px 96px;font:20px/1.65 ui-serif,Georgia,serif}
    h1{font:700 36px/1.2 -apple-system,system-ui,sans-serif;margin:0 0 8px}.src{font:14px -apple-system,system-ui,sans-serif;opacity:.6;margin-bottom:40px}
    h2,h3{font-family:-apple-system,system-ui,sans-serif;line-height:1.3}a{color:#0a66d8}img,video{max-width:100%;height:auto;border-radius:8px}
    pre{overflow:auto;font-size:15px;background:#0000000d;padding:12px;border-radius:8px}blockquote{margin-left:0;padding-left:20px;border-left:3px solid #8884}
    @media (prefers-color-scheme:dark){body{background:#1c1c1e;color:#e8e8ea}a{color:#5aa6ff}pre{background:#ffffff12}}`;
  document.documentElement.innerHTML = '<head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><style></style><title></title></head><body><article><h1></h1><div class="src"></div></article></body>';
  document.querySelector('style').textContent = css;
  document.title = title; document.querySelector('h1').textContent = title;
  document.querySelector('.src').textContent = location.hostname.replace(/^www\./, '');
  if (body.querySelector('h1')) body.querySelector('h1').remove();
  document.querySelector('article').append(...body.childNodes);
  document.documentElement.dataset.maevReader = '1'; scrollTo(0, 0);
})()"#;

/// Agent tab size while you're not looking at it.
const AGENT_W: f64 = 1440.;
const AGENT_H: f64 = 900.;

/// Maev's scrollbar instead of macOS's: a thin gray pill shown while the element scrolls, gone 1 s after.
const SCROLLBAR_JS: &str = "const s = document.createElement('style');
s.textContent = '::-webkit-scrollbar{width:10px;height:10px;background:transparent}::-webkit-scrollbar-corner{background:transparent}::-webkit-scrollbar-thumb{border-radius:5px;border:3px solid transparent;background:transparent padding-box}.maev-scrolling::-webkit-scrollbar-thumb,::-webkit-scrollbar-thumb:active{background-color:rgba(128,128,128,.6)}';
document.documentElement.append(s);
const t = new Map();
addEventListener('scroll', e => {
  const el = e.target === document ? document.documentElement : e.target;
  if (!(el instanceof Element)) return;
  el.classList.add('maev-scrolling');
  clearTimeout(t.get(el));
  t.set(el, setTimeout(() => { el.classList.remove('maev-scrolling'); t.delete(el); }, 1000));
}, { capture: true, passive: true });";

/// Reports media start/stop and typing into the page (both keep a tab awake), and counts key-ups (so the agent knows its keys landed).
/// Runs in the page's own world, before its scripts, so sites see no WebAuthn support.
// Not on Google's sign-in: its "Verify it's you" step hangs when passkeys are missing or fail.
const NO_PASSKEYS_JS: &str = "if (location.hostname !== 'accounts.google.com') { delete window.PublicKeyCredential; if (navigator.credentials) { navigator.credentials.create = navigator.credentials.get = () => Promise.reject(new DOMException('Passkeys are not available', 'NotAllowedError')); } }";
const WATCH_JS: &str = "window.__maevKeys = 0; addEventListener('keyup', () => window.__maevKeys++, true);
const m = window.webkit.messageHandlers.maev, r = () => m.postMessage('a' + ([...document.querySelectorAll('video,audio')].some(v => !v.paused && !v.muted) ? 1 : 0));
for (const e of ['play', 'pause', 'ended', 'volumechange']) document.addEventListener(e, r, true);
m.postMessage('a0');
if (window === top) m.postMessage('e0');
addEventListener('input', e => { if (e.isTrusted) m.postMessage('e1'); }, { capture: true, once: true });
addEventListener('mousedown', () => m.postMessage('f'), true);
// Dragging a file over a page that takes it (it cancels dragover, like a Twitter DM): a soft blur and a label, so you see where it goes.
// pointer-events: none, so the drop still lands on the site's own drop zone. Hides 150 ms after the last dragover.
{ let host, hide;
  const show = on => { if (!host) { host = document.createElement('div'); const r = host.attachShadow({ mode: 'closed' });
      r.innerHTML = '<style>:host{all:initial;position:fixed;inset:0;z-index:2147483647;pointer-events:none;opacity:0;transition:opacity .12s ease}div{position:absolute;inset:8px;border:2px solid rgba(10,132,255,.9);border-radius:14px;background:rgba(10,132,255,.08);backdrop-filter:blur(3px);-webkit-backdrop-filter:blur(3px);display:flex;align-items:center;justify-content:center}span{font:600 15px -apple-system,system-ui,sans-serif;color:#fff;background:rgba(10,132,255,.95);padding:10px 18px;border-radius:999px;box-shadow:0 6px 24px rgba(0,0,0,.25)}</style><div><span>Drop to add</span></div>';
      document.documentElement.append(host); }
    host.style.opacity = on ? '1' : '0'; };
  addEventListener('dragover', e => { if (!e.dataTransfer || ![...e.dataTransfer.types].includes('Files')) return;
    show(e.defaultPrevented); clearTimeout(hide); hide = setTimeout(() => show(false), 150); });
  addEventListener('drop', () => { clearTimeout(hide); show(false); });
}
// Typing in a field: Maev plays its key sound (Space bigger).
// The real target: inside a shadow root (X's composer) e.target is only the host element.
addEventListener('keydown', e => { const t = e.composedPath()[0] || e.target; if (!e.isTrusted || e.metaKey || e.ctrlKey || !t || !(t.isContentEditable || /^(INPUT|TEXTAREA)$/.test(t.tagName))) return;
  if (e.key === ' ') m.postMessage('k '); else if (e.key.length === 1 || e.key === 'Backspace' || e.key === 'Enter') m.postMessage('kx'); }, true);
if (window === top) {
  let had = null;
  const check = () => { const on = [...document.querySelectorAll('input[type=password]')].some(e => e.offsetParent && !e.disabled); if (on !== had) { had = on; m.postMessage('l' + (on ? 1 : 0)); } };
  // Only added nodes, not style/class changes: grids like Pinterest change those every scroll frame, and recording them made scrolling lag.
  // A sign-in box revealed by a click (style/class) is caught by the check after the click or focus.
  const soon = () => { clearTimeout(check.t); check.t = setTimeout(check, 400); };
  new MutationObserver(soon).observe(document, { childList: true, subtree: true });
  addEventListener('click', soon, true); addEventListener('focusin', soon, true);
  check();
  // Sign-in submitted: the username and password, so Maev can offer to save them to the vault.
  const grab = () => { const p = [...document.querySelectorAll('input[type=password]')].find(e => e.value && e.offsetParent); if (!p) return;
    const u = [...(p.form || document).querySelectorAll('input')].filter(e => e !== p && e.value && !/hidden|password|checkbox|radio|submit|button/.test(e.type) && (e.compareDocumentPosition(p) & 4)).pop();
    m.postMessage('s' + JSON.stringify([u ? u.value : '', p.value])); };
  addEventListener('submit', grab, true);
  addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.type === 'password') grab(); }, true);
  addEventListener('click', e => { if (e.target.closest && e.target.closest('button,[type=submit],[role=button]')) grab(); }, true);
}";
/// Reports the page's favicon, preferring PNG/SVG over .ico (gpui can't decode most .ico files).
const ICON_JS: &str = "const l = [...document.querySelectorAll('link[rel~=icon]')].map(l => l.href);
window.webkit.messageHandlers.maev.postMessage('i' + (l.find(u => !/\\.ico(\\?|$)/.test(u)) || l[0] || location.origin + '/favicon.ico'));";

#[derive(Clone)]
pub struct Tab { id: i32, wv: Retained<WKWebView> }

thread_local! {
    static NEXT: Cell<i32> = const { Cell::new(1) };
    /// Every live tab by id, to find a tab from a delegate callback.
    static TABS: RefCell<HashMap<i32, Retained<WKWebView>>> = RefCell::new(HashMap::new());
    static HANDLER: RefCell<Option<Retained<Handler>>> = const { RefCell::new(None) };
    /// (your tabs, the agent's tab): the agent's has the page helper's key counter and no throttling.
    /// Saved zoom by site (host without www.).
    static ZOOMS: RefCell<HashMap<String, f64>> = RefCell::new(serde_json::from_str(&crate::pref("zoom")).unwrap_or_default());
    /// Private tabs by id, and their shared setup (one throwaway data store for this run).
    static PRIVATE: RefCell<std::collections::HashSet<i32>> = RefCell::new(Default::default());
    static PRIVATE_CFG: RefCell<Option<Retained<WKWebViewConfiguration>>> = const { RefCell::new(None) };
    /// When each tab's page last crashed, so a page that keeps crashing isn't reloaded forever.
    static CRASHED: RefCell<HashMap<i32, std::time::Instant>> = RefCell::new(HashMap::new());
    static CONFIGS: RefCell<Option<(Retained<WKWebViewConfiguration>, Retained<WKWebViewConfiguration>)>> = const { RefCell::new(None) };
    static AGENT: RefCell<Option<Tab>> = const { RefCell::new(None) };
    /// Your tab, driven by Maev's tools while the ⌃⌥ bar is open (instead of the agent's).
    static DRIVE: RefCell<Option<Tab>> = const { RefCell::new(None) };
    /// Where the agent's tab waits while you're elsewhere: an invisible window that ignores the mouse.
    static PARK: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    static DLS: RefCell<Vec<(u32, Retained<WKDownload>)>> = const { RefCell::new(Vec::new()) };
    /// Per tab: loads finished (or failed) so far, the last failure, page loads started, and started loads
    /// that showed a page (committed) or failed before it.
    static LOADS: RefCell<HashMap<i32, (u32, Option<String>, u32, u32)>> = RefCell::new(HashMap::new());
    static RULES: RefCell<Vec<Retained<WKContentRuleList>>> = const { RefCell::new(Vec::new()) };
}

thread_local! { static FOUND: Cell<bool> = const { Cell::new(true) }; }
/// The last find in page had a match.
pub fn found() -> bool { FOUND.get() }

fn mtm() -> MainThreadMarker { MainThreadMarker::new().expect("WebKit is main-thread only") }
fn ns(s: &str) -> Retained<NSString> { NSString::from_str(s) }
fn id_of(wv: &WKWebView) -> Option<i32> { TABS.with_borrow(|t| t.iter().find(|(_, v)| std::ptr::eq(&***v, wv)).map(|(k, _)| *k)) }

/// Calls a private WebKit setter if this macOS has it.
fn spi(obj: &AnyObject, sel: &std::ffi::CStr, v: bool) {
    let sel = Sel::register(sel);
    if obj.class().responds_to(sel) { unsafe { objc2::runtime::MessageReceiver::send_message::<_, ()>(obj, sel, (Bool::new(v),)) } }
}

impl Tab {
    pub fn identifier(&self) -> i32 { self.id }
    pub fn web(&self) -> &WKWebView { &self.wv }
    /// The NSView, for placing it in the window.
    pub fn view(&self) -> *mut std::ffi::c_void { Retained::as_ptr(&self.wv) as *mut _ }
    pub fn load_url(&self, url: &str) {
        let Some(u) = NSURL::URLWithString(&ns(url)) else { return };
        // A local file the user opened: the page may read that file only, nothing else on disk.
        if u.isFileURL() { unsafe { self.wv.loadFileURL_allowingReadAccessToURL(&u, &u) }; return; }
        unsafe { self.wv.loadRequest(&NSURLRequest::requestWithURL(&u)) };
    }
    pub fn reload(&self) { unsafe { self.wv.reload() }; }
    pub fn stop_load(&self) { unsafe { self.wv.stopLoading() } }
    pub fn go_back(&self) { unsafe { self.wv.goBack() }; }
    pub fn go_forward(&self) { unsafe { self.wv.goForward() }; }
    /// +1 in, -1 out, 0 back to 100%, in Safari's steps.
    pub fn zoom(&self, d: i32) {
        let z = unsafe { self.wv.pageZoom() };
        let z = match d { 1 => (z * 1.1).min(3.), -1 => (z / 1.1).max(0.3), _ => 1. };
        unsafe { self.wv.setPageZoom(z) };
        // Remembered per site, like Safari; private tabs leave no trace.
        if let Some(h) = host(&self.wv).filter(|_| !self.private()) {
            ZOOMS.with_borrow_mut(|m| {
                if (z - 1.).abs() < 0.01 { m.remove(&h); } else { m.insert(h, z); }
                crate::set_pref("zoom", &serde_json::to_string(&*m).unwrap_or_default());
            });
        }
    }
    /// A private tab: its own cookies and storage, gone when Maev quits; no history.
    pub fn private(&self) -> bool { PRIVATE.with_borrow(|p| p.contains(&self.id)) }
    /// Reload skipping the cache, for a site that got stuck.
    pub fn reload_fresh(&self) { unsafe { self.wv.reloadFromOrigin() }; }
    pub fn zoom_level(&self) -> f64 { unsafe { self.wv.pageZoom() } }
    /// shortcut: WebKit's private _setPageMuted: (no public tab mute); does nothing if a WebKit lacks it.
    pub fn set_muted(&self, on: bool) {
        if self.wv.respondsToSelector(sel!(_setPageMuted:)) { let _: () = unsafe { msg_send![&*self.wv, _setPageMuted: on as usize] }; }
    }
    /// Reader mode: swaps the page for its article text in a plain layout; again (or a reload) brings the page back.
    /// shortcut: picks the block with the most paragraph text, not a full Readability port; fine for articles and blogs.
    pub fn reader(&self) {
        let world = unsafe { WKContentWorld::worldWithName(&ns(WORLD), mtm()) };
        unsafe { self.wv.evaluateJavaScript_inFrame_inContentWorld_completionHandler(&ns(READER_JS), None, &world, None) };
    }
    /// The system print dialog (also Save as PDF), as a sheet on the window.
    pub fn print(&self) {
        let Some(w) = self.wv.window() else { return };
        let op = unsafe { self.wv.printOperationWithPrintInfo(&NSPrintInfo::sharedPrintInfo()) };
        if let Some(v) = op.view() { v.setFrame(self.wv.bounds()); } // WebKit prints a blank page without a frame
        unsafe { op.runOperationModalForWindow_delegate_didRunSelector_contextInfo(&w, None, None, std::ptr::null_mut()) };
    }
    /// Highlights the next (or previous) match for `text`, wrapping; `found()` says whether there was one.
    pub fn find(&self, text: &str, back: bool) {
        if text.is_empty() { return FOUND.set(true); }
        let cfg = unsafe { WKFindConfiguration::new(mtm()) };
        unsafe { cfg.setBackwards(back); cfg.setWraps(true); }
        let done = RcBlock::new(|r: std::ptr::NonNull<WKFindResult>| { FOUND.set(unsafe { r.as_ref().matchFound() }); crate::DIRTY.set(true); });
        unsafe { self.wv.findString_withConfiguration_completionHandler(&NSString::from_str(text), Some(&cfg), &done) };
    }
    /// Gives the page the keyboard.
    pub fn focus(&self) {
        if let Some(w) = self.wv.window() { w.makeFirstResponder(Some(&self.wv)); }
    }
    pub fn close(&self) {
        unsafe { self.wv.stopLoading() };
        self.wv.removeFromSuperview();
        TABS.with_borrow_mut(|t| t.remove(&self.id));
        PRIVATE.with_borrow_mut(|p| p.remove(&self.id));
        LOADS.with_borrow_mut(|l| l.remove(&self.id));
    }
    /// The page has the camera or microphone on (a call): it must never be put to sleep.
    pub fn capturing(&self) -> bool {
        unsafe { self.wv.cameraCaptureState() != WKMediaCaptureState::None || self.wv.microphoneCaptureState() != WKMediaCaptureState::None }
    }
    /// Copies the page's address, title and loading state into PAGES when they changed.
    pub fn poll(&self) {
        let wv = &self.wv;
        let url = unsafe { wv.URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
        let title = unsafe { wv.title() }.map(|s| s.to_string()).unwrap_or_default();
        let (loading, back, fwd) = unsafe { (wv.isLoading(), wv.canGoBack(), wv.canGoForward()) };
        let same = crate::PAGES.with_borrow(|p| p.get(&self.id).is_some_and(|p| p.url == url && p.title == title && p.loading == loading && p.back == back && p.fwd == fwd));
        if !same { crate::page(self.id, |p| { p.url = url; p.title = title; p.loading = loading; p.back = back; p.fwd = fwd; }); }
    }
}

/// A new page in `parent` (gpui's content view), loading `url`. Placed by the caller.
/// A local path as a file:// address, or None if it doesn't exist.
pub fn file_url(p: &std::path::Path) -> Option<String> {
    if !p.exists() { return None; }
    NSURL::fileURLWithPath(&ns(&p.to_string_lossy())).absoluteString().map(|s| s.to_string())
}

pub fn new_tab(url: &str, parent: *mut std::ffi::c_void) -> Tab { new_tab_in(url, parent, false) }

/// Puts a page WebKit already made (a popup) into `parent`.
pub fn attach(t: &Tab, parent: *mut std::ffi::c_void) {
    if let Some(p) = unsafe { (parent as *mut NSView).as_ref() } { p.addSubview(&t.wv); }
}

pub fn new_tab_in(url: &str, parent: *mut std::ffi::c_void, private: bool) -> Tab {
    let t = make_in(false, private);
    if let Some(p) = unsafe { (parent as *mut NSView).as_ref() } { p.addSubview(&t.wv); }
    t.load_url(url);
    t
}

fn make(agent: bool) -> Tab { make_in(agent, false) }

fn make_in(agent: bool, private: bool) -> Tab {
    let mtm = mtm();
    let mut cfg = CONFIGS.with_borrow(|c| c.as_ref().map(|c| if agent { c.1.clone() } else { c.0.clone() })).expect("web::start first");
    if private {
        cfg = PRIVATE_CFG.with_borrow_mut(|p| p.get_or_insert_with(|| {
            // Same scripts, rules and settings (the copy shares the content controller), a store that never touches disk.
            let c: Retained<WKWebViewConfiguration> = unsafe { msg_send![&*cfg, copy] };
            unsafe { c.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm)) };
            c
        }).clone());
    }
    wrap(&cfg, agent, private)
}

/// A page on `cfg` with Maev's delegates, registered as a tab.
fn wrap(cfg: &WKWebViewConfiguration, agent: bool, private: bool) -> Tab {
    let wv = unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm()), NSRect::new(NSPoint::new(0., 0.), NSSize::new(AGENT_W, AGENT_H)), cfg) };
    let h = HANDLER.with_borrow(|h| h.clone()).unwrap();
    unsafe {
        wv.setUIDelegate(Some(ProtocolObject::from_ref(&*h)));
        wv.setNavigationDelegate(Some(ProtocolObject::from_ref(&*h)));
        wv.setAllowsBackForwardNavigationGestures(true);
        wv.setAllowsMagnification(true);
        spi(&wv, c"setInspectable:", std::env::var_os("MAEV_DEBUG").is_some()); // macOS 13.3+
    }
    if agent { spi(&wv, c"_setWindowOcclusionDetectionEnabled:", false); }
    let id = NEXT.get();
    NEXT.set(id + 1);
    TABS.with_borrow_mut(|t| t.insert(id, wv.clone()));
    if private { PRIVATE.with_borrow_mut(|p| p.insert(id)); }
    Tab { id, wv }
}

/// Builds the shared setup: user scripts, message handler, Safari's user agent, shield rules.
pub fn start(shield_on: bool) {
    let mtm = mtm();
    let h = Handler::new(mtm);
    let world = unsafe { WKContentWorld::worldWithName(&ns(WORLD), mtm) };
    let script = |src: &str, end: bool, main_only: bool| unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(WKUserScript::alloc(mtm), &ns(src),
            if end { WKUserScriptInjectionTime::AtDocumentEnd } else { WKUserScriptInjectionTime::AtDocumentStart }, main_only, &world)
    };
    let config = |agent: bool| unsafe {
        let c = WKWebViewConfiguration::new(mtm);
        let ucc = WKUserContentController::new(mtm);
        ucc.addScriptMessageHandler_contentWorld_name(ProtocolObject::from_ref(&*h), &world, &ns("maev"));
        ucc.addUserScript(&script(WATCH_JS, false, false));
        ucc.addUserScript(&script(SCROLLBAR_JS, false, false));
        // ponytail: no passkeys until Maev has Apple's browser passkey entitlement; hiding WebAuthn makes sites
        // offer password/code instead of failing. Remove once the entitlement is in.
        ucc.addUserScript(&WKUserScript::initWithSource_injectionTime_forMainFrameOnly(WKUserScript::alloc(mtm),
            &ns(NO_PASSKEYS_JS), WKUserScriptInjectionTime::AtDocumentStart, false));
        ucc.addUserScript(&script(ICON_JS, true, true));
        if agent { ucc.addUserScript(&script(crate::page::HELPER, true, true)); }
        c.setUserContentController(&ucc);
        // Without "Safari" in the user agent, sites like Google serve a lesser page.
        c.setApplicationNameForUserAgent(Some(&ns("Version/26.0 Safari/605.1.15")));
        let p = c.preferences();
        spi(&p, c"setElementFullscreenEnabled:", true); // macOS 12.3+
        if agent {
            spi(&p, c"_setHiddenPageDOMTimerThrottlingEnabled:", false);
            spi(&p, c"_setPageVisibilityBasedProcessSuppressionEnabled:", false);
        }
        c
    };
    CONFIGS.with_borrow_mut(|c| *c = Some((config(false), config(true))));
    HANDLER.with_borrow_mut(|x| *x = Some(h));
    load_rules(shield_on);
}

/// The tab Maev's browser tools act on: yours while the ⌃⌥ bar has it, else the agent's (made on first use).
pub fn driven() -> Tab {
    if let Some(t) = DRIVE.with_borrow(|d| d.clone()) { return t; }
    agent()
}

pub fn agent() -> Tab {
    if let Some(t) = AGENT.with_borrow(|a| a.clone()) { return t; }
    let t = make(true);
    AGENT.with_borrow_mut(|a| *a = Some(t.clone()));
    place_agent(None);
    t
}

pub fn agent_tab() -> Option<Tab> { AGENT.with_borrow(|a| a.clone()) }
pub fn set_drive(t: Option<Tab>) { DRIVE.with_borrow_mut(|d| *d = t); }
pub fn driving() -> bool { DRIVE.with_borrow(|d| d.is_some()) }

/// Shows the agent's tab in `parent` (gpui's content view, you are looking at it), or parks it in the
/// invisible window at 1440x900, where it keeps running at full speed.
pub fn place_agent(parent: Option<*mut std::ffi::c_void>) {
    let Some(t) = agent_tab() else { return };
    let target: Retained<NSView> = match parent.and_then(|p| unsafe { (p as *mut NSView).as_ref() }) {
        Some(p) => p.retain(),
        None => park().contentView().unwrap(),
    };
    if unsafe { t.wv.superview() }.is_some_and(|s| s == target) { return; }
    target.addSubview(&t.wv);
    if parent.is_none() { t.wv.setFrame(NSRect::new(NSPoint::new(0., 0.), NSSize::new(AGENT_W, AGENT_H))); }
}

fn park() -> Retained<NSWindow> {
    PARK.with_borrow_mut(|p| p.get_or_insert_with(|| {
        let mtm = mtm();
        let w = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(AGENT_W, AGENT_H)), NSWindowStyleMask::Titled, NSBackingStoreType::Buffered, false) };
        unsafe { w.setReleasedWhenClosed(false) };
        // Ordered in but fully transparent: WebKit treats the page as visible (ordered-out windows get throttled).
        w.setAlphaValue(0.);
        w.setIgnoresMouseEvents(true);
        w.setExcludedFromWindowsMenu(true);
        w.setCollectionBehavior(NSWindowCollectionBehavior::Transient | NSWindowCollectionBehavior::IgnoresCycle | NSWindowCollectionBehavior::Stationary);
        w.orderBack(None);
        w
    }).clone())
}

/// Loads finished (or failed) in this tab so far, and the last failure.
pub fn loads(id: i32) -> (u32, Option<String>) { LOADS.with_borrow(|l| l.get(&id).map(|l| (l.0, l.1.clone())).unwrap_or_default()) }
/// (page loads started, committed) in this tab.
pub fn navs(id: i32) -> (u32, u32) { LOADS.with_borrow(|l| l.get(&id).map_or((0, 0), |l| (l.2, l.3))) }

fn host(wv: &WKWebView) -> Option<String> {
    unsafe { wv.URL() }.and_then(|u| u.host()).map(|h| h.to_string().trim_start_matches("www.").to_string()).filter(|h| !h.is_empty())
}

fn committed(wv: &WKWebView) {
    if !is_agent(wv) {
        let z = host(wv).and_then(|h| ZOOMS.with_borrow(|m| m.get(&h).copied())).unwrap_or(1.);
        if (unsafe { wv.pageZoom() } - z).abs() > 0.001 { unsafe { wv.setPageZoom(z) }; }
    }
    if let Some(id) = id_of(wv) { LOADS.with_borrow_mut(|l| l.entry(id).or_default().3 += 1); }
}

fn loaded(wv: &WKWebView, err: Option<&NSError>) {
    let Some(id) = id_of(wv) else { return };
    // A load replaced by another one (-999) isn't a failure.
    let err = err.filter(|e| e.code() != -999).map(|e| e.localizedDescription().to_string());
    LOADS.with_borrow_mut(|l| { let e = l.entry(id).or_default(); e.0 += 1; e.1 = err; });
}

// ---------- data ----------

/// Signs out of every site.
/// Fills a sign-in form in tab `id` (Maev's own script world): the username into the field before the
/// visible password, then the password. Refuses if the tab is no longer on `origin`.
/// shortcut: the password passes through a JS string (not wiped) on its way to the page, as the agent's fill does.
pub fn fill_login(id: i32, origin: &str, user: &str, pass: &str) -> bool {
    let Some(wv) = TABS.with_borrow(|t| t.get(&id).cloned()) else { return false };
    let here = unsafe { wv.URL() }.and_then(|u| u.absoluteString()).and_then(|u| crate::vault::origin_of(&u.to_string()));
    if !here.is_some_and(|h| crate::vault::same_site(origin, &h)) { return false; }
    let js = format!("(() => {{ const vis = e => e.offsetParent && !e.disabled && !e.readOnly;
        const p = [...document.querySelectorAll('input[type=password]')].find(vis); if (!p) return false;
        const set = (el, v) => {{ el.focus(); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
          el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); }};
        const u = [...(p.form || document).querySelectorAll('input')].filter(e => e !== p && vis(e) && !/hidden|password|checkbox|radio|submit|button/.test(e.type)
          && (e.type === 'email' || /user|email|login|name/i.test(`${{e.autocomplete}} ${{e.name}} ${{e.id}}`)) && (e.compareDocumentPosition(p) & 4)).pop();
        const user = {}; if (u && user) set(u, user); set(p, {}); return true; }})()",
        serde_json::to_string(user).unwrap_or_default(), serde_json::to_string(pass).unwrap_or_default());
    let world = unsafe { WKContentWorld::worldWithName(&ns(WORLD), mtm()) };
    unsafe { wv.evaluateJavaScript_inFrame_inContentWorld_completionHandler(&ns(&js), None, &world, None) };
    true
}

/// Writes cookies to disk now. WebKit otherwise saves them a while after they change, so a sign-in
/// was lost if Maev quit, updated or was killed in that window.
/// shortcut: WebKit's private _flushCookiesToDiskWithCompletionHandler: (no public call); skipped if it goes away.
pub fn save_cookies() {
    let store = unsafe { WKWebsiteDataStore::defaultDataStore(mtm()).httpCookieStore() };
    if !store.respondsToSelector(sel!(_flushCookiesToDiskWithCompletionHandler:)) { return; }
    let done = RcBlock::new(|| {});
    let _: () = unsafe { msg_send![&*store, _flushCookiesToDiskWithCompletionHandler: &*done] };
}
pub fn clear_cookies() { clear(unsafe { WKWebsiteDataTypeCookies }) }
pub fn clear_cache() { clear(unsafe { WKWebsiteDataTypeDiskCache }); clear(unsafe { WKWebsiteDataTypeMemoryCache }) }
fn clear(kind: &NSString) {
    let store = unsafe { WKWebsiteDataStore::defaultDataStore(mtm()) };
    let set = NSSet::from_slice(&[kind]);
    unsafe { store.removeDataOfTypes_modifiedSince_completionHandler(&set, &NSDate::distantPast(), &RcBlock::new(|| {})) };
}

/// Puts imported cookies into WebKit's store; returns how many it took.
pub fn set_cookies(list: &[crate::import::Cookie]) -> usize {
    let store = unsafe { WKWebsiteDataStore::defaultDataStore(mtm()).httpCookieStore() };
    let mut n = 0;
    for c in list {
        let mut props: Vec<(&str, Retained<AnyObject>)> = vec![
            ("Name", ns(&c.name).into()), ("Value", ns(&c.value).into()), ("Domain", ns(&c.host).into()), ("Path", ns(&c.path).into()),
        ];
        if c.secure { props.push(("Secure", ns("TRUE").into())); }
        if c.http_only { props.push(("HttpOnly", ns("TRUE").into())); }
        match c.same_site { 1 => props.push(("SameSite", ns("lax").into())), 2 => props.push(("SameSite", ns("strict").into())), _ => {} }
        // Chromium stores expiry as microseconds since 1601.
        if c.expires > 0 { props.push(("Expires", NSDate::dateWithTimeIntervalSince1970(c.expires as f64 / 1e6 - 11_644_473_600.).into())); }
        let keys: Vec<Retained<NSString>> = props.iter().map(|(k, _)| ns(k)).collect();
        let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let vals: Vec<&AnyObject> = props.iter().map(|(_, v)| &**v).collect();
        let dict = NSDictionary::from_slices(&keys, &vals);
        let Some(cookie) = (unsafe { NSHTTPCookie::cookieWithProperties(&*(Retained::as_ptr(&dict) as *const NSDictionary<NSHTTPCookiePropertyKey, AnyObject>)) }) else { continue };
        unsafe { store.setCookie_completionHandler(&cookie, None) };
        n += 1;
    }
    n
}

// ---------- shield ----------

/// Adds the block lists to every page as WebKit content rules. WebKit keeps compiled lists across launches,
/// so the lists are only converted (seconds of CPU, ~80 MB while it runs) when they change.
fn load_rules(on: bool) {
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm()) }) else { return };
    let prefix = crate::shield::prefix();
    let store2 = store.clone();
    let have = RcBlock::new(move |ids: *mut NSArray<NSString>| {
        let ids: Vec<String> = unsafe { ids.as_ref() }.map(|a| a.iter().map(|i| i.to_string()).collect()).unwrap_or_default();
        // Drop compiled sets from older versions of the lists.
        for id in ids.iter().filter(|i| i.starts_with("maev-shield") && !i.starts_with(&prefix)) {
            unsafe { store2.removeContentRuleListForIdentifier_completionHandler(Some(&ns(id)), Some(&RcBlock::new(|_: *mut NSError| {}))) };
        }
        let cached: Vec<String> = ids.into_iter().filter(|i| i.starts_with(&prefix)).collect();
        // ponytail: a compile cut off half way leaves some chunks missing until the lists next change.
        if cached.is_empty() { return compile_rules(on); }
        for id in cached {
            let found = RcBlock::new(move |list: *mut WKContentRuleList, _e: *mut NSError| use_rules(list, on));
            unsafe { store2.lookUpContentRuleListForIdentifier_completionHandler(Some(&ns(&id)), Some(&found)) };
        }
    });
    unsafe { store.getAvailableContentRuleListIdentifiers(Some(&have)) };
}

/// First launch, or the lists changed: convert them off the main thread, then let WebKit compile and keep them.
fn compile_rules(on: bool) {
    std::thread::spawn(move || {
        let chunks = crate::shield::rule_chunks();
        dispatch2::DispatchQueue::main().exec_async(move || {
            let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm()) }) else { return };
            for (id, json) in chunks {
                let done = RcBlock::new(move |list: *mut WKContentRuleList, err: *mut NSError| {
                    if let Some(e) = unsafe { err.as_ref() } { eprintln!("shield: {}", e.localizedDescription()); }
                    use_rules(list, on);
                });
                unsafe { store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(Some(&ns(&id)), Some(&ns(&json)), Some(&done)) };
            }
        });
    });
}

fn use_rules(list: *mut WKContentRuleList, on: bool) {
    let Some(list) = (unsafe { list.as_ref() }) else { return };
    RULES.with_borrow_mut(|r| r.push(list.retain()));
    if on { add_rules(list, true); }
}

fn add_rules(list: &WKContentRuleList, on: bool) {
    CONFIGS.with_borrow(|c| if let Some((a, b)) = c { for cfg in [a, b] {
        let ucc = unsafe { cfg.userContentController() };
        unsafe { if on { ucc.addContentRuleList(list) } else { ucc.removeContentRuleList(list) } }
    } });
}

/// The Privacy page's switch. Pages pick it up on their next load.
pub fn set_shield(on: bool) {
    let lists = RULES.with_borrow(|r| r.clone());
    for l in &lists { add_rules(l, false); if on { add_rules(l, true); } }
}

// ---------- keys ----------

/// ⌘ shortcuts while a page has the keyboard: edit commands go to the page (there's no Edit menu to route them),
/// browser shortcuts go to Maev.
pub fn watch_keys() {
    let handler = RcBlock::new(|ev: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
        let e = unsafe { ev.as_ref() };
        let f = e.modifierFlags();
        if !f.contains(NSEventModifierFlags::Command) || f.intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option) { return ev.as_ptr(); }
        let page = e.window(mtm()).and_then(|w| w.firstResponder()).is_some_and(|r| r.isKindOfClass(WKWebView::class()));
        if !page { return ev.as_ptr(); }
        let shift = f.contains(NSEventModifierFlags::Shift);
        let k = e.charactersIgnoringModifiers().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
        let edit = match (k.as_str(), shift) {
            ("c", false) => Some(sel!(copy:)), ("v", false) => Some(sel!(paste:)), ("x", false) => Some(sel!(cut:)),
            ("a", false) => Some(sel!(selectAll:)), ("z", false) => Some(sel!(undo:)), ("z", true) => Some(sel!(redo:)),
            _ => None,
        };
        if let Some(action) = edit {
            unsafe { NSApplication::sharedApplication(mtm()).sendAction_to_from(action, None, None) };
            return std::ptr::null_mut();
        }
        let vk = match k.as_str() { "[" | "{" => 0xDB, "]" | "}" => 0xDD, "=" | "+" => 0xBB, "-" => 0xBD, s if s.len() == 1 => s.as_bytes()[0].to_ascii_uppercase() as i32, _ => return ev.as_ptr() };
        let Some(sc) = crate::shortcut_for(vk, shift) else { return ev.as_ptr() };
        crate::SHORTCUTS.with_borrow_mut(|s| s.push(sc));
        crate::DIRTY.set(true);
        std::ptr::null_mut()
    });
    let m = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler) };
    std::mem::forget(m);
}

// ---------- downloads ----------

/// Updates DOWNLOADS from WebKit's progress counters.
pub fn poll_downloads() {
    DLS.with_borrow(|d| for (id, dl) in d {
        let p: Retained<NSProgress> = unsafe { msg_send![&**dl, progress] };
        let (got, total) = (p.completedUnitCount(), p.totalUnitCount());
        crate::DOWNLOADS.with_borrow_mut(|all| if let Some(x) = all.iter_mut().find(|x| x.id == *id) {
            if x.received != got || x.total != total { x.received = got; x.total = total; crate::DIRTY.set(true); }
        });
    });
}

fn download_started(dl: &WKDownload, h: &Handler) {
    unsafe { dl.setDelegate(Some(ProtocolObject::from_ref(h))) };
    let id = DLS.with_borrow(|d| d.len() as u32 + 1);
    DLS.with_borrow_mut(|d| d.push((id, dl.retain())));
    crate::DOWNLOADS.with_borrow_mut(|d| d.push(crate::Download { id, name: "download".into(), ..Default::default() }));
    crate::DL_STARTED.set(true);
    crate::DIRTY.set(true);
}

fn download_ended(dl: &WKDownload, ok: bool) {
    let Some(id) = DLS.with_borrow(|d| d.iter().find(|(_, x)| std::ptr::eq(&**x, dl)).map(|(i, _)| *i)) else { return };
    crate::DOWNLOADS.with_borrow_mut(|all| if let Some(x) = all.iter_mut().find(|x| x.id == id) {
        if ok { x.done = true; x.received = x.received.max(x.total); } else { x.canceled = true; }
    });
    crate::DIRTY.set(true);
}

// ---------- delegate ----------

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MaevWebHandler"]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKScriptMessageHandler for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn message(&self, _c: &WKUserContentController, msg: &WKScriptMessage) {
            let Some(id) = (unsafe { msg.webView() }).and_then(|w| id_of(&w)) else { return };
            let body = unsafe { msg.body() };
            let Some(s) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else { return };
            match s.split_at_checked(1) {
                Some(("a", on)) => { let on = on == "1"; if crate::PAGES.with_borrow(|p| p.get(&id).map(|p| p.audible)) != Some(on) { crate::page(id, |p| p.audible = on); } }
                Some(("i", url)) => { let url = url.to_string(); crate::page(id, |p| p.icon = url); }
                Some(("s", json)) => {
                    let Some(wv) = (unsafe { msg.webView() }) else { return };
                    // The site comes from the browser, never from the page; private tabs aren't offered.
                    let origin = unsafe { wv.URL() }.and_then(|u| u.absoluteString()).and_then(|u| crate::vault::origin_of(&u.to_string()));
                    if let (Some(origin), false) = (origin, is_private(&wv)) && let Ok([user, pass]) = serde_json::from_str::<[String; 2]>(json) && !pass.is_empty() {
                        crate::SAVE_OFFER.with_borrow_mut(|o| *o = Some((id, origin, user, zeroize::Zeroizing::new(pass))));
                        crate::DIRTY.set(true);
                    }
                }
                Some(("l", on)) => { let on = on == "1"; if crate::PAGES.with_borrow(|p| p.get(&id).map(|p| p.login)) != Some(on) { crate::page(id, |p| p.login = on); } }
                Some(("e", on)) => { let on = on == "1"; crate::page(id, |p| p.edited = on); }
                Some(("f", _)) => crate::clicked(id),
                Some(("k", k)) => if !unsafe { msg.webView() }.is_some_and(|w| is_agent(&w)) { crate::sound::key(k) },
                _ => {}
            }
        }
    }

    unsafe impl WKUIDelegate for Handler {
        /// Pages that open a window (target=_blank, window.open) get a tab instead; the agent's stay in its own tab.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn popup(&self, wv: &WKWebView, c: &WKWebViewConfiguration, action: &WKNavigationAction, _f: &WKWindowFeatures) -> Option<Retained<WKWebView>> {
            let req = unsafe { action.request() };
            // Only web addresses: Maev's own loads skip WebKit's checks, so a page's window.open("file:///...")
            // would otherwise open (and let the agent read) local files.
            let web = req.URL().and_then(|u| u.scheme()).is_some_and(|s| { let s = s.to_string().to_lowercase(); s == "https" || s == "http" });
            let mut made = None;
            if !web { open_app_link(wv, &req); }
            else if agent_tab().is_some_and(|a| std::ptr::eq(&*a.wv, wv)) { unsafe { wv.loadRequest(&req) }; }
            else if let Some(u) = req.URL().and_then(|u| u.absoluteString()) {
                let bg = unsafe { action.modifierFlags() }.contains(NSEventModifierFlags::Command) || unsafe { action.buttonNumber() } == 2;
                if is_private(wv) { crate::PRIVATE_LINKS.with_borrow_mut(|p| p.push((u.to_string(), bg))); }
                else if bg { crate::BACKGROUND.with_borrow_mut(|p| p.push(u.to_string())); }
                else {
                    // A real popup on WebKit's config, so the page keeps window.opener: "Sign in with Google" and
                    // other OAuth popups hand their result back through it, and spin forever without it.
                    let t = wrap(c, false, false);
                    made = Some(t.wv.clone());
                    crate::OPENED.with_borrow_mut(|o| o.push(t));
                }
                crate::DIRTY.set(true);
            }
            made
        }

        /// The page called window.close() (a sign-in popup that's done): close its tab.
        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, wv: &WKWebView) {
            if let Some(id) = id_of(wv).filter(|_| !is_agent(wv)) { crate::CLOSING.with_borrow_mut(|c| c.push(id)); crate::DIRTY.set(true); }
        }

        /// Camera and microphone: ask once per site and kind, for this run. The agent never gets them.
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media(&self, wv: &WKWebView, origin: &WKSecurityOrigin, _f: &WKFrameInfo, kind: WKMediaCaptureType, decide: &block2::DynBlock<dyn Fn(WKPermissionDecision)>) {
            let host = unsafe { origin.host() }.to_string();
            let what = match kind { WKMediaCaptureType::Camera => "your camera", WKMediaCaptureType::Microphone => "your microphone", _ => "your camera and microphone" };
            let key = format!("{host} {}", kind.0);
            let ok = !is_agent(wv) && match ALLOWED.with_borrow(|a| a.get(&key).copied()) {
                Some(ok) => ok,
                None => {
                    let ok = ask(&format!("{host} wants to use {what}"), "You can change this by reloading the page.", "Allow", Some("Don't Allow"));
                    ALLOWED.with_borrow_mut(|a| a.insert(key, ok));
                    ok
                }
            };
            decide.call((if ok { WKPermissionDecision::Grant } else { WKPermissionDecision::Deny },));
        }

        /// <input type=file>.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn files(&self, _wv: &WKWebView, params: &WKOpenPanelParameters, _f: &WKFrameInfo, done: &block2::DynBlock<dyn Fn(*mut NSArray<NSURL>)>) {
            let panel = NSOpenPanel::openPanel(mtm());
            panel.setCanChooseFiles(true);
            unsafe {
                panel.setAllowsMultipleSelection(params.allowsMultipleSelection());
                panel.setCanChooseDirectories(params.allowsDirectories());
            }
            if panel.runModal() == NSModalResponseOK { done.call((Retained::as_ptr(&panel.URLs()) as *mut _,)); }
            else { done.call((std::ptr::null_mut(),)); }
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(&self, wv: &WKWebView, msg: &NSString, f: &WKFrameInfo, done: &block2::DynBlock<dyn Fn()>) {
            if !is_agent(wv) { ask(&host_of(f), &msg.to_string(), "OK", None); }
            done.call(());
        }

        /// ponytail: the agent's confirm() dialogs are declined (safe default); answer them per task if agents get stuck.
        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn text_input(&self, wv: &WKWebView, msg: &NSString, def: Option<&NSString>, f: &WKFrameInfo, done: &block2::DynBlock<dyn Fn(*mut NSString)>) {
            if is_agent(wv) { return done.call((std::ptr::null_mut(),)); }
            let field = field(false, "", &def.map(|d| d.to_string()).unwrap_or_default(), 0.);
            let answer = ask_with(&host_of(f), &msg.to_string(), &field, &field).then(|| field.stringValue());
            done.call((answer.map_or(std::ptr::null_mut(), |s| Retained::as_ptr(&s) as *mut NSString),));
        }
        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(&self, wv: &WKWebView, msg: &NSString, f: &WKFrameInfo, done: &block2::DynBlock<dyn Fn(Bool)>) {
            let ok = !is_agent(wv) && ask(&host_of(f), &msg.to_string(), "OK", Some("Cancel"));
            done.call((Bool::new(ok),));
        }
    }

    unsafe impl WKNavigationDelegate for Handler {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(&self, wv: &WKWebView, action: &WKNavigationAction, decide: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>) {
            let download = unsafe { action.shouldPerformDownload() };
            // A new page load in the main frame (not a jump within the page): the agent waits for it after a click.
            let main = unsafe { action.targetFrame() }.is_some_and(|f| unsafe { f.isMainFrame() });
            let doc = |u: Option<Retained<NSURL>>| u.and_then(|u| u.absoluteString()).map(|s| s.to_string().split('#').next().unwrap_or("").to_string());
            let jump = doc(unsafe { action.request() }.URL()) == doc(unsafe { wv.URL() }) && unsafe { action.request() }.URL().is_some_and(|u| u.fragment().is_some());
            let bg = unsafe { action.modifierFlags() }.contains(NSEventModifierFlags::Command) || unsafe { action.buttonNumber() } == 2;
            let link = unsafe { action.navigationType() } == WKNavigationType::LinkActivated;
            let http = unsafe { action.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).filter(|s| s.starts_with("http"));
            // App links (claude://, zoommtg://, mailto: ...) go to the app that owns them, e.g. a sign-in handing back to its app.
            if open_app_link(wv, &*unsafe { action.request() }) { return decide.call((WKNavigationActionPolicy::Cancel,)); }
            if bg && link && !agent_tab().is_some_and(|a| std::ptr::eq(&*a.wv, wv)) && let Some(u) = http {
                if is_private(wv) { crate::PRIVATE_LINKS.with_borrow_mut(|b| b.push((u, true))); } else { crate::BACKGROUND.with_borrow_mut(|b| b.push(u)); }
                crate::DIRTY.set(true);
                return decide.call((WKNavigationActionPolicy::Cancel,));
            }
            if main && !download && !jump { if let Some(id) = id_of(wv) { LOADS.with_borrow_mut(|l| l.entry(id).or_default().2 += 1); } }
            decide.call((if download { WKNavigationActionPolicy::Download } else { WKNavigationActionPolicy::Allow },));
        }
        /// A page's process died (memory, a bad site): reload it, unless it crashed again within 10 s.
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, wv: &WKWebView) {
            let Some(id) = id_of(wv) else { return };
            let again = CRASHED.with_borrow_mut(|c| c.insert(id, std::time::Instant::now()).is_some_and(|t| t.elapsed().as_secs() < 10));
            if !again { unsafe { wv.reload() }; }
        }
        /// Sites that sign in with the browser's own dialog (routers, NAS, some company sites): ask for a username and password.
        /// Everything else (certificates) gets WebKit's default handling.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenge(&self, wv: &WKWebView, ch: &NSURLAuthenticationChallenge, done: &block2::DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>) {
            // WebKit passes a WKNSURLAuthenticationChallenge wrapper that only forwards these messages; objc2's debug
            // checks panic on it ("method not found"), so talk to the real challenge it forwards to.
            let real: Option<Retained<NSURLAuthenticationChallenge>> = unsafe { msg_send![ch, forwardingTargetForSelector: sel!(protectionSpace)] };
            let ch = real.as_deref().unwrap_or(ch);
            let space = ch.protectionSpace();
            let method = space.authenticationMethod();
            let login = unsafe { [NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodNTLM] }.iter().any(|m| &*method == *m);
            if !login { return done.call((NSURLSessionAuthChallengeDisposition::PerformDefaultHandling, std::ptr::null_mut())); }
            // Agents can't answer dialogs; and after three wrong tries, stop asking.
            if is_agent(wv) || ch.previousFailureCount() >= 3 {
                return done.call((NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge, std::ptr::null_mut()));
            }
            let host = space.host().to_string();
            let mut info = space.realm().map(|r| format!("“{r}”")).unwrap_or_default();
            if !space.receivesCredentialSecurely() { info.push_str("\nThis site isn't secure: your password will be sent unencrypted."); }
            let box_ = NSView::initWithFrame(NSView::alloc(mtm()), NSRect::new(NSPoint::new(0., 0.), NSSize::new(260., 56.)));
            let (user, pass) = (field(false, "Username", "", 32.), field(true, "Password", "", 0.));
            box_.addSubview(&user);
            box_.addSubview(&pass);
            if ask_with(&format!("Sign in to {host}"), info.trim(), &box_, &user) {
                let cred = NSURLCredential::credentialWithUser_password_persistence(&user.stringValue(), &pass.stringValue(), NSURLCredentialPersistence::ForSession);
                done.call((NSURLSessionAuthChallengeDisposition::UseCredential, Retained::as_ptr(&cred) as *mut _));
            } else {
                done.call((NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge, std::ptr::null_mut()));
            }
        }
        /// Anything WebKit can't show is saved instead, like Safari.
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(&self, _wv: &WKWebView, r: &WKNavigationResponse, decide: &block2::DynBlock<dyn Fn(WKNavigationResponsePolicy)>) {
            decide.call((if unsafe { r.canShowMIMEType() } { WKNavigationResponsePolicy::Allow } else { WKNavigationResponsePolicy::Download },));
        }
        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_download(&self, _wv: &WKWebView, _a: &WKNavigationAction, dl: &WKDownload) { download_started(dl, self) }
        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_download(&self, _wv: &WKWebView, _r: &WKNavigationResponse, dl: &WKDownload) { download_started(dl, self) }
        #[unsafe(method(webView:didCommitNavigation:))]
        fn commit(&self, wv: &WKWebView, _n: Option<&WKNavigation>) { committed(wv) }
        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, wv: &WKWebView, _n: Option<&WKNavigation>) { loaded(wv, None); save_cookies(); }
        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, wv: &WKWebView, _n: Option<&WKNavigation>, e: &NSError) { loaded(wv, Some(e)) }
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, wv: &WKWebView, _n: Option<&WKNavigation>, e: &NSError) { committed(wv); loaded(wv, Some(e)) }
    }

    unsafe impl WKDownloadDelegate for Handler {
        /// Saves straight to the download folder (no dialog), like Chrome's default.
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn destination(&self, dl: &WKDownload, _r: &NSURLResponse, name: &NSString, done: &block2::DynBlock<dyn Fn(*mut NSURL)>) {
            // The site picks the name: keep only its last part, so "/x" or "../x" can't land outside the download folder.
            let name = std::path::Path::new(&name.to_string()).file_name().map(|n| n.to_string_lossy().trim_start_matches('.').to_string())
                .filter(|n| !n.is_empty()).unwrap_or_else(|| "download".into());
            let path = crate::unique_path(&crate::download_dir().join(&name));
            let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
            let p = path.to_string_lossy().into_owned();
            if let Some(id) = DLS.with_borrow(|d| d.iter().find(|(_, x)| std::ptr::eq(&**x, dl)).map(|(i, _)| *i)) {
                crate::DOWNLOADS.with_borrow_mut(|all| if let Some(x) = all.iter_mut().find(|x| x.id == id) { x.name = shown; x.path = p.clone(); });
            }
            let url = NSURL::fileURLWithPath(&ns(&p));
            done.call((Retained::as_ptr(&url) as *mut NSURL,));
        }
        #[unsafe(method(downloadDidFinish:))]
        fn finish(&self, dl: &WKDownload) { download_ended(dl, true) }
        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn fail(&self, dl: &WKDownload, _e: &NSError, _r: Option<&NSData>) { download_ended(dl, false) }
    }

    impl Handler {
        // Private UI delegate call (macOS 10.14+): WebKit's own Download Image / Download Linked File need a private
        // download delegate Maev doesn't have, so they did nothing. They start a WKDownload instead.
        #[unsafe(method(_webView:getContextMenuFromProposedMenu:forElement:userInfo:completionHandler:))]
        fn context_menu(&self, wv: &WKWebView, menu: &NSMenu, el: &AnyObject, _info: *mut AnyObject, done: &block2::DynBlock<dyn Fn(*mut NSMenu)>) {
            menu_downloads(wv, menu, el, self);
            done.call((menu as *const NSMenu as *mut NSMenu,));
        }
        // Private UI delegate call: without it window.outerWidth/outerHeight are 0, and pages that read the zoom
        // from outerWidth / innerWidth (Google Sheets) draw their canvas at a fraction of the resolution: blurry.
        #[unsafe(method(_webView:getWindowFrameWithCompletionHandler:))]
        fn window_frame(&self, wv: &WKWebView, done: &block2::DynBlock<dyn Fn(NSRect)>) {
            done.call((wv.window().map_or(wv.frame(), |w| w.frame()),));
        }
        #[unsafe(method(maevDownload:))]
        fn menu_download(&self, item: &NSMenuItem) {
            let (Some(url), Some(wv)) = (unsafe { item.representedObject() }.and_then(|o| o.downcast::<NSURL>().ok()), MENU_WV.take()) else { return };
            let done = RcBlock::new(|dl: std::ptr::NonNull<WKDownload>| HANDLER.with_borrow(|h| if let Some(h) = h { download_started(unsafe { dl.as_ref() }, h) }));
            unsafe { wv.startDownloadUsingRequest_completionHandler(&NSURLRequest::requestWithURL(&url), &done) };
        }
    }
);

thread_local! { static MENU_WV: RefCell<Option<Retained<WKWebView>>> = const { RefCell::new(None) }; }

fn menu_downloads(wv: &WKWebView, menu: &NSMenu, el: &AnyObject, h: &Handler) {
    let hit: *mut AnyObject = if el.class().responds_to(sel!(hitTestResult)) { unsafe { msg_send![el, hitTestResult] } } else { std::ptr::null_mut() };
    let Some(hit) = (unsafe { hit.as_ref() }) else { return };
    for item in menu.itemArray().iter() {
        let sel = match item.identifier().map(|i| i.to_string()).as_deref() {
            Some("WKMenuItemIdentifierDownloadImage") => sel!(absoluteImageURL),
            Some("WKMenuItemIdentifierDownloadLinkedFile") => sel!(absoluteLinkURL),
            _ => continue,
        };
        let url: Option<Retained<NSURL>> = unsafe { msg_send![hit, performSelector: sel] };
        let Some(url) = url else { continue };
        unsafe { item.setTarget(Some(h)); item.setAction(Some(sel!(maevDownload:))); item.setRepresentedObject(Some(&url)); }
        MENU_WV.set(Some(wv.retain()));
    }
}

thread_local! {
    /// Camera/mic answers for this run, by "host kind".
    static ALLOWED: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
}

fn is_private(wv: &WKWebView) -> bool { id_of(wv).is_some_and(|id| PRIVATE.with_borrow(|p| p.contains(&id))) }

/// App links (claude://, zoommtg://, mailto: ...) go to the app that owns them, e.g. a sign-in handing back to its app.
/// True if the link was one (never opened for the agent); WebKit's own schemes stay in the page.
fn open_app_link(wv: &WKWebView, req: &NSURLRequest) -> bool {
    let Some(url) = req.URL() else { return false };
    let Some(s) = url.scheme().map(|s| s.to_string().to_lowercase()) else { return false };
    if ["http", "https", "about", "data", "blob", "file", "javascript"].contains(&s.as_str()) { return false; }
    if !is_agent(wv) { NSWorkspace::sharedWorkspace().openURL(&url); }
    true
}

fn is_agent(wv: &WKWebView) -> bool { agent_tab().is_some_and(|a| std::ptr::eq(&*a.wv, wv)) }

fn host_of(f: &WKFrameInfo) -> String { unsafe { f.securityOrigin().host() }.to_string() }

/// A 260-wide text field (secure for passwords) at height `y` in its box.
fn field(secure: bool, placeholder: &str, value: &str, y: f64) -> Retained<NSTextField> {
    let frame = NSRect::new(NSPoint::new(0., y), NSSize::new(260., 24.));
    let f = if secure { Retained::into_super(NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm()), frame)) }
            else { NSTextField::initWithFrame(NSTextField::alloc(mtm()), frame) };
    f.setPlaceholderString(Some(&ns(placeholder)));
    f.setStringValue(&ns(value));
    f
}

/// A native dialog with `extra` (fields) under the text, OK and Cancel; `first` gets the keyboard. True for OK.
fn ask_with(title: &str, info: &str, extra: &NSView, first: &NSView) -> bool {
    let a = NSAlert::new(mtm());
    a.setMessageText(&ns(title));
    a.setInformativeText(&ns(info));
    a.addButtonWithTitle(&ns("OK"));
    a.addButtonWithTitle(&ns("Cancel"));
    a.setAccessoryView(Some(extra));
    a.layout();
    a.window().setInitialFirstResponder(Some(first));
    a.runModal() == NSAlertFirstButtonReturn
}

/// A native dialog; true for the first button.
fn ask(title: &str, info: &str, yes: &str, no: Option<&str>) -> bool {
    let a = NSAlert::new(mtm());
    a.setMessageText(&ns(title));
    a.setInformativeText(&ns(info));
    a.addButtonWithTitle(&ns(yes));
    if let Some(no) = no { a.addButtonWithTitle(&ns(no)); }
    a.runModal() == NSAlertFirstButtonReturn
}

impl Handler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}
