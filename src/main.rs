//! Maev: a gpui window with system WebKit pages placed inside it.
//! Run: `cargo build --bin maev && cargo run --bin bundle && target/bundle/maev.app/Contents/MacOS/maev [url]`

mod bar;
mod blocks;
mod engine;
mod sound;
mod mcp;
mod import;
mod motion;
mod split;
mod update;
use split::{grid, grid_score};
use ui::Square;
mod native;
mod orb;
mod page;
mod runner;
mod script;
mod shield;
mod vault;
mod web;

use gpui_kit::{prelude::*, *};
use std::collections::HashMap;
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

/// Page origin inside the window (sidebar width; card inset + toolbar height) and card inset.
const SIDEBAR: f32 = 248.;
const TOOLBAR: f32 = 54.;
/// The optional tab row above the toolbar (Settings: Tabs on top).
const STRIP: f32 = 38.; // tab row; its tabs centre at y 21, level with the traffic lights (moved up for it)
const INSET: f32 = 8.;

/// Pinned sites: (url, favicon PNG for light mode, for dark mode).
const PINNED: [(&str, &str, &str); 3] = [
    ("https://www.google.com", "https://www.google.com/images/branding/googleg/1x/googleg_standard_color_128dp.png",
     "https://www.google.com/images/branding/googleg/1x/googleg_standard_color_128dp.png"),
    ("https://github.com", "https://github.githubassets.com/favicons/favicon.png", "https://github.githubassets.com/favicons/favicon-dark.png"),
    ("https://en.wikipedia.org", "https://en.wikipedia.org/static/apple-touch/wikipedia.png", "https://en.wikipedia.org/static/apple-touch/wikipedia.png"),
];

#[derive(Default, Clone)]
struct PageInfo { url: String, title: String, icon: String, loading: bool, back: bool, fwd: bool, audible: bool, muted: bool, edited: bool, login: bool }

#[derive(Default, Clone)]
struct Download { id: u32, name: String, path: String, received: i64, total: i64, done: bool, canceled: bool }

#[derive(Clone)]
struct Visit { time: u64, url: String, title: String, icon: String }

#[derive(Clone, Copy, PartialEq, Debug)]
enum Shortcut { NewTab, CloseTab, Reopen, FocusAddress, Reload, Back, Forward, Tab(usize), Step(isize), CopyUrl, Find, Print, HardReload, History, Pin, Private, Quit, Zoom(i32), Panel, Reader }

/// ⌘-key → browser shortcut (Windows virtual-key codes).
fn shortcut_for(vk: i32, shift: bool) -> Option<Shortcut> {
    Some(match (vk, shift) {
        (0x54, false) => Shortcut::NewTab, (0x57, false) => Shortcut::CloseTab, (0x4C, false) => Shortcut::FocusAddress,
        (0x52, false) => Shortcut::Reload, (0xDB, false) => Shortcut::Back, (0xDD, false) => Shortcut::Forward,
        (0x51, false) => Shortcut::Quit,
        // ⌘⇧T reopen, ⌘⇧[ / ⌘⇧] previous / next tab, ⌘⇧C copy the page's address
        (0x54, true) => Shortcut::Reopen, (0xDB, true) => Shortcut::Step(-1), (0xDD, true) => Shortcut::Step(1), (0x43, true) => Shortcut::CopyUrl,
        (0x46, false) => Shortcut::Find, (0x45, true) => Shortcut::Reader, // ⌘⇧E reader mode (⌘⇧R is hard reload)
        (0x50, false) => Shortcut::Print, (0x52, true) => Shortcut::HardReload, (0x59, false) => Shortcut::History, (0x44, false) => Shortcut::Pin, (0x4E, true) => Shortcut::Private,
        // ⌘= / ⌘+ / ⌘- / ⌘0, as Chrome. Zoom(+1 in, -1 out, 0 reset)
        (0xBB | 0x6B, _) => Shortcut::Zoom(1), (0xBD | 0x6D, _) => Shortcut::Zoom(-1), (0x30, false) => Shortcut::Zoom(0),
        (0x31..=0x39, false) => Shortcut::Tab((vk - 0x31) as usize),
        _ => return None,
    })
}

fn page<R>(id: i32, f: impl FnOnce(&mut PageInfo) -> R) -> R {
    let r = PAGES.with_borrow_mut(|p| f(p.entry(id).or_default()));
    DIRTY.set(true);
    r
}

thread_local! {
    static VIEW: Cell<(i32, i32, f32)> = const { Cell::new((800, 600, 2.0)) }; // logical w, h, scale
    /// Per-tab page state, keyed by tab id.
    static PAGES: RefCell<HashMap<i32, PageInfo>> = RefCell::new(HashMap::new());
    /// Set when anything in PAGES changes; the pump redraws the chrome.
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    /// URLs pages asked to open in a new window; opened as tabs.
    static POPUPS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Links ⌘-clicked or middle-clicked: opened as tabs behind the open one.
    static BACKGROUND: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// A choice from a tab's right-click menu: (tab, item).
    /// The login picked from several for one site: (tab id, item).
    static LOGIN_PICK: RefCell<Option<(i32, vault::Item)>> = const { RefCell::new(None) };
    /// Links opened from private tabs: (url, in the background). They open as private tabs.
    static PRIVATE_LINKS: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
    /// A sign-in the page just submitted: (tab id, site, username, password), to offer saving to the vault.
    static SAVE_OFFER: RefCell<Option<(i32, String, String, zeroize::Zeroizing<String>)>> = const { RefCell::new(None) };
    static TAB_PICK: Cell<Option<(usize, &'static str)>> = const { Cell::new(None) };
    static AGENT_TAB: Cell<bool> = const { Cell::new(false) };
    /// Downloads this session, in start order; updated by WebKit's download delegate.
    static DOWNLOADS: RefCell<Vec<Download>> = const { RefCell::new(Vec::new()) };
    /// A download just started: open the downloads popup so its progress shows.
    static DL_STARTED: Cell<bool> = const { Cell::new(false) };
    /// Browser shortcuts caught while a page had the keyboard.
    static SHORTCUTS: RefCell<Vec<Shortcut>> = const { RefCell::new(Vec::new()) };
    /// Content card corner radius: the window's radius minus the inset, so the corners are concentric.
    static CARD_R: Cell<f32> = const { Cell::new(8.) };
    /// Tabs on top: whether the address row shows (it pushes the page down).
    static BAR: Cell<bool> = const { Cell::new(true) };
    /// Each page's height when it last stood still (see sync_size).
    static HELD: RefCell<HashMap<usize, f32>> = RefCell::new(HashMap::new());
    static WIN_R: Cell<f32> = const { Cell::new(16.) }; // the window's corner radius now: 0 in full screen
    static WIN_R0: Cell<f32> = const { Cell::new(16.) }; // ...and out of it
    static FULL: Cell<bool> = const { Cell::new(false) };
    static SIDE: Cell<f32> = const { Cell::new(SIDEBAR) }; // page x: animates between SIDEBAR and INSET
    /// The tab whose page was last clicked (by tab id), for split view.
    static CLICKED: Cell<Option<i32>> = const { Cell::new(None) };
}

/// A page was clicked (called by web.rs).
pub fn clicked(id: i32) { CLICKED.set(Some(id)); DIRTY.set(true); }
/// Maev's new_tab tool (on the main thread): a fresh tab that becomes the one it drives, so your page stays put.
pub fn agent_new_tab() { AGENT_TAB.set(true); DIRTY.set(true); }



// ---------- gpui view ----------

struct Maev {
    /// Open tabs; None is a new tab on the start page (no web page until it navigates).
    tabs: Vec<Option<web::Tab>>,
    active: usize,
    favicons: Vec<Option<Arc<gpui_kit::Image>>>,
    /// Tab favicons by URL; None while loading or if it couldn't be decoded.
    icons: HashMap<String, Option<Arc<gpui_kit::Image>>>,
    focus: FocusHandle,
    /// Sidebar collapse animation: (start, from x, to x).
    anim: Option<(Instant, f32, f32)>,
    ask: bool,
    input: Entity<gpui_kit::component::input::InputState>,
    /// Editable address bar.
    addr: Entity<gpui_kit::component::input::InputState>,
    /// Find in page (⌘F): its field, and whether it's showing.
    find: Entity<gpui_kit::component::input::InputState>,
    finding: bool,
    _subs: Vec<Subscription>,
    _pump: Task<()>,
    /// Open Settings section (index into SECTIONS), shown in place of the page.
    settings: Option<usize>,
    /// Index into ENGINES.
    engine: usize,
    /// Tabs in a row above the toolbar instead of the sidebar.
    top_tabs: bool,
    /// Reopen last session's tabs at launch. On unless turned off: restored tabs stay asleep until opened.
    restore: bool,
    /// Open Maev when you log in to the Mac. On unless turned off.
    login: bool,
    /// Last session written to disk, to skip identical writes.
    session: String,
    /// Visited pages, oldest first.
    history: Vec<Visit>,
    /// Last URL recorded per tab (browser id), so a page is logged once per visit.
    seen: HashMap<i32, String>,
    /// History search box.
    hist_q: Entity<gpui_kit::component::input::InputState>,
    /// Privacy rows already cleared while the page is open: cookies, cache, history.
    cleared: [bool; 3],
    /// Agent tasks, oldest first; the open one replaces the page area.
    tasks: Vec<Arc<runner::Task>>,
    /// The agent whose working page a tab shows (None: a web page or the start page). Same length as `tabs`.
    tab_task: Vec<Option<usize>>,
    /// Per tab, like `tabs`: a tab put to sleep keeps its page info here and has no web page (no RAM)
    /// until you open it again. `used`: when you last looked at it (unix secs).
    asleep: Vec<Option<PageInfo>>,
    used: Vec<u64>,
    /// Addresses of closed tabs, newest last, for ⌘⇧T.
    closed: Vec<String>,
    /// Offer to save a just-submitted sign-in: (tab id, site, username, password, when).
    save_offer: Option<(i32, String, String, zeroize::Zeroizing<String>, Instant)>,
    /// (site, username) of every vault login, known once the vault was unlocked this run; None before.
    vault_has: Option<Vec<(String, String)>>,
    /// Last check for tabs to put to sleep.
    swept: u64,
    /// The agent whose chat fills the page area (opened from the sidebar's Agents); chats are not tabs.
    chat: Option<usize>,
    /// The live agent-tab popup: 0 open, 1 collapsed to its header, 2 closed.
    live: u8,
    /// The popup's place: distance from the page area's right and top edges. Dragged by its header.
    live_at: (f32, f32),
    /// While dragging the popup: where the mouse and the popup were at the press.
    live_drag: Option<(Point<Pixels>, (f32, f32))>,
    /// The start page's prompt makes a new agent (New agent) instead of talking to Maev.
    creating: bool,
    /// Model and effort (indexes into MODELS, EFFORTS) and the open picker menu: 0 none, 1 model, 2 effort.
    model: usize,
    effort: usize,
    menu: u8,
    /// When a click outside closed the menu (so that same click on its chip doesn't reopen it).
    menu_shut: Option<Instant>,
    /// The toolbar's recent-downloads popup is open.
    dl_open: bool,
    /// History page shown in Settings, 100 visits a page, newest first.
    hist_page: usize,
    /// Sites the user pinned (bookmarks): url, title, favicon url. Saved in the "pins" pref.
    pins: Vec<(String, String, String)>,
    /// Start-page tiles and the history state they were worked out from.
    top: ((usize, (u64, usize)), Vec<(String, String)>),
    /// Vault screen: 0 locked, 1 waiting for Touch ID, 2 open, 3 refused. Locks again when you leave it.
    vault_state: u8,
    vault_items: Vec<(String, String, String)>,
    vault_msg: Option<String>,
    /// The vault file existed when the screen last loaded or saved (so a first save asks for a recovery passphrase).
    vault_made: bool,
    /// "Is Maev the default browser", asked of macOS at most every 2 s instead of every frame.
    is_default: std::cell::Cell<Option<(Instant, bool)>>,
    /// Vault form: site, username, password, recovery passphrase, passphrase again.
    vin: Vec<Entity<gpui_kit::component::input::InputState>>,
    /// The agent whose delete is waiting for a second click.
    del_ask: Option<usize>,
    /// The agent chat opened last: the toolbar's Maev button returns to it.
    last_chat: usize,
    /// Ask first: approve every click, typed entry and new site (else only invasive actions).
    ask_first: bool,
    reply: Entity<gpui_kit::component::input::InputState>,
    /// Expanded steps: (task id, step index).
    open_steps: std::collections::HashSet<(usize, usize)>,
    steps_scroll: ScrollHandle,
    /// Address bar: what the user typed last, and the completed value Maev just put in (its Change is skipped).
    addr_typed: String,
    addr_fill: Option<String>,
    /// The ⌃⌥ prompt bar is open: Maev's tools act on the tab you're looking at.
    panel: bool,
    float: Option<WindowHandle<bar::Bar>>,
    /// When the bar last closed: ⌃⌥ may reach both the bar and the app monitor, and must not reopen it.
    bar_shut: Option<Instant>,
    drive_tab: Option<web::Tab>,
    /// The agent tab's last address: its tab appears only when the agent goes somewhere new.
    agent_url: String,
    /// Step count when last drawn, to follow new steps.
    seen_steps: usize,
    /// Bencho blocks: the animation clock and each block's motion state.
    clock: blocks::Clock,
    toasts: blocks::Toasts,
    slide: blocks::Slide,
    /// The approval the slide belongs to; a new one resets it.
    slide_for: String,
    toggle: blocks::Toggle,
    roll_timer: blocks::Roll,
    roll_ctx: blocks::Roll,
    ctx_shown: f32,
    player: blocks::Player,
    /// A small picture of the agent's tab right after each browse step: (task id, step index).
    shots: HashMap<(usize, usize), Arc<gpui_kit::RenderImage>>,
    /// The agent's page after its latest step, for the chat's popup.
    last_shot: Option<Arc<gpui_kit::RenderImage>>,
    /// The page each task's agent was last on, for its sidebar tab.
    task_site: HashMap<usize, PageInfo>,
    /// Per task id: (was running, step count, had an approval) when last checked.
    prev: HashMap<usize, (bool, usize, bool)>,
    last_sec: u64,
    /// The app's one motion system, and which page is showing (a change plays the page entrance).
    motion: motion::Motion,
    page_key: String,
    /// Files dropped into the chat, sent with the next message.
    files: Vec<std::path::PathBuf>,
    /// Split view: the tabs shown side by side, left to right (empty: just the open tab). Always holds `active`.
    split: Vec<usize>,
    /// While a tab is dragged over the page: the column it would land in.
    split_hint: Option<usize>,
    /// Last update::STATE drawn.
    update_seen: u8,
    /// Seconds since the last frame (from the animation clock).
    dt: f32,
    /// Characters of each streamed text step shown so far, so text glides in rather than jumping.
    reveal: HashMap<(usize, usize), f32>,
    /// When a step appeared or was opened, for its entrance.
    born: HashMap<(usize, usize), Instant>,
    opened: HashMap<(usize, usize), Instant>,
}

/// Models in the picker: name, the CLI's name for it, made by OpenAI, can run now.
const MODELS: [(&str, &str, bool, bool); 4] = [
    ("Claude Opus", "opus", false, true), ("Claude Sonnet", "sonnet", false, true), ("Claude Haiku", "haiku", false, true),
    ("ChatGPT", "", true, false), // shortcut: needs a Codex runner; listed so the choice is visible
];
const EFFORTS: [(&str, &str); 4] = [("Low", "low"), ("Medium", "medium"), ("High", "high"), ("Max", "max")];

const SECTIONS: [(&str, &str); 5] = [("General", "sliders-horizontal"), ("History", "clock"), ("Downloads", "download"), ("Privacy", "lock"), ("Vault", "key-round")];
/// The Vault section of Settings; opens only after Touch ID.
const VAULT: usize = 4;
const ENGINES: [(&str, &str); 4] = [
    ("Google", "https://www.google.com/search?q="), ("DuckDuckGo", "https://duckduckgo.com/?q="),
    ("Bing", "https://www.bing.com/search?q="), ("Brave", "https://search.brave.com/search?q="),
];

/// Small settings, one file each in Maev's support folder.
fn pref_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/Maev").join(name)
}
fn pref(name: &str) -> String { std::fs::read_to_string(pref_path(name)).unwrap_or_default() }
fn set_pref(name: &str, v: &str) { let _ = std::fs::write(pref_path(name), v); }

fn download_dir() -> std::path::PathBuf {
    let p = pref("downloads");
    if p.trim().is_empty() { std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Downloads") } else { p.trim().into() }
}

/// `name.ext`, or `name (1).ext` and up if that file already exists.
fn unique_path(p: &std::path::Path) -> std::path::PathBuf {
    if !p.exists() { return p.into(); }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..).map(|n| p.with_file_name(format!("{stem} ({n}){ext}"))).find(|c| !c.exists()).unwrap()
}

fn now_secs() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// History file: one visit per line, `time<TAB>url<TAB>title<TAB>favicon`.
/// History is an append-only log: a later line for the same (time, url) replaces the earlier one
/// (a title or icon that arrived after the visit). Compacted on load when it has grown with such lines.
/// History older than this is dropped at launch (on top of the 5000-visit cap).
const HISTORY_DAYS: u64 = 30;

fn load_history() -> Vec<Visit> {
    let (mut out, lines) = parse_history(&pref("history"));
    let cutoff = now_secs().saturating_sub(HISTORY_DAYS * 86_400);
    out.retain(|v| v.time >= cutoff);
    if lines > out.len() { save_history(&out); }
    out
}
fn parse_history(text: &str) -> (Vec<Visit>, usize) {
    let mut out: Vec<Visit> = vec![];
    let mut at: HashMap<(u64, String), usize> = HashMap::new();
    let mut lines = 0;
    for l in text.lines() {
        let mut f = l.splitn(4, '\t');
        let Some(time) = f.next().and_then(|t| t.parse().ok()) else { continue };
        let Some(url) = f.next() else { continue };
        lines += 1;
        let v = Visit { time, url: url.into(), title: f.next().unwrap_or("").into(), icon: f.next().unwrap_or("").into() };
        match at.get(&(time, v.url.clone())) { Some(&i) => out[i] = v, None => { at.insert((time, v.url.clone()), out.len()); out.push(v); } }
    }
    (out, lines)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn history_log() {
    // An old file without a trailing newline, then two appends: a later title for visit 1, and a new visit.
    let mut text = "1\thttps://a.com\t\t\n2\thttps://b.com\tB\t".to_string();
    for v in [Visit { time: 1, url: "https://a.com".into(), title: "A".into(), icon: "i".into() }, Visit { time: 3, url: "https://c.com".into(), title: "C".into(), icon: String::new() }] {
        text += &format!("\n{}", visit_line(&v));
    }
    let (h, lines) = parse_history(&text);
    assert_eq!(lines, 4);
    assert_eq!(h.iter().map(|v| (v.time, v.title.as_str())).collect::<Vec<_>>(), [(1, "A"), (2, "B"), (3, "C")]);
    assert_eq!(h[0].icon, "i");
}
fn visit_line(v: &Visit) -> String { format!("{}\t{}\t{}\t{}", v.time, v.url, v.title.replace(['\t', '\n'], " "), v.icon) }
fn save_history(h: &[Visit]) {
    set_pref("history", &h.iter().map(visit_line).collect::<Vec<_>>().join("\n"));
}
/// Adds visits (new, or a newer title/icon for one) to the end of the log: a few bytes, not the whole file.
fn append_history<'a>(vs: impl Iterator<Item = &'a Visit>) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(pref_path("history")) {
        for v in vs { let _ = write!(f, "\n{}", visit_line(v)); }
    }
}

fn ago(t: u64) -> String {
    match now_secs().saturating_sub(t) {
        d if d < 60 => "Just now".into(),
        d if d < 3600 => format!("{}m ago", d / 60),
        d if d < 86400 => format!("{}h ago", d / 3600),
        d => format!("{}d ago", d / 86400),
    }
}

fn fmt_size(b: i64) -> String {
    let b = b.max(0) as f64;
    if b < 1e3 { format!("{b} B") } else if b < 1e6 { format!("{:.0} KB", b / 1e3) } else if b < 1e9 { format!("{:.1} MB", b / 1e6) } else { format!("{:.2} GB", b / 1e9) }
}

fn domain(url: &str) -> &str { url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("").trim_start_matches("www.") }

#[cfg(test)]
#[::core::prelude::v1::test]
fn history_helpers() {
    assert_eq!(domain("https://www.github.com/a/b"), "github.com");
    assert_eq!(fmt_size(1_500_000), "1.5 MB");
    let dir = std::env::temp_dir().join(format!("maev-test-{}", now_secs()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "").unwrap();
    assert_eq!(unique_path(&dir.join("a.txt")), dir.join("a (1).txt"));
    assert_eq!(unique_path(&dir.join("b.txt")), dir.join("b.txt"));
}

fn query_encode(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        b' ' => "+".into(),
        _ => format!("%{b:02X}"),
    }).collect()
}

impl Maev {
    fn new(window: &mut Window, cx: &mut Context<Self>, url: Option<String>) -> Self {
        let home = url.is_none();
        // The red close button puts Maev's window away (macOS's close animation) instead of destroying its only window (which left a running app the Dock
        // couldn't reopen). Tabs survive; a Dock click shows it again. ⌘Q still quits.
        window.on_window_should_close(cx, |window, _| { native::put_away(window); false });
        // Pages paint themselves; the chrome follows their state (address, title, loading) every 33 ms.
        // shortcut: polling, not KVO; a few property reads per tab per tick.
        let pump = cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(33)).await;
            // This window, not update_in's "window Maev last drew in": the bar draws Maev's state too, and pages
            // created or sized against the bar's window went into the bar.
            if !matches!(cx.update(|window, cx| this.update(cx, |v, cx| v.poll_frame(window, cx))), Ok(Ok(()))) { break; }
        });
        let vs = window.viewport_size();
        VIEW.set(((f32::from(vs.width) - SIDEBAR - INSET) as i32, (f32::from(vs.height) - TOOLBAR - INSET) as i32, window.scale_factor()));
        let wr = native::install_glass(window, ui::dark()) as f32;
        eprintln!("window corner radius {wr}");
        CARD_R.set((wr - INSET).max(4.));
        WIN_R.set(wr);
        WIN_R0.set(wr);
        gpui_kit::component::Theme::change(if ui::dark() { gpui_kit::component::ThemeMode::Dark } else { gpui_kit::component::ThemeMode::Light }, Some(window), cx);
        let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Ask Maev anything, @ for context"));
        let addr = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search or type a URL"));
        use gpui_kit::component::input::InputEvent as Ev;
        let sub = cx.subscribe_in(&input, window, |v: &mut Self, input, ev: &Ev, window, cx| match ev {
            // A page may hold first responder; gpui needs it to receive keys.
            Ev::Focus => native::take_keys(native::content_view(window)),
            Ev::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_string();
                if text.is_empty() {} else if v.ask { v.start_task(&text, window, cx); } else { v.navigate(&text, window, cx); }
            }
            Ev::Change { .. } if !v.ask => v.fill_in(input, window, cx),
            _ => {}
        });
        let addr_sub = cx.subscribe_in(&addr, window, |v: &mut Self, addr, ev: &Ev, window, cx| match ev {
            Ev::Focus => native::take_keys(native::content_view(window)),
            Ev::PressEnter { .. } => {
                let text = addr.read(cx).value().trim().to_string();
                if !text.is_empty() { v.navigate(&text, window, cx); }
                if v.top_tabs { window.blur(cx); }
            }
            Ev::Change { .. } => v.fill_in(addr, window, cx),
            _ => {}
        });
        let find = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Find in page"));
        let find_sub = cx.subscribe_in(&find, window, |v: &mut Self, f, ev: &Ev, window, _cx| {
            let text = f.read(_cx).value().to_string();
            match ev {
                Ev::Focus => native::take_keys(native::content_view(window)),
                Ev::Change => if let Some(b) = v.page_browser() { b.find(&text, false) },
                Ev::PressEnter { shift, .. } => if let Some(b) = v.page_browser() { b.find(&text, *shift) },
                _ => {}
            }
        });
        let hist_q = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search history"));
        let hist_sub = cx.subscribe_in(&hist_q, window, |_: &mut Self, _, ev: &Ev, window, cx| match ev {
            Ev::Focus => native::take_keys(native::content_view(window)),
            Ev::Change { .. } => cx.notify(),
            _ => {}
        });
        let mut vsubs = vec![];
        let vin: Vec<_> = [("https://site.com", false), ("Username or email", false), ("Password", true), ("Recovery passphrase, 12+ characters", true), ("Passphrase again", true)]
            .into_iter().map(|(ph, masked)| {
                let i = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder(ph).masked(masked));
                vsubs.push(cx.subscribe_in(&i, window, |_: &mut Self, _, ev: &Ev, window, cx| match ev {
                    Ev::Focus => native::take_keys(native::content_view(window)),
                    Ev::Change { .. } => cx.notify(),
                    _ => {}
                }));
                i
            }).collect();
        let reply = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Reply, @ for context"));
        let reply_sub = cx.subscribe_in(&reply, window, |v: &mut Self, r, ev: &Ev, window, cx| match ev {
            Ev::Focus => native::take_keys(native::content_view(window)),
            Ev::PressEnter { .. } => {
                let text = r.read(cx).value().trim().to_string();
                let Some(i) = v.task_here().or(v.panel.then_some(0)) else { return };
                let t = v.tasks[i].clone();
                if text.is_empty() || t.state().running { return; }
                t.send_files(&text, &v.page_context(i), &std::mem::take(&mut v.files));
                r.update(cx, |r, cx| r.set_value("", window, cx));
            }
            _ => {}
        });
        // Agent CLIs are children of Maev: end them with it.
        let quit = cx.on_app_quit(|v: &mut Self, _| { web::save_cookies(); for t in &v.tasks { t.close(); } async {} });
        if home { input.update(cx, |i, cx| i.focus(window, cx)); }
        Self::fetch_pinned(cx);
        let mut this = Self { tabs: vec![None], active: 0, favicons: vec![None; PINNED.len()], icons: HashMap::new(),
            focus: cx.focus_handle(), anim: None, ask: false, input, addr, find, finding: false, _subs: { let mut s = vec![sub, addr_sub, find_sub, hist_sub, reply_sub, quit]; s.extend(vsubs); s }, _pump: pump,
            settings: None, engine: ENGINES.iter().position(|e| e.0 == pref("search").trim()).unwrap_or(0),
            restore: pref("restore").trim() != "0", login: pref("login").trim() != "0", top_tabs: pref("top_tabs").trim() == "1", session: String::new(),
            history: load_history(), addr_typed: String::new(), addr_fill: None, panel: false, float: None, bar_shut: None, drive_tab: None, agent_url: String::new(), seen: HashMap::new(), hist_q, cleared: [false; 3],
            tasks: runner::load_all(pref("ask_first").trim() != "0"), tab_task: vec![None], asleep: vec![None], used: vec![now_secs()], closed: Vec::new(), save_offer: None, vault_has: None, swept: 0, chat: None, live: 0, live_at: (16., 16.), live_drag: None, ask_first: pref("ask_first").trim() != "0", reply,
            open_steps: Default::default(), steps_scroll: ScrollHandle::new(), seen_steps: 0,
            clock: Default::default(), toasts: Default::default(), slide: Default::default(), slide_for: String::new(),
            toggle: blocks::Toggle::new(pref("ask_first").trim() != "0"), roll_timer: Default::default(), roll_ctx: Default::default(), ctx_shown: 0.,
            player: Default::default(), shots: HashMap::new(), task_site: HashMap::new(), last_shot: None, prev: HashMap::new(), last_sec: 0, creating: false, del_ask: None, last_chat: 0, menu: 0, menu_shut: None, dl_open: false, hist_page: 0, pins: serde_json::from_str(&pref("pins")).unwrap_or_default(), top: ((usize::MAX, (0, 0)), vec![]), vault_state: 0, vault_items: vec![], vault_msg: None, vault_made: false, is_default: Default::default(), vin,
            model: MODELS.iter().position(|m| m.1 == pref("model").trim()).unwrap_or(1),
            effort: EFFORTS.iter().position(|e| e.1 == pref("effort").trim()).unwrap_or(2), motion: Default::default(), page_key: String::new(), files: vec![], split: vec![], split_hint: None, update_seen: 0,
            dt: 0., reveal: HashMap::new(), born: HashMap::new(), opened: HashMap::new() };
        runner::set_pick(MODELS[this.model].1, EFFORTS[this.effort].1);
        if std::env::var_os("MAEV_AGENT_TEST").is_some() { runner::test_server(); }
        // MAEV_OPEN_TEST="url url ...": opens each as a new tab, 2 s apart (memory and crash tests).
        if let Ok(list) = std::env::var("MAEV_OPEN_TEST") {
            cx.spawn(async move |_, cx| {
                for u in list.split_whitespace().map(String::from).collect::<Vec<_>>() {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    POPUPS.with_borrow_mut(|p| p.push(u));
                    DIRTY.set(true);
                }
            }).detach();
        }
        if let Some(url) = url { this.open_url(&url, window, cx); }
        else if this.restore {
            // Session file: active tab index, then one URL per line.
            // Restored tabs start asleep (no web page); only the active one loads now, the rest when opened.
            let saved = pref("session");
            let mut lines = saved.lines();
            let active = lines.next().and_then(|l| l.parse().ok()).unwrap_or(0);
            for (i, u) in lines.filter(|u| u.starts_with("http")).enumerate() {
                if i > 0 { this.new_tab(window, cx); }
                this.asleep[this.active] = Some(PageInfo { url: u.to_string(), title: domain(u).to_string(), ..Default::default() });
            }
            this.activate(active.min(this.tabs.len() - 1), window, cx);
        }
        this
    }

    /// Pinned sites' favicons for the current theme, fetched off the main thread.
    fn fetch_pinned(cx: &mut Context<Self>) {
        let dark = ui::dark();
        let fetch = cx.background_executor().spawn(async move {
            PINNED.iter().map(|(_, light, dark_icon)| {
                let bytes = ureq::get(if dark { *dark_icon } else { *light }).call().ok()?.body_mut().read_to_vec().ok()?;
                Some(Arc::new(gpui_kit::Image::from_bytes(ImageFormat::Png, bytes)))
            }).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let icons = fetch.await;
            this.update(cx, |v, cx| { v.favicons = icons; cx.notify(); }).ok();
        }).detach();
    }

    fn cur(&self) -> Option<&web::Tab> { self.tabs.get(self.active)?.as_ref() }
    fn home(&self) -> bool { self.cur().is_none() && self.chat.is_none() && self.agent_tab().is_none() }
    fn task_here(&self) -> Option<usize> { self.chat }
    /// The agent whose working page the active tab shows.
    fn agent_tab(&self) -> Option<usize> { self.tab_task.get(self.active).copied().flatten() }

    /// Opens an agent's chat in the page area.
    fn open_task(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.chat = Some(i);
        self.last_chat = i;
        self.settings = None;
        self.sync_size(window);
        self.reply.update(cx, |r, cx| r.focus(window, cx));
        cx.notify();
    }
    fn info(&self, b: Option<&web::Tab>) -> PageInfo {
        b.and_then(|b| PAGES.with_borrow(|p| p.get(&b.identifier()).cloned())).unwrap_or_default()
    }

    /// Loads a URL in the active tab, creating its web page on first use.
    fn open_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.chat = None;
        if let Some(t) = self.tab_task.get_mut(self.active) { *t = None; }
        match self.cur() {
            Some(b) => b.load_url(url),
            None => self.tabs[self.active] = Some(web::new_tab(url, native::content_view(window))),
        }
        self.addr.update(cx, |a, cx| a.set_value(url.to_string(), window, cx));
        window.focus(&self.focus, cx);
        self.sync_size(window);
        if let Some(b) = self.page_browser() { b.focus(); }
        cx.notify();
    }

    fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() { return; }
        if !self.split.contains(&i) { self.split.clear(); } // opening a tab outside the split ends it
        let now = now_secs();
        if let Some(u) = self.used.get_mut(self.active) { *u = now; } // the tab you leave was in use until now
        self.used[i] = now;
        self.active = i;
        self.chat = None;
        self.settings = None;
        self.finding = false;
        if let Some(p) = self.asleep[i].take() { return self.open_url(&p.url, window, cx); } // wake: a fresh page
        DIRTY.set(true); // re-save the session with the new active tab
        let url = self.info(self.cur()).url;
        self.addr.update(cx, |a, cx| a.set_value(url, window, cx));
        self.sync_size(window);
        match self.page_browser() {
            Some(b) => { window.focus(&self.focus, cx); b.focus(); }
            None if self.agent_tab().is_some() => window.focus(&self.focus, cx),
            None => self.input.update(cx, |i, cx| { i.set_value("", window, cx); i.focus(window, cx); }),
        }
        cx.notify();
    }

    fn set_dark(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        ui::set_dark(dark);
        ui::save_theme();
        // Pages follow the app's appearance (prefers-color-scheme).
        native::set_theme(window, dark);
        // Sites like Google choose colours server-side at load, so reload to pick up the new scheme.
        for b in self.tabs.iter().flatten() { b.reload(); }
        gpui_kit::component::Theme::change(if dark { gpui_kit::component::ThemeMode::Dark } else { gpui_kit::component::ThemeMode::Light }, Some(window), cx);
        self.icons.clear(); // SVG favicons resolve per theme; refetch
        Self::fetch_pinned(cx);
        DIRTY.set(true);
        cx.notify();
    }

    /// Puts tabs you haven't looked at for 30 minutes (and that aren't playing sound, on a call or holding text you typed) to sleep: their page closes and frees its memory;
    /// the sidebar keeps the title and icon, and opening the tab loads it again. Checked once a minute.
    fn sweep_tabs(&mut self) {
        // Long enough that background apps (mail, chat) keep working while you're around; memory pressure sleeps tabs sooner.
        const IDLE: u64 = 30 * 60;
        let now = now_secs();
        if now < self.swept + 10 { return; }
        // Under memory pressure (checked every 10 s) the least recently used tab sleeps, one per check, like Safari.
        let tight = native::memory_pressure();
        if !tight && now < self.swept + 60 { return; }
        self.swept = now;
        // Closing a page cancels its downloads: wait until none is running.
        if DOWNLOADS.with_borrow(|d| d.iter().any(|d| !d.done && !d.canceled)) { return; }
        let awake: Vec<usize> = (0..self.tabs.len()).filter(|&i| i != self.active && self.tab_task[i].is_none() && self.tabs[i].is_some()
                                                       && !self.info(self.tabs[i].as_ref()).audible
                                                       // Sleeping reloads the page later: typed text would be lost.
                                                       && !self.info(self.tabs[i].as_ref()).edited
                                                       && !self.tabs[i].as_ref().is_some_and(|t| t.capturing() || t.private())).collect(); // a private page can't be reloaded later
        let mut pick: Vec<usize> = if tight { awake } else { awake.into_iter().filter(|&i| now.saturating_sub(self.used[i]) >= IDLE).collect() };
        pick.sort_by_key(|&i| self.used[i]);
        for i in pick {
            let Some(b) = self.tabs[i].take() else { continue };
            let mut info = self.info(Some(&b));
            if !info.url.starts_with("http") { self.tabs[i] = Some(b); continue; }
            info.loading = false;
            PAGES.with_borrow_mut(|p| p.remove(&b.identifier()));
            b.close();
            self.asleep[i] = Some(info);
            if tight { break; }
        }
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        sound::play(sound::Cue::Open);
        self.tabs.push(None);
        self.tab_task.push(None);
        self.asleep.push(None);
        self.used.push(now_secs());
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        sound::play(sound::Cue::Close);
        if i >= self.tabs.len() { return; }
        self.tab_task.remove(i);
        self.asleep.remove(i);
        self.used.remove(i);
        let private = self.tabs.get(i).cloned().flatten().is_some_and(|t| t.private());
        if let Some(u) = self.tab_url(i).filter(|_| !private) { self.closed.push(u); if self.closed.len() > 20 { self.closed.remove(0); } }
        if let Some(b) = self.tabs.remove(i) {
            PAGES.with_borrow_mut(|p| p.remove(&b.identifier()));
            b.close();
        }
        self.split.retain(|&k| k != i);
        for k in &mut self.split { if *k > i { *k -= 1; } }
        if self.split.len() < 2 { self.split.clear(); }
        if self.tabs.is_empty() { self.tabs.push(None); self.tab_task.push(None); self.asleep.push(None); self.used.push(now_secs()); }
        if self.active > i || self.active >= self.tabs.len() { self.active = self.active.saturating_sub(1); }
        self.activate(self.active, window, cx);
    }

    /// Moves tab `from` to `to`, keeping every per-tab list and the open tab in step.
    fn move_tab(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        if from == to || from >= n || to >= n { return; }
        fn mv<T>(v: &mut Vec<T>, from: usize, to: usize) { let x = v.remove(from); v.insert(to, x); }
        mv(&mut self.tabs, from, to);
        mv(&mut self.tab_task, from, to);
        mv(&mut self.asleep, from, to);
        mv(&mut self.used, from, to);
        let remap = |a: usize| if a == from { to } else if from < a && a <= to { a - 1 } else if to <= a && a < from { a + 1 } else { a };
        self.active = remap(self.active);
        for k in &mut self.split { *k = remap(*k); }
        DIRTY.set(true); // re-save the session in the new order
        self.sync_size(window);
        cx.notify();
    }

    /// The page columns left to right: tab indices, with None where a dragged tab would land.
    fn columns(&self) -> Vec<Option<usize>> {
        let mut c: Vec<Option<usize>> = if self.split.len() > 1 { self.split.iter().map(|&i| Some(i)).collect() } else { vec![Some(self.active)] };
        if let Some(at) = self.split_hint { c.insert(at.min(c.len()), None); }
        c
    }

    /// Where tab `j`, dragged to (x, y) over a w×h page area, would land: before or after the page under the pointer.
    fn split_slot(&self, j: usize, x: f32, y: f32, w: f32, h: f32) -> Option<usize> {
        let base = if self.split.len() > 1 { self.split.clone() } else { vec![self.active] };
        let n = base.iter().filter(|&&i| i != j).count();
        // Room check: past this, pages get too small to work in.
        if n == 0 || self.tabs.get(self.active).is_none_or(|t| t.is_none()) || grid_score(n + 1, w, h) < 300. { return None; }
        let cells = grid(n, w, h);
        let near = |c: &(f32, f32, f32, f32)| (x - (c.0 + c.2 / 2.)).abs() / c.2 + (y - (c.1 + c.3 / 2.)).abs() / c.3;
        let k = (0..n).min_by(|&a, &b| near(&cells[a]).total_cmp(&near(&cells[b])))?;
        Some(k + (x > cells[k].0 + cells[k].2 / 2.) as usize)
    }

    /// A tab dropped on the page: it joins the split view at the hinted column (or moves there if it's already in).
    fn split_drop(&mut self, j: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.split_hint.take() else { return };
        if j >= self.tabs.len() { return; }
        // A sleeping tab wakes up; a start-page tab has no page to show.
        if self.tabs[j].is_none() {
            let Some(p) = self.asleep[j].take() else { self.sync_size(window); return cx.notify() };
            self.tabs[j] = Some(web::new_tab(&p.url, native::content_view(window)));
        }
        let mut s = if self.split.len() > 1 { self.split.clone() } else { vec![self.active] };
        s.retain(|&i| i != j);
        s.insert(at.min(s.len()), j);
        self.split = s;
        self.activate(j, window, cx);
    }

    /// Dropped files: attached to the next message in an agent chat or on the start page's Ask, otherwise opened as tabs.
    fn drop_files(&mut self, paths: &[std::path::PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.task_here().is_some() || (self.home() && self.ask) {
            for p in paths { if !self.files.contains(p) { self.files.push(p.clone()); } }
            return cx.notify();
        }
        for (n, p) in paths.iter().enumerate() {
            let Some(url) = web::file_url(p) else { continue };
            if n > 0 || !self.home() { self.new_tab(window, cx); }
            self.open_url(&url, window, cx);
        }
    }

    /// Chips for the files waiting to go with the next message; × takes one off.
    fn attached(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.files.is_empty() { return None; }
        Some(div().w_full().max_w(px(760.)).flex().flex_wrap().gap_2().px_2().children(self.files.iter().enumerate().map(|(n, f)| {
            let name = f.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            div().id(("file", n)).flex().items_center().gap_1p5().pl_3().pr_1().h(px(28.)).rounded(px(ui::R_SM)).bg(ui::card()).border_1().border_color(ui::hairline())
                .text_sm().text_color(ui::text())
                .child(gpui_kit::component::Icon::empty().path("icons/file.svg").size_3p5().text_color(ui::muted()))
                .child(div().max_w(px(220.)).truncate().child(name))
                .child(div().id(("unfile", n)).square(20.).cursor_pointer().hover(|d| d.bg(ui::hover()))
                    .child(gpui_kit::component::Icon::empty().path("icons/x.svg").size_3().text_color(ui::muted()))
                    .on_click(cx.listener(move |v, _, _, cx| { if n < v.files.len() { v.files.remove(n); } cx.notify(); })))
        })))
    }

    /// A tab's address, awake or asleep; None for a start-page tab.
    fn tab_url(&self, i: usize) -> Option<String> {
        let live = self.tabs.get(i).map(|t| self.info(t.as_ref()).url).filter(|u| !u.is_empty());
        live.or_else(|| self.asleep.get(i).cloned().flatten().map(|p| p.url))
    }

    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(u) = self.closed.pop() else { return };
        if !self.home() { self.new_tab(window, cx); }
        self.open_url(&u, window, cx);
    }

    fn toggle_mute(&mut self, i: usize) {
        let Some(Some(b)) = self.tabs.get(i) else { return };
        let on = !self.info(Some(b)).muted;
        b.set_muted(on);
        page(b.identifier(), |p| p.muted = on);
    }

    /// Opens a link as a sleeping tab at the end: it loads when you open it.
    fn background_tab(&mut self, url: String) {
        self.tabs.push(None);
        self.tab_task.push(None);
        self.used.push(now_secs());
        self.asleep.push(Some(PageInfo { title: domain(&url).to_string(), url, ..Default::default() }));
        DIRTY.set(true);
    }

    fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        for j in (0..self.tabs.len()).rev() { if j != keep { self.close_tab(j, window, cx); } } // high to low, so lower indices stay put
    }

    /// Right-click on a tab: a native menu, so it draws above the pages. It runs its own event loop,
    /// so it opens from the main queue, outside gpui's event handling; the choice comes back through the pump.
    fn open_tab_menu(&self, i: usize, at: Point<Pixels>, window: &Window) {
        let url = self.tab_url(i).is_some();
        let sound = self.tabs.get(i).cloned().flatten().map(|b| self.info(Some(&b))).filter(|p| p.audible || p.muted);
        let mut items: Vec<&'static str> = vec![];
        if url { items.extend(["Duplicate", "Copy link", "Reader mode"]); }
        if let Some(p) = sound { items.push(if p.muted { "Unmute tab" } else { "Mute tab" }); }
        if self.tabs.len() > 1 { items.push("Close other tabs"); }
        items.push("Close tab");
        let view = native::content_view(window) as usize;
        let (x, y) = (f32::from(at.x) as f64, f32::from(at.y) as f64);
        dispatch2::DispatchQueue::main().exec_async(move || {
            if let Some(k) = native::popup_menu(view as *mut _, &items, x, y) { TAB_PICK.set(Some((i, items[k]))); DIRTY.set(true); }
        });
    }

    fn tab_action(&mut self, i: usize, act: &str, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() { return; }
        match act {
            "Duplicate" => if let Some(u) = self.tab_url(i) {
                if self.tabs[i].as_ref().is_some_and(|t| t.private()) { self.new_private(&u, true, window, cx); }
                else { self.new_tab(window, cx); self.open_url(&u, window, cx); }
            },
            "Copy link" => if let Some(u) = self.tab_url(i) {
                cx.write_to_clipboard(ClipboardItem::new_string(u));
                self.toasts.push("check", "Link copied".into(), String::new(), None);
            },
            "Mute tab" | "Unmute tab" => self.toggle_mute(i),
            "Reader mode" => if let Some(b) = self.tabs[i].clone() { self.activate(i, window, cx); b.reader() },
            "Close other tabs" => self.close_others(i, window, cx),
            "Close tab" => self.close_tab(i, window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// The toolbar's sign-in button: Touch ID, then the site's login from the vault into the page.
    /// Several logins for the site: a menu to pick one.
    fn sign_in(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.page_browser() else { return };
        let Some(origin) = vault::origin_of(&self.info(Some(&b)).url) else { return };
        let (id, view) = (b.identifier(), native::content_view(window) as usize);
        let (x, y) = (f32::from(at.x) as f64, f32::from(at.y) as f64 + 18.);
        let o = origin.clone();
        let task = cx.background_executor().spawn(async move {
            vault::touch_id(&format!("sign in on {o}")).map_err(|e| format!("Not unlocked: {e}"))?;
            Ok::<_, String>((vault::entries()?, vault::for_site(&o)?))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |v, cx| {
                match r {
                    Err(e) => { vault::log("user", "", &origin, &e); v.toasts.push("key-round", "Not signed in".into(), e, None); }
                    Ok((all, mut here)) => {
                        v.vault_has = Some(all.into_iter().map(|x| (x.1, x.2)).collect());
                        match here.len() {
                            0 => v.toasts.push("key-round", format!("Nothing saved for {}", domain(&origin)), "Add it in Settings → Vault".into(), None),
                            1 => v.fill_login(id, here.remove(0)),
                            _ => {
                                // The menu runs its own event loop: open it from the main queue, outside gpui's handling.
                                dispatch2::DispatchQueue::main().exec_async(move || {
                                    let names: Vec<String> = here.iter().map(|i| if i.user.is_empty() { i.name.clone() } else { i.user.clone() }).collect();
                                    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                                    if let Some(k) = native::popup_menu(view as *mut _, &refs, x, y) { LOGIN_PICK.set(Some((id, here.swap_remove(k)))); DIRTY.set(true); }
                                });
                            }
                        }
                    }
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// A private tab (⌘⇧N): its own cookies and storage, gone when Maev quits; no history, not restored.
    fn new_private(&mut self, url: &str, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(Some(web::new_tab_in(url, native::content_view(window), true)));
        self.tab_task.push(None);
        self.asleep.push(None);
        self.used.push(now_secs());
        if !show { self.sync_size(window); return cx.notify(); }
        self.activate(self.tabs.len() - 1, window, cx);
        if url == "about:blank" { self.addr.update(cx, |a, cx| { a.set_value("", window, cx); a.focus(window, cx); }); }
    }

    /// Saves the sign-in just offered to the vault, after Touch ID.
    fn save_login(&mut self, cx: &mut Context<Self>) {
        let Some((_, origin, user, pass, _)) = self.save_offer.take() else { return };
        let name = if user.is_empty() { domain(&origin).to_string() } else { format!("{} ({user})", domain(&origin)) };
        let task = cx.background_executor().spawn(async move {
            vault::touch_id(&format!("save your login for {origin}")).map_err(|e| format!("Not saved: {e}"))?;
            vault::put(&name, &origin, &user, pass, None, "user")?;
            vault::entries()
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |v, cx| {
                match r {
                    Ok(all) => { v.vault_has = Some(all.into_iter().map(|x| (x.1, x.2)).collect()); v.toasts.push("key-round", "Saved to vault".into(), String::new(), None); }
                    Err(e) => v.toasts.push("key-round", "Not saved".into(), e, None),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    fn fill_login(&mut self, id: i32, it: vault::Item) {
        let ok = web::fill_login(id, &it.origin, &it.user, &it.secret);
        vault::log("user", &it.name, &it.origin, if ok { "filled sign-in" } else { "page changed site, not filled" });
        if !ok { self.toasts.push("key-round", "Not filled".into(), "The page changed site".into(), None); }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = false;
        if let Some(b) = self.page_browser() { window.focus(&self.focus, cx); b.focus(); }
        cx.notify();
    }

    fn shortcut(&mut self, sc: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        let b = self.cur().cloned();
        match sc {
            Shortcut::NewTab => self.new_tab(window, cx),
            Shortcut::CloseTab => self.close_tab(self.active, window, cx),
            Shortcut::FocusAddress => { self.addr.update(cx, |a, cx| { a.focus(window, cx); a.select_all(window, cx); }); native::take_keys(native::content_view(window)); }
            Shortcut::Reload => if let Some(b) = b { b.reload() },
            Shortcut::Back => if let Some(b) = b { b.go_back() },
            Shortcut::Forward => if let Some(b) = b { b.go_forward() },
            Shortcut::Reopen => self.reopen(window, cx),
            Shortcut::Print => if let Some(b) = self.page_browser() { b.print() },
            Shortcut::Reader => if let Some(b) = self.page_browser() { b.reader() },
            Shortcut::HardReload => if let Some(b) = b { b.reload_fresh() },
            Shortcut::History => { self.settings = Some(1); window.focus(&self.focus, cx); self.sync_size(window); cx.notify(); }
            Shortcut::Pin => self.toggle_pin(cx),
            Shortcut::Private => self.new_private("about:blank", true, window, cx),
            Shortcut::Step(d) => { let n = self.tabs.len() as isize; self.activate((self.active as isize + d).rem_euclid(n) as usize, window, cx) }
            Shortcut::CopyUrl => {
                let url = self.info(b.as_ref()).url;
                if !url.is_empty() { cx.write_to_clipboard(ClipboardItem::new_string(url)); self.toasts.push("check", "Link copied".into(), String::new(), None); cx.notify(); }
            }
            Shortcut::Find => if self.page_browser().is_some() {
                self.finding = true;
                self.find.update(cx, |f, cx| { f.focus(window, cx); f.select_all(window, cx); });
                cx.notify();
            },
            Shortcut::Tab(n) => self.activate(if n == 8 { self.tabs.len() - 1 } else { n }, window, cx),
            Shortcut::Quit => cx.quit(),
            Shortcut::Panel => self.toggle_panel(window, cx),
            Shortcut::Zoom(d) => if let Some(b) = self.page_browser() { b.zoom(d); cx.notify(); },
        }
    }

    /// Start-page tiles as (url, favicon url): your 3 most visited sites of the last 30 days (most visits, then
    /// most recent), topped up with the pinned defaults while history is thin.
    fn top_sites(&self) -> Vec<(String, String)> {
        let since = now_secs().saturating_sub(30 * 86400);
        let mut by: HashMap<&str, (u32, u64, &str)> = HashMap::new();
        for v in self.history.iter().filter(|v| v.time >= since && v.url.starts_with("http")) {
            let e = by.entry(domain(&v.url)).or_insert((0, 0, ""));
            e.0 += 1;
            if v.time >= e.1 { e.1 = v.time; if !v.icon.is_empty() { e.2 = &v.icon; } }
        }
        let mut top: Vec<_> = by.into_iter().filter(|(d, _)| !d.is_empty()).collect();
        top.sort_by_key(|(_, s)| std::cmp::Reverse((s.0, s.1)));
        let mut out: Vec<(String, String)> = top.into_iter().take(3)
            .map(|(d, s)| (format!("https://{d}"), if s.2.is_empty() { format!("https://{d}/favicon.ico") } else { s.2.to_string() })).collect();
        for p in PINNED {
            if out.len() < 3 && !out.iter().any(|o| domain(&o.0) == domain(p.0)) { out.push((p.0.to_string(), String::new())); }
        }
        out
    }

    /// Fetches a tab favicon once; decoded off the main thread.
    fn fetch_icon(&mut self, url: String, cx: &mut Context<Self>) {
        if url.is_empty() || self.icons.contains_key(&url) { return; }
        self.icons.insert(url.clone(), None);
        let get = url.clone();
        let task = cx.background_executor().spawn(async move {
            icon_image(ureq::get(&get).call().ok()?.body_mut().read_to_vec().ok()?)
        });
        cx.spawn(async move |this, cx| {
            let img = task.await;
            this.update(cx, |v, cx| { v.icons.insert(url, img); cx.notify(); }).ok();
        }).detach();
    }

    /// The page you are looking at: the tab's own, or the agent's when this is the agent's tab.
    fn page_browser(&self) -> Option<web::Tab> {
        if self.chat.is_some() || self.settings.is_some() { return self.cur().cloned(); }
        self.cur().cloned().or_else(|| self.agent_tab().and_then(|_| web::agent_tab()))
    }

    /// Loads a URL, or a Google search for anything that doesn't look like one.
    fn navigate(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = if text.contains("://") { text.to_string() }
            else if !text.contains(' ') && text.contains('.') { format!("https://{text}") }
            else { format!("{}{}", ENGINES[self.engine].1, query_encode(text)) };
        self.open_url(&url, window, cx);
    }

    fn poll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sec = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let tick = sec != self.last_sec && self.tasks.iter().any(|t| t.state().running);
        self.last_sec = sec;
        if runner::DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed) || tick { self.watch_tasks(cx); cx.notify(); }
        for b in self.tabs.iter().flatten().chain(web::agent_tab().as_ref()) { b.poll(); }
        web::poll_downloads();
        let playing = self.tabs.iter().flatten().any(|b| { let p = self.info(Some(b)); p.audible && !p.muted });
        sound::DUCK.store(playing, std::sync::atomic::Ordering::Relaxed);
        if DL_STARTED.take() { self.open_downloads(window, cx); }
        // The bar is for web pages: settings, the vault, chat or the start page send it away.
        if let Some(h) = self.float.filter(|_| self.cur().is_none() || self.chat.is_some() || self.settings.is_some()) {
            let _ = h.update(cx, |b, w, cx| b.close(w, cx));
        }
        let u = update::STATE.load(std::sync::atomic::Ordering::Relaxed);
        if u != self.update_seen { self.update_seen = u; cx.notify(); }
        // Pages paint themselves, so redraw the chrome only when their state changed.
        // A drag that ended anywhere but the page leaves no drop hint behind.
        if self.split_hint.is_some() && !cx.has_active_drag() { self.split_hint = None; self.sync_size(window); cx.notify(); }
        if DIRTY.take() {
            // A click in a split column makes that page the open one (address bar, back, reload act on it).
            if let Some(id) = CLICKED.take() {
                // The page has the keyboard now: take gpui's focus off the address bar (or any field), so clicking
                // it again asks for the keys back (else typing there went into the page).
                window.focus(&self.focus, cx);
                self.finding = false; // clicking the page dismisses find
                let hit = self.split.iter().copied().find(|&j| self.tabs[j].as_ref().is_some_and(|b| b.identifier() == id));
                if let Some(j) = hit.filter(|&j| j != self.active) { self.activate(j, window, cx); }
            }
            let links = POPUPS.take();
            // A link from another app: come to the front (macOS no longer does it for us). Page popups: already in front.
            if !links.is_empty() { cx.activate(true); window.activate_window(); }
            for url in links { self.new_tab(window, cx); self.open_url(&url, window, cx); }
            for (u, bg) in PRIVATE_LINKS.take() { self.new_private(&u, !bg, window, cx); }
            if let Some((id, origin, user, pass)) = SAVE_OFFER.take() {
                let known = self.vault_has.as_ref().is_some_and(|h| h.iter().any(|(s, u)| vault::same_site(s, &origin) && *u == user));
                if vault::exists() && !known { self.save_offer = Some((id, origin, user, pass, Instant::now())); cx.notify(); }
            }
            if let Some((id, it)) = LOGIN_PICK.take() { self.fill_login(id, it); }
            if let Some((i, act)) = TAB_PICK.take() { self.tab_action(i, act, window, cx); }
            for url in BACKGROUND.take() { self.background_tab(url); cx.notify(); }
            if AGENT_TAB.take() {
                self.new_tab(window, cx);
                self.tabs[self.active] = Some(web::new_tab("about:blank", native::content_view(window)));
                self.drive_tab = self.cur().cloned();
                web::set_drive(self.drive_tab.clone());
                self.sync_size(window);
                cx.notify();
            }
            for sc in SHORTCUTS.take() { self.shortcut(sc, window, cx); }
            // Keep the address bar in step with the page, unless the user is typing in it.
            let url = self.info(self.page_browser().as_ref()).url;
            if !self.home() && !self.addr.read(cx).focus_handle(cx).is_focused(window) && self.addr.read(cx).value() != url {
                self.addr.update(cx, |a, cx| a.set_value(url, window, cx));
            }
            self.save_session();
            self.record_history();
            let wanted: Vec<String> = self.tabs.iter().map(|t| self.info(t.as_ref()).icon).collect();
            for u in wanted { self.fetch_icon(u, cx); }
            cx.notify();
        }
    }

    /// Logs each page a tab lands on, and keeps the latest visit's title and icon current.
    fn record_history(&mut self) {
        let pages: Vec<(i32, PageInfo)> = self.tabs.iter().flatten().filter(|b| !b.private()).map(|b| (b.identifier(), self.info(Some(b)))).collect();
        let mut changed: Vec<usize> = vec![];
        for (id, p) in pages {
            if !p.url.starts_with("http") { continue; }
            if self.seen.get(&id) != Some(&p.url) {
                self.seen.insert(id, p.url.clone());
                self.history.push(Visit { time: now_secs(), url: p.url, title: p.title, icon: p.icon });
                changed.push(self.history.len() - 1);
            } else if let Some(i) = (self.history.len().saturating_sub(50)..self.history.len()).rev().find(|&i| self.history[i].url == p.url) {
                let v = &mut self.history[i];
                if v.title != p.title || v.icon != p.icon { v.title = p.title; v.icon = p.icon; changed.push(i); }
            }
        }
        if !changed.is_empty() {
            let n = self.history.len();
            if n > 5000 { self.history.drain(..n - 5000); save_history(&self.history); }
            else { append_history(changed.iter().map(|&i| &self.history[i])); }
        }
    }

    /// Writes open tabs (start-page tabs skipped) for "reopen tabs from last time".
    fn save_session(&mut self) {
        let (mut urls, mut active) = (vec![], 0);
        for (i, t) in self.tabs.iter().enumerate() {
            if t.as_ref().is_some_and(|t| t.private()) { continue; }
            let u = match &self.asleep[i] { Some(p) if t.is_none() => p.url.clone(), _ => self.info(t.as_ref()).url };
            if u.starts_with("http") { if i <= self.active { active = urls.len(); } urls.push(u); }
        }
        let s = format!("{}\n{}", active.min(urls.len().saturating_sub(1)), urls.join("\n"));
        if s != self.session { set_pref("session", &s); self.session = s; }
    }

    /// Inline completion from history for a URL box (address bar, start page in Search mode).
    fn fill_in(&mut self, input: &Entity<gpui_kit::component::input::InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_string();
        if self.addr_fill.take().as_deref() == Some(text.as_str()) { return; }
        // Only on one more character typed at the end: backspace, paste and page loads don't complete.
        let typed = text.len() == self.addr_typed.len() + 1 && text.starts_with(&self.addr_typed);
        self.addr_typed = text.clone();
        if !typed { return; }
        let Some(full) = complete(&self.history, &text) else { return };
        self.addr_fill = Some(full.clone());
        let at = text.len()..full.len();
        input.update(cx, |a, cx| { a.set_value(full, window, cx); a.set_selected_range(at, cx); });
    }

    /// Where the page starts: below the toolbar, and the tab row when it's on.
    fn top(&self) -> f32 { if self.top_tabs { STRIP + if BAR.get() { TOOLBAR - INSET } else { 0. } } else { TOOLBAR } }

    fn sync_size(&self, window: &Window) {
        thread_local! { static SHOWN: RefCell<std::collections::HashSet<usize>> = RefCell::new(Default::default()); }
        let vs = window.viewport_size();
        // The page is a card inset in Maev's frame, all corners round with tabs on top, so the window and page read as one piece.
        // Tabs on top: the page is a deep-cornered card set into the bar's frame.
        let (gap, r) = (INSET, if self.top_tabs { 14. } else { CARD_R.get() - 1. });
        let lead = if self.top_tabs { INSET } else { 0. };
        let w = (f32::from(vs.width) - SIDE.get() - gap - lead) as i32;
        let h = (f32::from(vs.height) - self.top() - gap) as i32;
        let place = |view, x: f32, y: f32, w: f32, hh: f32, rr: f32, all: bool| native::set_frame(view, f32::from(vs.height) as f64,
            (SIDE.get() + lead + x) as f64, (self.top() + y) as f64, w as f64, hh as f64, rr as f64, all);
        // The open tab's page fills the area; in split view the tabs share it as a grid (see `grid`).
        let cols = self.columns();
        let cells = grid(cols.len(), w as f32, h as f32);
        let split = cols.len() > 1;
        let covered = self.settings.is_some() || self.task_here().is_some();
        for (i, b) in self.tabs.iter().enumerate() {
            let Some(b) = b else { continue };
            let k = cols.iter().position(|c| *c == Some(i)).filter(|_| !covered);
            native::set_hidden(b.view(), k.is_none());
            let id = b.identifier() as usize;
            let Some(k) = k else { SHOWN.with_borrow_mut(|s| s.remove(&id)); continue };
            let (x, y, cw, ch) = cells[k];
            // A page just coming into view lands in place (fading in from a blur); one already showing glides there.
            if SHOWN.with_borrow_mut(|s| s.insert(id)) {
                for (key, v) in [("px", x), ("py", y), ("pw", cw), ("ph", ch)] { self.motion.jump(key, id, v); }
                if split { native::reveal(b.view(), motion::PAGE as f64); }
            }
            let m = |key, v| self.motion.to(key, id, v, motion::SLIDE);
            let (ty, th) = (y, ch);
            let (x, y, cw, ch) = (m("px", x), m("py", y), m("pw", cw), m("ph", ch));
            // While the page slides up or down it keeps the size it last settled at (resizing every frame makes heavy pages
            // relayout and stutter), no taller than where it's going; it takes its new height once it lands.
            let ch = HELD.with_borrow_mut(|h| if (ty - y).abs() > 0.5 { h.get(&id).copied().unwrap_or(ch).min(th) } else { h.insert(id, ch); ch });
            if split { place(b.view(), x, y, cw, ch, 10., true) } else { place(b.view(), x, y, cw, ch, r, self.top_tabs) }
        }
        // The agent's tab comes into the window while you look at it, and otherwise waits in its own
        // invisible window, where it keeps running at full speed.
        let agent_here = self.agent_tab().is_some() && self.settings.is_none() && self.chat.is_none();
        web::place_agent(agent_here.then(|| native::content_view(window)));
        if let Some(a) = web::agent_tab().filter(|_| agent_here) { place(a.view(), 0., 0., w as f32, h as f32, r, self.top_tabs); }
        VIEW.set((w, h, window.scale_factor()));
    }
}

/// Decodes a favicon. ICO files are used only when they embed a PNG (most modern ones do).
fn icon_image(bytes: Vec<u8>) -> Option<Arc<gpui_kit::Image>> {
    const PNG: &[u8] = b"\x89PNG";
    let fmt = if bytes.starts_with(PNG) { ImageFormat::Png }
        else if bytes.starts_with(&[0xFF, 0xD8]) { ImageFormat::Jpeg }
        else if bytes.starts_with(b"GIF8") { ImageFormat::Gif }
        else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") { ImageFormat::Webp }
        else if bytes.starts_with(&[0, 0, 1, 0]) {
            let n = u16::from_le_bytes([*bytes.get(4)?, *bytes.get(5)?]) as usize;
            let png = (0..n).find_map(|k| {
                let e = bytes.get(6 + 16 * k..6 + 16 * k + 16)?;
                let len = u32::from_le_bytes(e[8..12].try_into().ok()?) as usize;
                let off = u32::from_le_bytes(e[12..16].try_into().ok()?) as usize;
                let data = bytes.get(off..off + len)?;
                data.starts_with(PNG).then(|| data.to_vec())
            })?;
            return Some(Arc::new(gpui_kit::Image::from_bytes(ImageFormat::Png, png)));
        }
        else if String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).contains("<svg") {
            let svg = svg_for_scheme(&String::from_utf8_lossy(&bytes), ui::dark());
            return Some(Arc::new(gpui_kit::Image::from_bytes(ImageFormat::Svg, svg.into_bytes())));
        }
        else { return None };
    Some(Arc::new(gpui_kit::Image::from_bytes(fmt, bytes)))
}

/// Resolves `@media (prefers-color-scheme: dark) {...}` for our theme. The SVG renderer ignores the
/// media condition, so light mode drops the block (else GitHub's icon renders white) and dark keeps its rules.
fn svg_for_scheme(svg: &str, dark: bool) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(i) = rest.find("@media") {
        let head_end = rest[i..].find('{').map(|j| i + j);
        let Some(open) = head_end.filter(|&o| rest[i..o].replace(' ', "").contains("prefers-color-scheme:dark")) else {
            out.push_str(&rest[..i + 6]);
            rest = &rest[i + 6..];
            continue;
        };
        out.push_str(&rest[..i]);
        // Skip to the brace that closes the @media block.
        let mut depth = 0;
        let mut end = rest.len();
        for (k, c) in rest[open..].char_indices() {
            match c { '{' => depth += 1, '}' => { depth -= 1; if depth == 0 { end = open + k + 1; break; } } _ => {} }
        }
        if dark { out.push_str(&rest[open + 1..end.saturating_sub(1)]); }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)] #[::core::prelude::v1::test]
fn svg_scheme_resolves_dark_media() {
    let s = "<svg><style>path{fill:#000}@media (prefers-color-scheme: dark){path{fill:#fff}}@media print{a{b:c}}</style></svg>";
    assert_eq!(svg_for_scheme(s, false), "<svg><style>path{fill:#000}@media print{a{b:c}}</style></svg>");
    assert_eq!(svg_for_scheme(s, true), "<svg><style>path{fill:#000}path{fill:#fff}@media print{a{b:c}}</style></svg>");
}

/// A small picture of the agent's tab now (BGRA, as gpui draws it).
fn agent_shot() -> Option<Arc<gpui_kit::RenderImage>> {
    let rgb = script::LAST_SHOT.lock().unwrap().clone()?;
    let bgra = image::RgbaImage::from_fn(rgb.width(), rgb.height(), |x, y| { let [r, g, b] = rgb.get_pixel(x, y).0; image::Rgba([b, g, r, 255]) });
    Some(Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(bgra)])))
}

/// Bencho's Rolling counter: each digit is a 0-9 strip slid behind a one-digit window.
fn rolled(roll: &blocks::Roll, text: &str, h: f32) -> Div {
    let n = text.chars().count();
    div().flex().items_center().h(px(h)).children(text.chars().enumerate().map(|(i, c)| {
        if !c.is_ascii_digit() { return div().child(c.to_string()); }
        div().h(px(h)).overflow_hidden().child(div().flex().flex_col().mt(px(-roll.at(n - 1 - i) * h))
            .children((0..=10).map(|d| div().h(px(h)).flex().items_center().child((d % 10).to_string()))))
    }))
}

// ---------- design tokens (dark first; brand blue) ----------
mod ui {
    use gpui_kit::*;
    use std::cell::Cell;
    pub const BLUE: u32 = 0x2F6BFF;
    thread_local! { static DARK: Cell<bool> = const { Cell::new(false) }; }
    pub fn dark() -> bool { DARK.get() }
    pub fn set_dark(d: bool) { DARK.set(d) }
    /// Saved theme choice, so it survives relaunch.
    fn theme_file() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/Maev/theme")
    }
    pub fn load_theme() { set_dark(std::fs::read_to_string(theme_file()).is_ok_and(|t| t.trim() == "dark")) }
    pub fn save_theme() { let _ = std::fs::write(theme_file(), if dark() { "dark" } else { "light" }); }
    fn pick(light: u32, dark_: u32) -> Rgba { rgb(if dark() { dark_ } else { light }) }
    fn pick_a(light: u32, dark_: u32) -> Rgba { rgba(if dark() { dark_ } else { light }) }
    pub fn text() -> Rgba { pick(0x17191F, 0xECECEE) }
    pub fn muted() -> Rgba { pick(0x6E7380, 0x9A9DA6) }
    /// Raised controls: tiles, active tab, prompt box.
    pub fn card() -> Rgba { pick(0xFFFFFF, 0x2C2D31) }
    /// Main content card: a soft grey so raised controls stand out on it.
    pub fn surface() -> Rgba { pick(0xF5F5F6, 0x1E1F22) }
    /// Wash over the glass behind the sidebar.
    pub fn wash() -> Rgba { pick_a(0xEDEEF0B3, 0x161719B3) }
    pub fn hairline() -> Rgba { pick_a(0x0F172A12, 0xFFFFFF14) }
    pub fn hover() -> Rgba { pick_a(0x0F172A0A, 0xFFFFFF0F) }
    pub fn hover_strong() -> Rgba { pick_a(0x0F172A0D, 0xFFFFFF14) }
    pub fn press() -> Rgba { pick_a(0x0F172A12, 0xFFFFFF1F) }
    pub fn disabled() -> Rgba { pick_a(0x6E738066, 0x9A9DA666) }
    pub fn tile_hover() -> Rgba { pick(0xFAFAFB, 0x333438) }
    /// Brand blue: live state, active toggles, the key that saves a login.
    pub fn accent() -> Rgba { rgb(BLUE) }
    pub fn accent_soft() -> Rgba { rgba(0x2F6BFF33) }
    pub fn on_accent() -> Rgba { rgb(0xFFFFFF) }
    /// Destructive actions and failed steps.
    pub fn danger() -> Rgba { rgb(0xE5484D) }

    // Corner radii: the only ones in the app. Inner radius = outer minus the padding between them.
    pub const R_XS: f32 = 6.; // small square buttons, segments
    pub const R_SM: f32 = 8.; // buttons, toolbar squares
    pub const R_MD: f32 = 10.; // rows, tiles, inputs
    pub const R_LG: f32 = 14.; // cards, menus, toasts
    pub const R_XL: f32 = 20.; // bubbles, the prompt bar

    /// A centred square of side `s` (icon buttons); small ones get the small radius.
    pub trait Square: Styled + Sized {
        fn square(self, s: f32) -> Self {
            self.size(px(s)).rounded(px(if s < 28. { R_XS } else { R_SM })).flex().items_center().justify_center()
        }
    }
    impl<E: Styled> Square for E {}
    thread_local! {
        static TAB_AT: std::cell::RefCell<Vec<Bounds<Pixels>>> = Default::default(); // top tabs' bounds, last layout
        static SLIDE: Cell<(Option<usize>, [f32; 4], [f32; 4], Option<std::time::Instant>)> = Cell::new((None, [0.; 4], [0.; 4], None));
    }

    /// Records where top tab `i` is laid out, so the open-tab shape can slide to it.
    pub fn tab_slot(i: usize) -> impl IntoElement {
        gpui::canvas(move |b, _, _| TAB_AT.with(|t| {
            let mut t = t.borrow_mut();
            if t.len() <= i { t.resize(i + 1, Bounds::default()); }
            t[i] = b;
        }), |_, _, _, _| ()).absolute().top_0().left_0().size_full()
    }

    /// The open top tab's shape, drawn behind the tab row: rounded top, sides that flare out into the
    /// card below, filled with the card colour and outlined with the card's top line as one path, so the
    /// lines join. When the open tab changes it slides from the old tab to the new one.
    pub fn tab_slider(active: Option<usize>) -> impl IntoElement {
        const R: f32 = 10.; // flare
        const T: f32 = 10.; // top corners
        // The card's top line (bevel's white at 18% / 90%) as it lands on surface(), made solid: a see-through
        // stroke doubles up where its segments overlap and reads brighter than the card's line.
        let line = rgb(if dark() { 0x47474A } else { 0xFEFEFE });
        gpui::canvas(|_, _, _| (), move |_, _, window, _| {
            let Some(i) = active else { SLIDE.set((None, [0.; 4], [0.; 4], None)); return };
            let Some(b) = TAB_AT.with(|t| t.borrow().get(i).copied()) else { return };
            let to = [f32::from(b.left()), f32::from(b.right()), f32::from(b.top()), f32::from(b.bottom())];
            let (was, from, old_to, start) = SLIDE.get();
            let lerp = |a: [f32; 4], c: [f32; 4], t: f32| [0, 1, 2, 3].map(|k| a[k] + (c[k] - a[k]) * t);
            let ease = crate::motion::ease;
            let at = |s: Option<std::time::Instant>| s.map_or(1., |s| (s.elapsed().as_secs_f32() / crate::motion::FAST).min(1.));
            // A new tab opened: slide from wherever the shape is now. Same tab: follow its layout.
            let (from, start) = match was {
                Some(w) if w != i => (lerp(from, old_to, ease(at(start))), Some(std::time::Instant::now())),
                Some(_) => (from, start),
                None => (to, None),
            };
            SLIDE.set((Some(i), from, to, start));
            let t = at(start);
            if t < 1. { window.request_animation_frame(); }
            let [l, r, y0, y1] = lerp(from, to, ease(t)).map(px);
            let (x0, x1) = (l - px(R - 1.), r + px(R - 1.)); // stop 1 px short so the line meets the card's without overlap
            let p = |x: Pixels, y: Pixels| gpui::point(x, y);
            let outline = |path: &mut gpui::PathBuilder, i: f32| {
                let (l, r, y0, y1, t, k) = (l + px(i), r - px(i), y0 + px(i), y1 - px(i), px(T), px(R));
                path.move_to(p(x0, y1));
                path.curve_to(p(l, y1 - k), p(l, y1));
                path.line_to(p(l, y0 + t));
                path.curve_to(p(l + t, y0), p(l, y0));
                path.line_to(p(r - t, y0));
                path.curve_to(p(r, y0 + t), p(r, y0));
                path.line_to(p(r, y1 - k));
                path.curve_to(p(x1, y1), p(r, y1));
            };
            let mut f = gpui::PathBuilder::fill();
            outline(&mut f, 0.);
            f.close();
            if let Ok(f) = f.build() { window.paint_path(f, surface()); }
            let mut s = gpui::PathBuilder::stroke(px(1.));
            outline(&mut s, 0.5);
            if let Ok(s) = s.build() { window.paint_path(s, line); }
        }).absolute().top_0().left_0().size_full()
    }

    /// Aside-style bevel: hairline border, bright top edge, soft layered shadow. Dark mode needs a
    /// lit top edge and much deeper shadows to read at all.
    pub fn bevel<E: Styled>(d: E) -> E {
        let (edge, top, a1, a2) = if dark() { (0xFFFFFF17, 0xFFFFFF2E, 0.35, 0.45) } else { (0x0F172A12, 0xFFFFFFE6, 0.06, 0.08) };
        d.border_1().border_color(rgba(edge)).border_t_1().border_color(rgba(top))
            .shadow(vec![
                BoxShadow { color: hsla(0.62, 0.3, if dark() { 0.02 } else { 0.2 }, a1), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false },
                BoxShadow { color: hsla(0.62, 0.3, if dark() { 0.02 } else { 0.2 }, a2), offset: point(px(0.), px(4.)), blur_radius: px(12.), spread_radius: px(0.), inset: false },
            ])
    }

    /// One level above bevel, for things floating over the page (menus, popovers): same edges, deeper shadow.
    pub fn overlay<E: Styled>(d: E) -> E {
        let (a1, a2) = if dark() { (0.4, 0.55) } else { (0.08, 0.14) };
        bevel(d).shadow(vec![
            BoxShadow { color: hsla(0.62, 0.3, if dark() { 0.02 } else { 0.2 }, a1), offset: point(px(0.), px(2.)), blur_radius: px(4.), spread_radius: px(0.), inset: false },
            BoxShadow { color: hsla(0.62, 0.3, if dark() { 0.02 } else { 0.2 }, a2), offset: point(px(0.), px(12.)), blur_radius: px(32.), spread_radius: px(-4.), inset: false },
        ])
    }
}

impl gpui_kit::Render for Maev {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{Icon, input::Input};
        let t0 = Instant::now();
        let dt = self.clock.tick();
        self.dt = dt;
        // Full screen squares the window: drop the rounded corners that followed it.
        if window.is_fullscreen() != FULL.get() {
            FULL.set(window.is_fullscreen());
            WIN_R.set(if FULL.get() { 0. } else { WIN_R0.get() });
            native::set_glass_radius(WIN_R.get() as f64);
            self.sync_size(window);
        }
        // The band reaches below the tab row so its rounded bottom corners hide under the page.
        native::set_glass_band(None);
        // Tabs on top: the traffic lights move up into the slim tab row; the sidebar keeps them level with its toggle.
        thread_local! { static LIGHTS_UP: Cell<bool> = const { Cell::new(false) }; }
        if LIGHTS_UP.replace(self.top_tabs) != self.top_tabs { window.set_traffic_light_position(point(px(16.), px(if self.top_tabs { 14. } else { 24. }))); }
        let moving = self.toasts.step(dt) | self.slide.step(dt) | self.toggle.step(dt) | self.roll_timer.step(dt) | self.roll_ctx.step(dt);
        if moving { window.request_animation_frame(); } else { self.clock.park(); }
        // Tabs on top has no sidebar: the toolbar opens chat and Settings, and their pages list agents and sections.
        let want = self.top_tabs.then_some(0.);
        let want = want.or((SIDE.get() < INSET && self.anim.is_none()).then_some(INSET));
        if let Some(want) = want.filter(|w| self.anim.map_or(SIDE.get(), |a| a.2) != *w) {
            self.anim = Some((Instant::now(), SIDE.get(), want));
        }
        if let Some((t0, a, b)) = self.anim {
            let t = (t0.elapsed().as_secs_f32() / motion::SLIDE).min(1.);
            SIDE.set(a + (b - a) * motion::ease(t));
            if t < 1. { window.request_animation_frame(); } else { self.anim = None; }
        }
        let side = SIDE.get();
        let p = ((SIDEBAR - side) / (SIDEBAR - INSET)).clamp(0., 1.); // 0 open, 1 collapsed
        self.sync_size(window);
        let (w, h, _) = VIEW.get();
        let home = self.home();
        let cur = self.info(self.page_browser().as_ref());
        self.sweep_tabs();
        if self.settings == Some(VAULT) && self.vault_state == 0 { self.unlock_vault(cx); }
        if self.settings != Some(VAULT) && self.vault_state != 0 {
            (self.vault_state, self.vault_msg) = (0, None);
            self.vault_items.clear();
            for k in 2..5 { self.vin[k].update(cx, |i, cx| i.set_value("", window, cx)); }
        }
        if self.settings == Some(1) {
            let want: Vec<String> = self.history.iter().rev().skip(self.hist_page * 100).take(100).map(|v| v.icon.clone()).collect();
            for u in want { self.fetch_icon(u, cx); }
        }
        // Lucide icons bundled with gpui-kit, by file name.
        let icon = |name: &str, color: Rgba| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(color);
        let label = |t: &'static str| div().px_3().pt_4().pb_1p5().text_sm().text_color(ui::muted()).child(t);
        let row = || div().flex().items_center().gap_2p5().px_3().h(px(34.)).rounded(px(ui::R_MD)).text_sm().text_color(ui::text());
        // Agent avatar: a glossy blob with two eyes, Aside-style.
        // Pinned site: opens in this tab if it's a new tab, otherwise in a new one.
        // Top sites only change with history: worked out again only when it does, not on every frame.
        let key = (self.history.len(), self.history.last().map_or((0, 0), |v| (v.time, v.icon.len())));
        if self.top.0 != key { self.top = (key, self.top_sites()); }
        let sites = self.top.1.clone();
        for (_, ic) in &sites { if !ic.is_empty() { self.fetch_icon(ic.clone(), cx); } }
        for ic in self.pins.iter().map(|p| p.2.clone()).collect::<Vec<_>>() { if !ic.is_empty() { self.fetch_icon(ic, cx); } }
        let tiles: Vec<_> = sites.iter().enumerate().map(|(i, (url, ic))| {
            let pin = PINNED.iter().position(|p| p.0 == url);
            (i, url.clone(), pin.and_then(|k| self.favicons[k].clone()).or_else(|| self.icons.get(ic).cloned().flatten()))
        }).collect();
        let tile = |(i, url, icon): (usize, String, Option<Arc<gpui_kit::Image>>)| ui::bevel(div().id(("tile", i)).flex_1().h(px(40.)).rounded(px(ui::R_MD)).bg(ui::card()).flex().items_center().justify_center())
            .hover(|d| d.bg(ui::tile_hover()))
            .when_some(icon, |d, i| d.child(img(i).size(px(18.))))
            .on_click(cx.listener(move |v, _, window, cx| {
                if !v.home() { v.new_tab(window, cx); }
                v.open_url(&url, window, cx);
            }));
        // Pinned sites: open in this tab if it's a new tab, otherwise in a new one; unpin on hover.
        let pins: Vec<_> = self.pins.iter().enumerate().map(|(i, (url, title, ic))| {
            let url = url.clone();
            let fav = self.icons.get(ic).cloned().flatten();
            row().id(("pinned", i)).group("pinned").hover(|d| d.bg(ui::hover()))
                .child(match fav { Some(f) => img(f).size_4().into_any_element(), None => icon("globe", ui::muted()).into_any_element() })
                .child(div().flex_1().truncate().child(title.clone()))
                .child(div().id(("unpin", i)).square(20.)
                    .invisible().group_hover("pinned", |d| d.visible()).hover(|d| d.bg(ui::press()))
                    .child(Icon::empty().path("icons/x.svg").size_3p5().text_color(ui::muted()))
                    .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.pins.remove(i); set_pref("pins", &serde_json::to_string(&v.pins).unwrap_or_default()); cx.notify(); })))
                .on_click(cx.listener(move |v, _, window, cx| { if !v.home() { v.new_tab(window, cx); } v.open_url(&url, window, cx); }))
        }).collect();
        // A turning loader for tabs that are loading or whose agent is working; keeps frames coming while one shows.
        let spin = |c: Rgba| svg().path("icons/loader-circle.svg").size_4().flex_none().text_color(c)
            .with_transformation(Transformation::rotate(radians((std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() % 1000) as f32 / 1000. * std::f32::consts::TAU)));
        let mut spinning = false;
        // Open tabs: favicon (or globe / shield for a new tab), title, close button on hover.
        let tabs: Vec<_> = self.tabs.iter().enumerate().map(|(i, b)| {
            let active = i == self.active && self.chat.is_none();
            let task = self.tab_task.get(i).copied().flatten().map(|k| self.tasks[k].clone());
            let running = task.as_ref().is_some_and(|t| t.state().running);
            let site = task.as_ref().and_then(|t| self.task_site.get(&t.id).cloned());
            let sleep = self.asleep.get(i).cloned().flatten().filter(|_| b.is_none());
            let info = site.clone().or_else(|| sleep.clone()).unwrap_or_else(|| self.info(b.as_ref()));
            let fresh = b.is_none() && sleep.is_none(); // a start-page tab
            let title = if let Some(s) = site.filter(|s| !s.title.is_empty()) { s.title } else if let Some(t) = &task { t.title.clone() } else if fresh { "New Tab".to_string() } else if !info.title.is_empty() { info.title.clone() } else { info.url.clone() };
            let fav = self.icons.get(&info.icon).cloned().flatten();
            let loading = b.is_some() && self.info(b.as_ref()).loading;
            spinning |= running || loading;
            let top = self.top_tabs;
            let drag_title: SharedString = title.clone().into();
            let r = if top { div().id(("tab", i)).group("tab").relative().flex().items_center().gap_2().pl_3().pr_1p5().text_sm().min_w_0()
                    .child(ui::tab_slot(i)) }
                else { row().id(("tab", i)).group("tab") };
            let r = r
                .child(match (fresh, fav) {
                    (true, _) if running => spin(ui::accent()).into_any_element(),
                    (false, _) if loading => spin(ui::muted()).into_any_element(),
                    (true, Some(f)) if task.is_some() => img(f).size_4().into_any_element(),
                    (true, _) if task.is_some() => icon("sparkles", ui::muted()).into_any_element(),
                    (true, _) => img(orb::flat(0x8E8E93)).size_4().into_any_element(),
                    (false, Some(f)) => img(f).size_4().into_any_element(),
                    (false, None) => icon("globe", ui::muted()).into_any_element(),
                })
                .child(div().flex_1().truncate().child(title.clone()))
                .when(b.as_ref().is_some_and(|b| b.private()), |d| d.child(Icon::empty().path("icons/hat-glasses.svg").size_3p5().text_color(ui::muted())))
                .when_some(b.as_ref().map(|b| self.info(Some(b))).filter(|p| p.audible || p.muted), |d, p| d
                    .child(div().id(("mute", i)).square(20.).hover(|d| d.bg(ui::press()))
                        .child(Icon::empty().path(if p.muted { "icons/volume-x.svg" } else { "icons/volume-2.svg" }).size_3p5().text_color(ui::muted()))
                        .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.toggle_mute(i); cx.notify(); }))))
                .child(div().id(("close", i)).square(20.)
                    .invisible().group_hover("tab", |d| d.visible()).hover(|d| d.bg(ui::press()))
                    .child(Icon::empty().path("icons/x.svg").size_3p5().text_color(ui::muted()))
                    .on_click(cx.listener(move |v, _, window, cx| { cx.stop_propagation(); v.close_tab(i, window, cx); })))
                .on_click(cx.listener(move |v, _, window, cx| {
                    if v.top_tabs && v.active == i && v.chat.is_none() && v.settings.is_none() {
                        v.addr.update(cx, |a, cx| { a.focus(window, cx); a.select_all(window, cx); }); native::take_keys(native::content_view(window)); cx.notify();
                    } else { v.activate(i, window, cx) }
                }))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |v, _, window, cx| v.close_tab(i, window, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |v, e: &MouseDownEvent, window, cx| { cx.stop_propagation(); v.open_tab_menu(i, e.position, window); }))
                // Drag a tab onto another to move it there.
                .on_drag(TabDrag(i, drag_title), |d, _, _, cx| cx.new(|_| d.clone()))
                .drag_over::<TabDrag>(|s, _, _, _| s.bg(ui::hover_strong()))
                .on_drop(cx.listener(move |v, d: &TabDrag, window, cx| v.move_tab(d.0, i, window, cx)));
            match (top, active) {
                // On top, the open tab is part of the page card below it, as in Chrome and Safari.
                (true, true) => r.h(px(28.)).mb(px(3.)).rounded(px(ui::R_SM)).bg(ui::hover_strong()).text_color(ui::text()),
                (true, false) => r.h(px(28.)).mb(px(3.)).rounded(px(ui::R_SM)).text_color(ui::muted()).hover(|d| d.bg(ui::hover())),
                (false, true) => ui::bevel(r.bg(ui::card())),
                (false, false) => r.hover(|d| d.bg(ui::hover())),
            }
        }).collect();
        // The same tab pills go in the sidebar, or in the row above the toolbar.
        let (tabs, strip_tabs) = if self.top_tabs { (vec![], tabs) } else { (tabs, vec![]) };

        // While Settings is open the sidebar lists its sections instead of tabs.
        let main = if let Some(open) = self.settings {
            div().flex().flex_col().flex_1().gap_0p5()
                .child(row().id("settings-back").mb_2().hover(|d| d.bg(ui::hover()))
                    .child(icon("chevron-left", ui::muted())).child("Settings")
                    .on_click(cx.listener(|v, _, window, cx| { v.settings = None; v.sync_size(window); cx.notify(); })))
                .children(SECTIONS.iter().enumerate().map(|(i, (name, ic))| {
                    let on = i == open;
                    let r = row().id(("section", i)).when(!on, |d| d.text_color(ui::muted()))
                        .child(icon(ic, if on { ui::text() } else { ui::muted() })).child(*name)
                        .on_click(cx.listener(move |v, _, _, cx| { v.settings = Some(i); v.cleared = [false; 3]; cx.notify(); }));
                    if on { ui::bevel(r.bg(ui::card())) } else { r.hover(|d| d.bg(ui::hover())) }
                }))
                .into_any_element()
        } else {
            div().flex().flex_col().flex_1().min_h_0()
                .child(div().flex().gap_2().px_1().children(tiles.into_iter().map(tile)))
                .when(!pins.is_empty(), |d| d.child(label("Pinned")).children(pins))
                .child(div().flex().items_center().pr_1()
                    .child(label("Agents").flex_1())
                    .child(div().id("new-agent").mt_3().square(24.)
                        .hover(|d| d.bg(ui::hover_strong())).child(icon("plus", ui::muted()))
                        .on_click(cx.listener(|v, _, window, cx| v.new_agent(window, cx)))))
                .children(self.tasks.iter().enumerate().map(|(i, t)| {
                    let running = t.state().running;
                    let asking = self.del_ask == Some(i);
                    // Bigger than tab rows: an agent is a place you go back to.
                    let r = div().id(("agent", i)).group("agent").flex().items_center().gap_3().px_2p5().h(px(44.)).rounded(px(ui::R_MD)).text_base().text_color(ui::text())
                        .child(img(orb::image(t.color)).size(px(26.)).flex_none())
                        .child(div().flex_1().truncate().child(if asking { format!("Delete {}?", t.title) } else { t.title.clone() }))
                        .when(running && !asking, |d| { spinning = true; d.child(spin(ui::accent())) })
                        .when(asking, |d| d
                            .child(div().id(("del-yes", i)).px_2().h(px(26.)).rounded(px(ui::R_XS)).flex().items_center().text_sm().text_color(ui::on_accent()).bg(ui::danger())
                                .child("Delete").on_click(cx.listener(move |v, _, window, cx| { cx.stop_propagation(); v.delete_agent(i, window, cx); })))
                            .child(div().id(("del-no", i)).px_2().h(px(26.)).rounded(px(ui::R_XS)).flex().items_center().text_sm().text_color(ui::muted()).hover(|d| d.bg(ui::hover_strong()))
                                .child("Cancel").on_click(cx.listener(|v, _, _, cx| { cx.stop_propagation(); v.del_ask = None; cx.notify(); }))))
                        // Maev itself can't be deleted.
                        .when(i > 0 && !asking && !running, |d| d.child(div().id(("del", i)).square(24.)
                            .invisible().group_hover("agent", |d| d.visible()).hover(|d| d.bg(ui::press()))
                            .child(icon("trash", ui::muted()).size_3p5())
                            .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.del_ask = Some(i); cx.notify(); }))))
                        .on_click(cx.listener(move |v, _, window, cx| v.open_task(i, window, cx)));
                    if self.task_here() == Some(i) { ui::bevel(r.bg(ui::card())) } else { r.hover(|d| d.bg(ui::hover())) }
                }))
                .child(div().mx_neg_2().my_2().h(px(1.)).bg(ui::hairline()))
                .when(!self.top_tabs, |d| d.child(row().id("new-tab").text_color(ui::muted()).hover(|d| d.bg(ui::hover())).child(icon("plus", ui::muted())).child("New Tab")
                    .on_click(cx.listener(|v, _, window, cx| v.new_tab(window, cx)))))
                .child(div().id("tabs").mt_1().flex().flex_col().gap_1().flex_1().overflow_y_scroll().children(tabs))
                .into_any_element()
        };
        if spinning && std::env::var_os("MAEV_T_NOSPIN").is_none() { window.request_animation_frame(); } // crash hunt toggle, temporary
        let sidebar = div().w(px(SIDEBAR)).flex_none().h_full().flex().flex_col().px_2().pt(px(52.)).pb_2()
            .child(main)
            .when_some(self.toast_stack(cx), |d, t| d.child(t))
            .child(div().mx_neg_2().mb_2().h(px(1.)).bg(ui::hairline()))
            .child({
                let r = row().id("settings").pr_1()
                    .on_click(cx.listener(|v, _, window, cx| { v.settings = Some(0); v.sync_size(window); cx.notify(); }));
                r.hover(|d| d.bg(ui::hover()))
            }
                .child(icon("settings", ui::muted())).child(div().flex_1().child("Settings"))
                .child(div().relative().flex().items_center().p(px(2.)).gap(px(2.)).rounded(px(ui::R_SM)).bg(ui::hover())
                    .child(ui::bevel(div().absolute().top(px(2.)).left(px(2. + self.motion.to("theme-pill", 0, if ui::dark() { 26. } else { 0. }, motion::SLIDE)))
                        .size(px(24.)).rounded(px(ui::R_XS)).bg(ui::card())))
                    .children([("sun", false), ("moon", true)].map(|(name, dark)| {
                        let on = ui::dark() == dark;
                        div().id(name).square(24.)
                            .child(icon(name, if on { ui::text() } else { ui::muted() }).size_3p5())
                            .on_click(cx.listener(move |v, _, window, cx| { cx.stop_propagation(); v.set_dark(dark, window, cx); }))
                    }))));

        // Nav button: dimmed and inert when it can't act (e.g. no history to go back to).
        let nav = |name: &'static str, enabled: bool, act: fn(&web::Tab)| {
            let name = name;
            let d = div().id(name).square(30.)
                .child(icon(name, if enabled { ui::muted() } else { ui::disabled() }));
            if enabled {
                d.hover(|d| d.bg(ui::hover_strong()))
                    .on_click(cx.listener(move |v, _, _, cx| { if let Some(b) = v.page_browser() { act(&b); } cx.notify(); }))
            } else { d }
        };
        let live = !home && self.settings.is_none();
        // Back, forward, reload, and the tool buttons: in the toolbar, or in the tab row with tabs on top (no toolbar there).
        let navs = div().flex().flex_none().items_center().gap_1p5().when(self.top_tabs, |d| d.gap_1().mr_1())
            .child(nav("chevron-left", live && cur.back, |b| b.go_back()))
            .child(nav("chevron-right", live && cur.fwd, |b| b.go_forward()))
            // Reload turns into stop while the page loads.
            .child(if cur.loading { nav("x", live, |b| b.stop_load()) } else { nav("rotate-cw", live, |b| b.reload()) });
        let tools = div().flex().flex_none().items_center().gap_1p5().when(self.top_tabs, |d| d.gap_2().ml_3())
            .when(!self.top_tabs, |d| d.child(div().size(px(30.)).flex().items_center().justify_center().child(icon("shield-check", ui::accent()))))
            .when(live && cur.url.starts_with("http"), |d| {
                let pinned = self.pins.iter().any(|p| p.0 == cur.url);
                d.child(div().id("pin").square(30.).cursor_pointer()
                    .hover(|d| d.bg(ui::hover_strong()))
                    .child(icon(if pinned { "pin-off" } else { "pin" }, if pinned { ui::text() } else { ui::muted() }))
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_pin(cx))))
            })
            .when_some(self.downloads_button(cx), |d, b| d.child(b))
            .when(self.split.len() > 1, |d| d.child(div().id("unsplit").square(30.).cursor_pointer()
                .hover(|d| d.bg(ui::hover_strong())).bg(ui::hover())
                .child(icon(if self.split.len() > 2 { "columns-3" } else { "columns-2" }, ui::accent()))
                .on_click(cx.listener(|v, _, window, cx| { v.split.clear(); v.sync_size(window); cx.notify(); }))))
            // A newer Maev is on GitHub: click to rebuild in the background, then again to restart into it.
            .when(self.update_seen != update::NONE, |d| {
                let (label, glyph) = match self.update_seen {
                    update::AVAILABLE => ("Update", "circle-arrow-down"),
                    update::INSTALLING => ("Updating…", "refresh-cw"),
                    update::READY => ("Restart", "rotate-cw"),
                    _ => ("Update failed, retry", "circle-arrow-down"),
                };
                d.child(div().id("update").h(px(30.)).px_2().gap_1().rounded(px(ui::R_SM)).flex().items_center().text_sm().cursor_pointer()
                    .text_color(ui::accent()).hover(|d| d.bg(ui::hover_strong()))
                    .child(icon(glyph, ui::accent())).child(label)
                    .on_click(cx.listener(|v, _, _, cx| match v.update_seen {
                        update::READY => { update::restart(); cx.quit(); }
                        update::INSTALLING => {}
                        _ => update::install(),
                    })))
            })
            .child(div().id("vault").square(30.).cursor_pointer()
                .hover(|d| d.bg(ui::hover_strong())).when(self.settings == Some(VAULT), |d| d.bg(ui::hover()))
                .child(icon("key-round", if self.settings == Some(VAULT) { ui::text() } else { ui::muted() }))
                .on_click(cx.listener(|v, _, window, cx| v.open_vault(window, cx))))
            // Tabs on top has no sidebar: this opens (and closes) the agent chat instead.
            .when(self.top_tabs, |d| {
                let logo = match self.tasks.get(self.last_chat) { Some(t) => img(orb::image(t.color)), None => img(orb::flat(0x8E8E93)) };
                d.child(div().id("maev-chat").square(30.).cursor_pointer()
                    .hover(|d| d.bg(ui::hover_strong())).when(self.chat.is_some(), |d| d.bg(ui::hover()))
                    .child(logo.size(px(20.)))
                    .on_click(cx.listener(|v, _, window, cx| {
                        if v.chat.is_some() { v.chat = None; v.sync_size(window); cx.notify(); }
                        else if v.tasks.is_empty() { v.new_agent(window, cx); }
                        else { v.open_task(v.last_chat.min(v.tasks.len() - 1), window, cx); }
                    })))
                // No sidebar switch here: one button flips light and dark.
                .child(div().id("theme-toggle").square(30.).cursor_pointer()
                    .hover(|d| d.bg(ui::hover_strong()))
                    .child(icon(if ui::dark() { "sun" } else { "moon" }, ui::muted()))
                    .on_click(cx.listener(|v, _, window, cx| v.set_dark(!ui::dark(), window, cx))))
                .child(div().id("open-settings").square(30.).cursor_pointer()
                    .hover(|d| d.bg(ui::hover_strong())).when(self.settings.is_some() && self.settings != Some(VAULT), |d| d.bg(ui::hover()))
                    .child(icon("settings", if self.settings.is_some() && self.settings != Some(VAULT) { ui::text() } else { ui::muted() }))
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.settings = if v.settings.is_some() { None } else { Some(0) };
                        v.chat = None;
                        v.sync_size(window);
                        cx.notify();
                    })))
            });
        let (navs_bar, navs_strip) = if self.top_tabs { (None, Some(navs)) } else { (Some(navs), None) };
        let (tools_bar, tools_strip) = if self.top_tabs { (None, Some(tools)) } else { (Some(tools), None) };
        // Tabs on top: the address row shows only while it's in use (⌘L, the search button) or has something to offer.
        let bar = !self.top_tabs || (self.addr.read(cx).focus_handle(cx).is_focused(window) && native::gpui_has_keys(window))
            || (self.finding && live)
            || (self.agent_tab().is_some() && self.chat.is_none() && self.settings.is_none())
            || self.save_offer.as_ref().is_some_and(|o| live && Some(o.0) == self.page_browser().map(|b| b.identifier()) && o.4.elapsed() < Duration::from_secs(180))
            || vault::origin_of(&cur.url).is_some_and(|o| live && cur.login && self.save_offer.is_none() && match &self.vault_has {
                Some(has) => has.iter().any(|(s, _)| vault::same_site(s, &o)),
                None => vault::exists(),
            })
            || (live && self.page_browser().is_some_and(|b| (b.zoom_level() - 1.).abs() > 0.01));
        if BAR.replace(bar) != bar { self.sync_size(window); }
        let toolbar = div().h(px(TOOLBAR - INSET)).flex().items_center().gap_1p5().px_3().pl(px(12. + if self.top_tabs { 0. } else { 100. * p })).when(!self.top_tabs, |d| d.border_b_1().border_color(ui::hairline()))
            .children(navs_bar)
            .child(div().flex_1().ml_2().flex().items_center().gap_2().text_sm().text_color(ui::text())
                .child(icon("search", ui::muted()))
                .child(if self.settings.is_some() { div().flex_1().text_color(ui::muted()).child("Settings").into_any_element() }
                    else { div().flex_1().child(Input::new(&self.addr).appearance(false)).into_any_element() }))
            .when(self.finding && live, |d| d.child(div().id("find").w(px(240.)).h(px(30.)).pl_2p5().pr_1().rounded(px(ui::R_SM)).bg(ui::hover())
                .flex().items_center().gap_1p5().text_sm().text_color(ui::text())
                .capture_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| if e.keystroke.key == "escape" { cx.stop_propagation(); v.close_find(window, cx) }))
                .child(div().flex_1().child(Input::new(&self.find).appearance(false)))
                .when(!web::found(), |d| d.child(div().flex_none().text_xs().text_color(ui::muted()).child("No matches")))
                .child(div().id("find-x").flex_none().square(22.)
                    .hover(|d| d.bg(ui::hover_strong())).child(icon("x", ui::muted()))
                    .on_click(cx.listener(|v, _, window, cx| v.close_find(window, cx))))))
            .when_some(self.agent_tab().filter(|_| self.chat.is_none() && self.settings.is_none()), |d, k| {
                let t = self.tasks[k].clone();
                let running = t.state().running;
                d.child(div().id("open-chat").ml_1().pl_1p5().pr_3().h(px(30.)).rounded_full().bg(ui::hover()).flex().items_center().gap_2()
                    .text_sm().text_color(ui::text()).cursor_pointer().hover(|d| d.bg(ui::hover_strong()))
                    .child(img(orb::image(t.color)).size(px(20.)))
                    .child(if running { format!("{} is working", t.title) } else { format!("Open {}", t.title) })
                    .on_click(cx.listener(move |v, _, window, cx| v.open_task(k, window, cx))))
            })
            .when_some(self.save_offer.as_ref().filter(|o| live && Some(o.0) == self.page_browser().map(|b| b.identifier()) && o.4.elapsed() < Duration::from_secs(180)).map(|o| domain(&o.1).to_string()), |d, site| d
                .child(div().id("save-login").h(px(30.)).pl_2().pr_1().rounded_full().bg(ui::hover()).flex().items_center().gap_1p5().text_sm().text_color(ui::text())
                    .child(icon("key-round", ui::accent()))
                    .child(div().id("save-login-yes").cursor_pointer().hover(|d| d.text_color(ui::accent())).child(format!("Save login for {site}"))
                        .on_click(cx.listener(|v, _, _, cx| v.save_login(cx))))
                    .child(div().id("save-login-no").size(px(22.)).rounded_full().flex().items_center().justify_center().cursor_pointer()
                        .hover(|d| d.bg(ui::hover_strong())).child(icon("x", ui::muted()))
                        .on_click(cx.listener(|v, _, _, cx| { v.save_offer = None; cx.notify(); })))))
            .when_some(vault::origin_of(&cur.url).filter(|o| live && cur.login && self.save_offer.is_none() && match &self.vault_has {
                Some(has) => has.iter().any(|(s, _)| vault::same_site(s, o)),
                None => vault::exists(),
            }), |d, o| {
                let users: Vec<&str> = self.vault_has.iter().flatten().filter(|(s, _)| vault::same_site(s, &o)).map(|(_, u)| u.as_str()).collect();
                let label = match users[..] { [u] if !u.is_empty() => format!("Sign in as {u}"), _ => "Sign in from vault".into() };
                d.child(div().id("sign-in").h(px(30.)).pl_2().pr_3().rounded_full().bg(ui::hover()).flex().items_center().gap_1p5().text_sm().text_color(ui::text())
                    .cursor_pointer().hover(|d| d.bg(ui::hover_strong())).child(icon("key-round", ui::accent())).child(label)
                    .on_click(cx.listener(|v, e: &ClickEvent, window, cx| v.sign_in(e.position(), window, cx))))
            })
            .when_some(self.page_browser().map(|b| b.zoom_level()).filter(|z| live && (z - 1.).abs() > 0.01), |d, z| d
                .child(div().id("zoom").h(px(26.)).px_2().rounded(px(ui::R_SM)).bg(ui::hover()).flex().items_center().text_xs().text_color(ui::text())
                    .cursor_pointer().hover(|d| d.bg(ui::hover_strong())).child(format!("{:.0}%", z * 100.))
                    .on_click(cx.listener(|v, _, _, cx| { if let Some(b) = v.page_browser() { b.zoom(0); } cx.notify(); }))))
            .children(tools_bar);
        // Tabs on top: in the window's title bar, above the card. The open tab reaches 1 px into the card,
        // covering its top edge, so the two read as one shape. Drawn after the card so it paints over it.
        let strip = div().absolute().top_0().left_0().right_0().pr_2().h(px(STRIP + 1.)).flex().items_end().gap_1().pl(px((if self.top_tabs { 86. } else { 120. } * p).max(WIN_R.get() + 30.)))
            .children(navs_strip.map(|n| n.mb(px(2.))))
            .child(div().id("strip-search").square(30.).mb(px(2.)).mr_1().flex_none().cursor_pointer().hover(|d| d.bg(ui::hover_strong()))
                .child(icon("search", ui::muted()))
                .on_click(cx.listener(|v, _, window, cx| { v.addr.update(cx, |a, cx| { a.focus(window, cx); a.select_all(window, cx); }); native::take_keys(native::content_view(window)); cx.notify(); })))
            .children(strip_tabs.into_iter().map(|t| div().flex_1().min_w(px(56.)).max_w(px(240.)).flex().items_end().child(t.w_full())))
            .child(div().id("strip-new").size(px(28.)).mb(px(3.)).flex_none().rounded(px(ui::R_SM)).flex().items_center().justify_center()
                .hover(|d| d.bg(ui::hover_strong())).child(icon("plus", ui::muted()))
                .on_click(cx.listener(|v, _, window, cx| v.new_tab(window, cx))))
            // The rest of the bar moves the window.
            .child(div().id("strip-drag").flex_1().h_full().on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()))
            .children(tools_strip.map(|t| t.mb(px(2.))));
        // Tabs on top: what the sidebar would list, as a row along the top of the page.
        let pill = |on: bool, d: Stateful<Div>| d.flex().flex_none().items_center().gap_2().px_3().h(px(30.)).rounded_full().text_sm().cursor_pointer()
            .when(on, |d| d.bg(ui::hover()).text_color(ui::text())).when(!on, |d| d.text_color(ui::muted()).hover(|d| d.bg(ui::hover())));
        let nav = if !self.top_tabs { None }
            else if let Some(open) = self.settings {
                Some(div().id("top-nav").flex().gap_1().px_3().py_2().overflow_x_scroll().border_b_1().border_color(ui::hairline())
                    .children(SECTIONS.iter().enumerate().map(|(i, (name, ic))| pill(i == open, div().id(("top-section", i)))
                        .child(icon(ic, if i == open { ui::text() } else { ui::muted() })).child(*name)
                        .on_click(cx.listener(move |v, _, _, cx| { v.settings = Some(i); v.cleared = [false; 3]; cx.notify(); }))))
                    .into_any_element())
            } else if let Some(c) = self.chat {
                Some(div().id("top-nav").flex().gap_1().px_3().py_2().overflow_x_scroll().border_b_1().border_color(ui::hairline())
                    .children(self.tasks.iter().enumerate().map(|(i, t)| pill(i == c, div().id(("top-agent", i)))
                        .child(img(orb::image(t.color)).size(px(18.)))
                        .child(t.title.clone())
                        .when(t.state().running, |d| d.child(spin(ui::accent())))
                        .on_click(cx.listener(move |v, _, window, cx| v.open_task(i, window, cx)))))
                    .child(pill(false, div().id("top-new-agent")).child(icon("plus", ui::muted())).child("New agent")
                        .on_click(cx.listener(|v, _, window, cx| v.new_agent(window, cx))))
                    .into_any_element())
            } else { None };

        // The web page itself is a native view placed over this spot (sync_size).
        let page = div().id("page").track_focus(&self.focus).w(px(w as f32)).h(px(h as f32)).relative()
            // Drag a tab over the page to open it beside the others: the pages make room where it would land.
            .on_drag_move::<TabDrag>(cx.listener(|v, e: &DragMoveEvent<TabDrag>, window, cx| {
                let j = e.drag(cx).0;
                let (p, b) = (e.event.position - e.bounds.origin, e.bounds.size);
                let at = e.bounds.contains(&e.event.position)
                    .then(|| v.split_slot(j, f32::from(p.x), f32::from(p.y), f32::from(b.width), f32::from(b.height))).flatten();
                if at != v.split_hint { v.split_hint = at; v.sync_size(window); cx.notify(); }
            }))
            .on_drop(cx.listener(|v, d: &TabDrag, window, cx| v.split_drop(d.0, window, cx)));
        let cols = self.columns();
        let page = match cols.iter().position(|c| c.is_none()) {
            Some(k) => {
                let (x, y, cw, ch) = grid(cols.len(), w as f32, h as f32)[k];
                page.child(div().absolute().left(px(x)).top(px(y)).w(px(cw)).h(px(ch)).rounded(px(ui::R_MD))
                    .border_2().border_color(ui::accent()).bg(ui::hover()).flex().items_center().justify_center()
                    .text_sm().text_color(ui::muted()).child("Drop to open here"))
            }
            None => page,
        };

        // Page entrance: a new page fades and rises in; a web page also comes in from a blur.
        let key = format!("{:?}|{:?}|{:?}|{}|{}", self.settings, self.chat, self.agent_tab(), self.active, home);
        if key != self.page_key {
            self.page_key = key;
            self.motion.kick("page");
            if self.settings.is_none() && self.chat.is_none() { if let Some(b) = self.page_browser() { native::reveal(b.view(), motion::PAGE as f64); } }
        }
        let pe = self.motion.play("page");
        // While the ⌃⌥ bar is open, Maev's browser tools act on the tab you're looking at.
        // The tab Maev drives: yours while the bar is open, and for the rest of a task you started from it.
        if !self.tasks[0].state().running { self.drive_tab = if self.panel { self.cur().cloned() } else { None }; }
        web::set_drive(self.drive_tab.clone());
        // Transparent root: the Liquid Glass view behind gpui shows through. A soft white wash keeps it neutral.
        let root = div().size_full().flex().font_family(".SystemUIFont")
            // Browser shortcuts while gpui has the keyboard (start page, address bar).
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                if !k.modifiers.platform || k.modifiers.control || k.modifiers.alt { return; }
                let vk = match k.key.as_str() { "[" | "{" => 0xDB, "]" | "}" => 0xDD, "=" | "+" => 0xBB, "-" => 0xBD, s if s.len() == 1 => s.as_bytes()[0].to_ascii_uppercase() as i32, _ => return };
                if let Some(sc) = shortcut_for(vk, k.modifiers.shift) { cx.stop_propagation(); v.shortcut(sc, window, cx); }
            }))
            .bg(if self.top_tabs { if ui::dark() { rgba(0x000000FF) } else { rgba(0xEDEEF0FF) } } else { ui::wash() })
            .relative()
            // Files dropped on Maev (not on a page, which takes its own drops): into the chat, or opened as tabs.
            .on_drop(cx.listener(|v, p: &ExternalPaths, window, cx| v.drop_files(p.paths(), window, cx)))
            .child(div().w(px(side)).h_full().flex_none().overflow_hidden().opacity(1. - p).child(sidebar))
            .child(div().flex_1().min_w_0().h_full().relative().flex().flex_col().child(
                {
                    let content = div().flex_1().min_h_0().w_full().flex().flex_col().opacity(pe).mt(px((1. - pe) * 18.))
                        .child(if self.settings.is_some() { self.settings_page(cx).into_any_element() }
                        else if let Some(t) = self.task_here() { self.task_page(t, window, cx).into_any_element() }
                        else if let Some(k) = self.agent_tab() { self.agent_page(k, window, cx).into_any_element() }
                        else if home { self.home_page(cx).into_any_element() } else { page.into_any_element() });
                    if self.top_tabs {
                        // Tabs on top: no toolbar; the page is a deep-cornered card set into the frame under the tab row.
                        div().flex().flex_col().flex_1().mt(px(STRIP))
                            .child({
                                // The address row drops down (and back up) with the page under it.
                                let k = self.motion.to("bar", 0, if bar { 1. } else { 0. }, motion::SLIDE);
                                div().flex_none().h(px((TOOLBAR - INSET) * k)).overflow_hidden().opacity(k).when(k > 0.01, |d| d.child(toolbar))
                            })
                            .when_some(nav, |d, n| d.child(n))
                            .child(div().flex_1().min_h_0().flex().flex_col().px(px(INSET)).pb(px(INSET)).child(content.rounded(px(14.)).bg(ui::surface()).overflow_hidden()))
                            .into_any_element()
                    } else {
                        ui::bevel(div().flex().flex_col().flex_1().mt(px(INSET)).mr(px(INSET)).mb(px(INSET)).rounded(px(CARD_R.get())).bg(ui::surface()).overflow_hidden())
                            .child(toolbar).when_some(nav, |d, n| d.child(n)).child(content).into_any_element()
                    }
                },
            ).when(self.top_tabs, |d| d.child(strip)))
            // Drag strip along the top of the sidebar (the window no longer moves by its background).
            .child(div().id("drag").absolute().left_0().top_0().w(px(side.max(76.))).h(px(40.))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()))
            .when(!self.top_tabs, |d| d.child(div().id("toggle-sidebar").absolute().left(px(78. + (SIDEBAR - 36. - 78.) * (1. - p))).top(px(17.)).size(px(28.)).rounded(px(ui::R_SM))
                .flex().items_center().justify_center().hover(|d| d.bg(ui::hover_strong()))
                .child(icon("panel-left", ui::muted()))
                .on_click(cx.listener(|v, _, _, cx| {
                    let to = if v.anim.map_or(SIDE.get(), |a| a.2) > INSET { INSET } else { SIDEBAR };
                    v.anim = Some((Instant::now(), SIDE.get(), to));
                    cx.notify();
                }))));
        if self.motion.moving() { window.request_animation_frame(); self.sync_size(window); }
        if let Some(start) = *PERF {
            thread_local! { static FIRST: Cell<bool> = const { Cell::new(true) }; }
            if FIRST.replace(false) { eprintln!("perf: first frame built {:?} after launch", start.elapsed()); }
            let took = t0.elapsed();
            if took.as_micros() > 2000 { eprintln!("perf: redraw took {took:?}"); }
        }
        root
    }
}

impl Maev {
    /// Settings: the open section's options (the sidebar lists the sections).
    fn settings_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{Icon, input::Input};
        let icon = |name: &str, c: Rgba| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(c);
        let open = self.settings.unwrap_or(0);
        // Segmented choice, styled like the sidebar's sun/moon switch.
        // Segmented choice: fixed-width segments over one pill that slides to the chosen one.
        let seg = |id: &'static str, i: usize, label: &'static str, on: bool, w: f32| div().id((id, i)).w(px(w)).h(px(26.)).rounded(px(ui::R_XS))
            .flex().items_center().justify_center().text_sm().text_color(if on { ui::text() } else { ui::muted() }).child(label)
            .when(!on, |d| d.hover(|d| d.text_color(ui::text())));
        let group = |key: &'static str, on: usize, w: f32| div().relative().flex().items_center().p(px(2.)).gap(px(2.)).rounded(px(ui::R_SM)).bg(ui::hover())
            .child(ui::bevel(div().absolute().top(px(2.)).left(px(2. + self.motion.to(key, 0, on as f32 * (w + 2.), motion::SLIDE)))
                .w(px(w)).h(px(26.)).rounded(px(ui::R_XS)).bg(ui::card())));
        let setting = |title: &'static str, desc: &'static str| div().flex().items_center().gap_6().px_5().py_4()
            .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                .child(div().text_sm().text_color(ui::text()).child(title))
                .child(div().text_xs().text_color(ui::muted()).child(desc)));
        let line = || div().h(px(1.)).bg(ui::hairline());
        let card = || ui::bevel(div().flex().flex_col().rounded(px(ui::R_LG)).bg(ui::card()));
        let button = |id: (&'static str, usize), label: &'static str| ui::bevel(div().id(id).flex_none().px_3().h(px(28.)).rounded(px(ui::R_SM)).bg(ui::card())
            .flex().items_center().text_sm().text_color(ui::text()).child(label)).hover(|d| d.bg(ui::tile_hover()));
            // Import sign-ins from Chrome / Brave (every profile).
            let have: Vec<import::Browser> = [import::Browser::Chrome, import::Browser::Brave].into_iter().filter(|b| b.installed()).collect();
            let status = IMPORT.lock().unwrap().clone();
            let busy = status.ends_with('…');
            let mut choices: Vec<(&'static str, Vec<import::Browser>)> = have.iter().map(|b| (b.name(), vec![*b])).collect();
            if have.len() > 1 { choices.push(("Both", have.clone())); }
            let import_card = card().child(setting("Import sign-ins and history", "Stay signed in, and get address suggestions from sites you visited. Copies every profile; macOS asks once per browser.")
                .child(div().flex_none().flex().items_center().gap_2()
                    .when(have.is_empty(), |d| d.child(div().text_sm().text_color(ui::muted()).child("No Chrome or Brave found")))
                    .children(choices.into_iter().enumerate().map(|(n, (label, list))| button(("import", n), label)
                        .when(busy, |d| d.opacity(0.5))
                        .on_click(cx.listener(move |_, _, _, cx| { if !IMPORT.lock().unwrap().ends_with('…') { import_from(list.clone()); } cx.notify(); }))))))
                .when(!status.is_empty(), |d| d.child(div().px_5().pb_4().text_sm().text_color(ui::muted()).child(status)));
        let body = match open {
            0 => div().flex().flex_col().gap_4().child(card()
                .child(setting("Default browser", "Links you open in other apps open in Maev.")
                    .child(if {
                        let fresh = self.is_default.get().filter(|(t, _)| t.elapsed() < Duration::from_secs(2));
                        let yes = fresh.map_or_else(native::default_browser::is_default, |(_, y)| y);
                        if fresh.is_none() { self.is_default.set(Some((Instant::now(), yes))); }
                        yes
                    } {
                        div().text_sm().text_color(ui::muted()).child("Maev is your default").into_any_element()
                    } else {
                        button(("make-default", 0), "Make default")
                            .on_click(cx.listener(|v, _, _, cx| { native::default_browser::make_default(); v.is_default.set(None); cx.notify(); })).into_any_element()
                    }))
                .child(line())
                .child(setting("Appearance", "Maev and the websites you visit follow this.")
                    .child(group("theme-seg", ui::dark() as usize, 64.).children([("Light", false), ("Dark", true)].map(|(t, dark)|
                        seg("theme", dark as usize, t, ui::dark() == dark, 64.)
                            .on_click(cx.listener(move |v, _, window, cx| v.set_dark(dark, window, cx)))))))
                .child(line())
                .child(setting("Search engine", "Used when what you type isn't a web address.")
                    .child(group("engine-seg", self.engine, 96.).children(ENGINES.iter().enumerate().map(|(i, (name, _))|
                        seg("engine", i, name, self.engine == i, 96.)
                            .on_click(cx.listener(move |v, _, _, cx| { v.engine = i; set_pref("search", ENGINES[i].0); cx.notify(); }))))))
                .child(line())
                .child(setting("Reopen tabs from last time", "Picks up where you left off when Maev starts.")
                    .child(self.switch("restore", self.restore)
                        .on_click(cx.listener(|v, _, _, cx| { v.restore = !v.restore; set_pref("restore", if v.restore { "1" } else { "0" }); cx.notify(); }))))
                .child(line())
                .child(setting("Open at login", "Starts Maev when you log in to your Mac.")
                    .child(self.switch("login", self.login)
                        .on_click(cx.listener(|v, _, _, cx| { v.login = !v.login; set_pref("login", if v.login { "1" } else { "0" }); native::login_item::set(v.login); cx.notify(); }))))
                .child(line())
                .child(setting("Interface sounds", "Soft sounds for typing, tabs, switches and agents.")
                    .child(self.switch("sounds", sound::ON.load(std::sync::atomic::Ordering::Relaxed))
                        .on_click(cx.listener(|_, _, _, cx| { let on = !sound::ON.load(std::sync::atomic::Ordering::Relaxed); sound::ON.store(on, std::sync::atomic::Ordering::Relaxed); set_pref("sounds", if on { "1" } else { "0" }); cx.notify(); }))))
                .child(line())
                .child(setting("Tabs on top", "Show tabs in a row above the page instead of in the sidebar.")
                    .child(self.switch("top_tabs", self.top_tabs)
                        .on_click(cx.listener(|v, _, window, cx| { v.top_tabs = !v.top_tabs; set_pref("top_tabs", if v.top_tabs { "1" } else { "0" }); v.sync_size(window); cx.notify(); }))))
                .child(line())
                .child(setting("Updates", "Maev checks GitHub every hour. Check now looks right away.")
                    .child(div().flex_none().flex().items_center().gap_3()
                        .child(div().text_sm().text_color(ui::muted()).child(update::status()))
                        .when(update::installed(), |d| d.child(button(("check-updates", 0), "Check now")
                            .on_click(cx.listener(|_, _, _, cx| { update::check_now(); cx.notify(); })))))))
                .child(import_card)
                .into_any_element(),
            1 => {
                let q = self.hist_q.read(cx).value().to_lowercase();
                let hits: Vec<usize> = self.history.iter().enumerate().rev()
                    .filter(|(_, v)| q.is_empty() || v.title.to_lowercase().contains(&q) || v.url.to_lowercase().contains(&q))
                    .map(|(i, _)| i).collect();
                let pages = hits.len().div_ceil(100).max(1);
                let page = self.hist_page.min(pages - 1);
                let total = hits.len();
                let rows: Vec<_> = hits.into_iter().skip(page * 100).take(100).map(|i| (i, &self.history[i]))
                    .map(|(i, v)| {
                        let url = v.url.clone();
                        let title = if v.title.is_empty() { v.url.clone() } else { v.title.clone() };
                        let fav = self.icons.get(&v.icon).cloned().flatten();
                        div().id(("visit", i)).group("visit").flex().items_center().gap_3().px_3().h(px(42.)).rounded(px(ui::R_MD))
                            .hover(|d| d.bg(ui::hover()))
                            .child(match fav { Some(f) => img(f).size_4().into_any_element(), None => icon("globe", ui::muted()).into_any_element() })
                            .child(div().flex_1().min_w_0().flex().items_center().gap_2()
                                .child(div().truncate().text_sm().text_color(ui::text()).child(title))
                                .child(div().flex_none().text_xs().text_color(ui::muted()).child(domain(&v.url).to_string())))
                            .child(div().flex_none().text_xs().text_color(ui::muted()).child(ago(v.time)))
                            .child(div().id(("forget", i)).square(22.)
                                .invisible().group_hover("visit", |d| d.visible()).hover(|d| d.bg(ui::press()))
                                .child(icon("x", ui::muted()).size_3p5())
                                .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.history.remove(i); save_history(&v.history); cx.notify(); })))
                            .on_click(cx.listener(move |v, _, window, cx| { if !v.home() { v.new_tab(window, cx); } v.open_url(&url, window, cx); }))
                    }).collect();
                let empty = rows.is_empty();
                div().flex().flex_col().gap_4()
                    .child(ui::bevel(div().h(px(40.)).rounded(px(ui::R_MD)).bg(ui::card()).flex().items_center().gap_2().px_3()
                        .child(icon("search", ui::muted()))
                        .child(div().flex_1().text_sm().child(Input::new(&self.hist_q).appearance(false)))))
                    .child(if empty {
                        card().px_5().py_8().items_center().text_sm().text_color(ui::muted())
                            .child(if q.is_empty() { "Sites you visit will show up here." } else { "No matches." })
                    } else { card().p(px(6.)).children(rows) })
                    .when(pages > 1, |d| d.child(div().flex().items_center().gap_2()
                        .child(div().flex_1().text_sm().text_color(ui::muted()).child(format!("{}–{} of {total}", page * 100 + 1, (page * 100 + 100).min(total))))
                        .when(page > 0, |d| d.child(button(("hist-newer", 0), "Newer").on_click(cx.listener(move |v, _, _, cx| { v.hist_page = page - 1; cx.notify(); }))))
                        .when(page + 1 < pages, |d| d.child(button(("hist-older", 0), "Older").on_click(cx.listener(move |v, _, _, cx| { v.hist_page = page + 1; cx.notify(); }))))))
                    .into_any_element()
            }
            2 => {
                let dir = download_dir();
                let items = DOWNLOADS.with_borrow(|d| d.clone());
                let rows: Vec<_> = items.iter().rev().map(|d| {
                    let status = if d.canceled { "Canceled".to_string() }
                        else if d.done { fmt_size(d.received) }
                        else if d.total > 0 { format!("{} of {}", fmt_size(d.received), fmt_size(d.total)) }
                        else { fmt_size(d.received) };
                    let path = d.path.clone();
                    div().flex().items_center().gap_3().px_3().py_2p5()
                        .child(icon("file", ui::muted()))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap_1()
                            .child(div().truncate().text_sm().text_color(ui::text()).child(d.name.clone()))
                            .when(!d.done && !d.canceled && d.total > 0, |c| c.child(div().h(px(4.)).rounded_full().bg(ui::hover())
                                .child(div().h_full().rounded_full().bg(ui::accent()).w(relative(d.received as f32 / d.total as f32)))))
                            .child(div().text_xs().text_color(ui::muted()).child(status)))
                        .when(d.done, |c| c.child(button(("reveal", d.id as usize), "Show in Finder")
                            .on_click(move |_, _, _| { let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn(); })))
                }).collect();
                let empty = rows.is_empty();
                div().flex().flex_col().gap_4()
                    .child(card().child(setting("Download folder", "Files save here without asking.")
                        .child(div().text_sm().text_color(ui::muted()).truncate().max_w(px(260.)).child(dir.to_string_lossy().replace(&std::env::var("HOME").unwrap_or_default(), "~")))
                        .child(button(("change-folder", 0), "Change…").on_click(cx.listener(|_, _, _, cx| {
                            let pick = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
                            cx.spawn(async move |this, cx| {
                                if let Ok(Ok(Some(paths))) = pick.await {
                                    if let Some(p) = paths.first() { set_pref("downloads", &p.to_string_lossy()); }
                                    this.update(cx, |_, cx| cx.notify()).ok();
                                }
                            }).detach();
                        })))))
                    .child(if empty {
                        card().px_5().py_8().items_center().text_sm().text_color(ui::muted()).child("Files you download will show up here.")
                    } else { card().p(px(6.)).children(rows) })
                    .into_any_element()
            }
            VAULT => {
                use gpui_kit::component::input::Input;
                let note = |t: String| card().px_5().py_8().items_center().text_sm().text_color(ui::muted()).child(t);
                match self.vault_state {
                    2 => {
                        let rows: Vec<_> = self.vault_items.iter().enumerate().map(|(i, (name, origin, user))| {
                            let name = name.clone();
                            div().id(("entry", i)).group("entry").flex().items_center().gap_3().px_3().h(px(48.)).rounded(px(ui::R_MD)).hover(|d| d.bg(ui::hover()))
                                .child(Icon::empty().path("icons/key-round.svg").size_4().text_color(ui::muted()))
                                .child(div().flex_1().min_w_0().flex().flex_col()
                                    .child(div().truncate().text_sm().text_color(ui::text()).child(origin.split("://").nth(1).unwrap_or(origin).to_string()))
                                    .child(div().truncate().text_xs().text_color(ui::muted()).child(if user.is_empty() { "No username".to_string() } else { user.clone() })))
                                .child(div().text_xs().text_color(ui::muted()).child("••••••••"))
                                .child(div().id(("entry-del", i)).square(24.)
                                    .invisible().group_hover("entry", |d| d.visible()).hover(|d| d.bg(ui::press()))
                                    .child(Icon::empty().path("icons/trash.svg").size_3p5().text_color(ui::muted()))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.vault_msg = Some(vault::remove(&name, "user").unwrap_or_else(|e| e));
                                        v.vault_items = vault::entries().unwrap_or_default(); v.vault_has = Some(v.vault_items.iter().map(|x| (x.1.clone(), x.2.clone())).collect());
                                        cx.notify();
                                    })))
                        }).collect();
                        let new = !self.vault_made;
                        let field = |label: &'static str, k: usize| div().flex().flex_col().gap_1p5()
                            .child(div().text_xs().text_color(ui::muted()).child(label))
                            .child(ui::bevel(div().h(px(36.)).rounded(px(ui::R_MD)).bg(ui::hover()).flex().items_center().px_3().text_sm()
                                .child(div().flex_1().child(Input::new(&self.vin[k]).appearance(false)))));
                        div().flex().flex_col().gap_4()
                            .child(div().text_sm().text_color(ui::muted())
                                .child("The agent can fill these on the exact site they're saved for, after you approve with Touch ID. It never sees them."))
                            .child(if rows.is_empty() { note("Nothing saved yet. Add a sign-in below.".into()) } else { card().p(px(6.)).children(rows) })
                            .child(card().p_5().gap_3()
                                .child(div().text_sm().text_color(ui::text()).child("Add a sign-in"))
                                .child(field("Site", 0))
                                .child(div().flex().gap_3().child(div().flex_1().child(field("Username or email", 1))).child(div().flex_1().child(field("Password", 2))))
                                .when(new, |d| d.child(line().my_1())
                                    .child(div().text_xs().text_color(ui::muted()).child("A new vault needs a recovery passphrase: the only way back in if this Mac's key is lost. Maev can't recover it for you."))
                                    .child(div().flex().gap_3().child(div().flex_1().child(field("Recovery passphrase", 3))).child(div().flex_1().child(field("Again", 4)))))
                                .child(div().flex().items_center().gap_3()
                                    .child(div().flex_1().text_xs().text_color(ui::muted()).child(self.vault_msg.clone().unwrap_or_default()))
                                    .child(button(("vault-save", 0), "Save").on_click(cx.listener(|v, _, window, cx| v.save_vault_entry(window, cx))))))
                            .into_any_element()
                    }
                    3 => card().px_5().py_8().items_center().gap_3().text_sm().text_color(ui::muted())
                        .child(self.vault_msg.clone().unwrap_or_default())
                        .child(button(("vault-unlock", 0), "Unlock with Touch ID").on_click(cx.listener(|v, _, _, cx| { v.unlock_vault(cx); cx.notify(); })))
                        .into_any_element(),
                    _ => note("Waiting for Touch ID…".into()).into_any_element(),
                }
            }
            _ => {
                let shield = shield::ON.load(std::sync::atomic::Ordering::Relaxed);
                let protect = card()
                    .child(setting("Block ads, trackers and cookie banners", "Stops them before they load. Pages get faster too.")
                        .child(self.switch("shield", shield).on_click(cx.listener(move |_, _, _, cx| {
                            shield::ON.store(!shield, std::sync::atomic::Ordering::Relaxed);
                            web::set_shield(!shield);
                            set_pref("shield", if shield { "0" } else { "1" });
                            cx.notify();
                        }))));
                let rows: [(&'static str, &'static str); 3] = [
                    ("Cookies and site data", "Signs you out of most sites."),
                    ("Cached images and files", "Frees space; sites may load a little slower next time."),
                    ("Browsing history", "Removes every page from History."),
                ];
                let mut c = card();
                for (i, (title, desc)) in rows.into_iter().enumerate() {
                    if i > 0 { c = c.child(line()); }
                    c = c.child(setting(title, desc).child(if self.cleared[i] {
                        div().text_sm().text_color(ui::muted()).child("Cleared").into_any_element()
                    } else {
                        button(("clear", i), "Clear").on_click(cx.listener(move |v, _, _, cx| {
                            match i {
                                0 => web::clear_cookies(),
                                1 => web::clear_cache(),
                                _ => { v.history.clear(); save_history(&v.history); }
                            }
                            v.cleared[i] = true;
                            cx.notify();
                        })).into_any_element()
                    }));
                }
                div().flex().flex_col().gap_4().child(protect).child(c).into_any_element()
            }
        };
        div().size_full().flex()
            .child(div().id("settings-body").flex_1().overflow_y_scroll().px_10().pt_6().pb_10().flex().flex_col().items_center()
                .child(div().w_full().max_w(px(720.)).flex().flex_col().gap_4()
                    .child(div().flex().items_center().child(div().flex_1().text_xl().text_color(ui::text()).child(SECTIONS[open].0))
                        .when(open == 1 && !self.history.is_empty(), |d| d.child(button(("clear-history", 0), "Clear history")
                            .on_click(cx.listener(|v, _, _, cx| { v.history.clear(); save_history(&v.history); cx.notify(); })))))
                    .child(body)))
    }

    fn start_task(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        sound::play(sound::Cue::Tap);
        // New agent: the text is its job, and its first message. Otherwise the text goes to Maev.
        let i = if std::mem::take(&mut self.creating) { self.tasks.push(runner::create(text, self.ask_first)); self.tasks.len() - 1 } else { 0 };
        self.tasks[i].clone().send_files(text, "", &std::mem::take(&mut self.files));
        self.open_task(i, window, cx);
        self.live = 0;
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.sync_size(window);
        self.reply.update(cx, |r, cx| r.focus(window, cx));
        cx.notify();
    }

    /// Opens or closes the page chat. Open, Maev's tools act on the tab you're looking at.
    fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(h) = self.float {
            // The bar plays its exit, then removes itself and calls bar_closed.
            let _ = h.update(cx, |b, w, cx| b.close(w, cx));
            return;
        }
        if self.bar_shut.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) { return; }
        // Only over a web page: the start page, chat and settings have their own input.
        if self.cur().is_none() || self.chat.is_some() || self.settings.is_some() { return; }
        self.panel = true;
        // Centred on the page, its bottom on the page's bottom edge.
        let b = window.bounds();
        let page_x = b.origin.x + px(SIDE.get());
        let page_w = b.size.width - px(SIDE.get() + INSET);
        let w = px(bar::W).min(page_w - px(24.));
        let at = point(page_x + (page_w - w) / 2., b.origin.y + b.size.height - px(INSET + bar::H));
        let parent = native::content_view(window);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(at, size(w, px(bar::H))))),
            titlebar: None, kind: WindowKind::Floating, focus: true, show: true, is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let me = cx.entity();
        // Opened after this update: the bar's first render reads Maev.
        cx.defer(move |cx| {
            let h = cx.open_window(opts, |window, cx| cx.new(|cx| bar::Bar::new(me.clone(), parent, window, cx))).ok();
            me.update(cx, |m, cx| { m.float = h; cx.notify(); });
        });
        cx.notify();
    }

    /// The bar went away (Esc, ⌃⌥ again): Maev's tools go back to the agent's own tab.
    fn bar_closed(&mut self, cx: &mut Context<Self>) {
        self.bar_shut = Some(Instant::now());
        self.panel = false;
        self.float = None;
        cx.notify();
    }

    /// The bar's Enter: your words to Maev, with the page you're on. False while Maev is still busy.
    fn ask_bar(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let t = self.tasks[0].clone();
        if t.state().running { return false; }
        self.drive_tab = self.cur().cloned();
        web::set_drive(self.drive_tab.clone());
        // The page state rides along with the message, so the agent's first turn acts instead of looking.
        let (text, ctx) = (text.to_string(), self.page_context(0));
        std::thread::spawn(move || {
            let ctx = if ctx.is_empty() { ctx } else { format!("{ctx}\n{}", script::state(&t)) };
            t.send_with(&text, &ctx);
        });
        cx.notify();
        true
    }

    /// What the agent is told about your tab when you write from the page chat (hidden from the chat).
    fn page_context(&self, i: usize) -> String {
        if !(self.panel && i == 0) { return String::new(); }
        let p = self.info(self.cur());
        if !p.url.starts_with("http") { return String::new(); }
        format!("[Context: I'm looking at \"{}\" ({}) in my tab. Your browser tools act on that tab now, so \"this page\" means it. \
                 Its page state is below, so act right away. To write in a Google Doc, Sheet or other editor, use input_text without index: it works there.]", p.title, p.url)
    }

    /// On/off switch with a sliding knob; the caller adds its on_click.
    fn switch(&self, id: &'static str, on: bool) -> Stateful<Div> {
        div().id(id).relative().w(px(36.)).h(px(20.)).rounded_full().bg(ui::press())
            .on_mouse_down(MouseButton::Left, move |_, _, _| sound::play(if on { sound::Cue::ToggleOff } else { sound::Cue::ToggleOn }))
            .child(div().absolute().size_full().rounded_full().bg(ui::accent()).opacity(self.motion.to(id, 1, on as u8 as f32, motion::SLIDE)))
            .child(ui::bevel(div().absolute().top(px(2.)).left(px(2. + self.motion.to(id, 0, if on { 16. } else { 0. }, motion::SLIDE)))
                .size(px(16.)).rounded_full().bg(rgb(0xFFFFFF))))
    }

    /// Model and effort pickers. `up`: menus open above (the chat's prompt bar sits at the bottom).
    /// In the chat (`up`) it is just the model's logo; its one menu holds both model and effort.
    fn picker(&self, up: bool, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::Icon;
        let icon = |name: &str, c: Rgba| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(c);
        let (name, _, openai, _) = MODELS[self.model];
        let chip = |id: &'static str, open: bool| div().id(id).flex().items_center().gap_1p5().px_2().h(px(30.)).rounded(px(ui::R_SM)).text_sm()
            .text_color(if open { ui::text() } else { ui::muted() }).hover(|d| d.bg(ui::hover()).text_color(ui::text())).when(open, |d| d.bg(ui::hover()));
        let e = self.motion.to("menu", 0, (self.menu > 0) as u8 as f32, motion::SLIDE * 0.7);
        let item = |id: (&'static str, usize), _on: bool, ok: bool| div().id(id).flex().items_center().gap_2p5().px_3().h(px(36.)).rounded(px(ui::R_SM)).text_sm()
            .text_color(if ok { ui::text() } else { ui::muted() }).when(ok, |d| d.cursor_pointer().hover(|d| d.bg(ui::hover())));
        let menu = (self.menu > 0).then(|| {
            let efforts = || EFFORTS.iter().enumerate().map(|(i, (n, _))| item(("effort", i), i == self.effort, true)
                .child(div().flex_1().child(*n))
                .when(i == self.effort, |d| d.child(icon("check", ui::accent())))
                .on_click(cx.listener(move |v, _, _, cx| v.pick(None, Some(i), cx)))
                .into_any_element());
            let mut list: Vec<AnyElement> = if self.menu == 1 {
                MODELS.iter().enumerate().map(|(i, (n, _, oa, ok))| item(("model", i), i == self.model, *ok)
                    .child(img(orb::brand(*oa, ui::dark())).size_4().flex_none().opacity(if *ok { 1. } else { 0.5 }))
                    .child(div().flex_1().child(*n))
                    .when(!ok, |d| d.child(div().text_xs().text_color(ui::muted()).child("Soon")))
                    .when(i == self.model, |d| d.child(icon("check", ui::accent())))
                    .when(*ok, |d| d.on_click(cx.listener(move |v, _, _, cx| v.pick(Some(i), None, cx))))
                    .into_any_element()).collect()
            } else { efforts().collect() };
            if up {
                list.push(div().mx_2().my_1().h(px(1.)).bg(ui::hairline()).into_any_element());
                list.push(div().px_3().pt_1().pb_0p5().text_xs().text_color(ui::muted()).child("Effort").into_any_element());
                list.extend(efforts());
            }
            let left = if self.menu == 1 { 0. } else { 140. };
            deferred(ui::overlay(div().id("picker-menu").absolute().when(!up, |d| d.left(px(left))).when(up, |d| d.right_0()).w(px(220.)).p_1().rounded(px(ui::R_LG)).bg(ui::card()).flex().flex_col()
                .opacity(e).when(up, |d| d.bottom(px(38. + (1. - e) * -8.))).when(!up, |d| d.top(px(38. + (1. - e) * -8.)))
                .occlude().children(list)
                .on_mouse_down_out(cx.listener(|v, _, _, cx| { v.menu = 0; v.menu_shut = Some(Instant::now()); cx.notify(); })))).with_priority(1)
        });
        div().relative().flex().items_center().gap_1()
            .child(chip("pick-model", self.menu == 1).child(img(orb::brand(openai, ui::dark())).size_4())
                .when(!up, |d| d.child(name).child(icon("chevron-down", ui::muted()).size_3p5()))
                .on_click(cx.listener(|v, _, _, cx| { if !v.just_shut() { v.menu = 1; } cx.notify(); })))
            .when(!up, |d| d.child(chip("pick-effort", self.menu == 2).child(EFFORTS[self.effort].0).child(icon("chevron-down", ui::muted()).size_3p5())
                .on_click(cx.listener(|v, _, _, cx| { if !v.just_shut() { v.menu = 2; } cx.notify(); }))))
            .when_some(menu, |d, m| d.child(m))
    }

    /// Toolbar download button, shown once something was downloaded; opens the last 5 with a way to Finder.
    fn downloads_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let busy = DOWNLOADS.with_borrow(|d| { if d.is_empty() { None } else { Some(d.iter().any(|d| !d.done && !d.canceled)) } })?;
        use gpui_kit::component::Icon;
        Some(div().id("downloads").square(30.).cursor_pointer()
            .hover(|d| d.bg(ui::hover_strong())).when(self.dl_open, |d| d.bg(ui::hover()))
            .child(Icon::empty().path("icons/download.svg").size_4().text_color(if busy { ui::accent() } else { ui::muted() }))
            .on_click(cx.listener(|v, _, window, cx| v.open_downloads(window, cx))))
    }

    /// The recent-downloads list, in its own small window: the page's native view would cover anything drawn here.
    fn open_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dl_open || self.just_shut() { return; }
        let n = DOWNLOADS.with_borrow(|d| d.len().min(5)) as f32;
        let b = window.bounds();
        let (w, h) = (px(DlMenu::W), px(84. + n * 52.));
        let at = point(b.origin.x + b.size.width - w - px(INSET + 12.), b.origin.y + px(self.top() - 6.));
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(at, size(w, h)))),
            titlebar: None, kind: WindowKind::PopUp, focus: true, show: true, is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let me = cx.entity().downgrade();
        self.dl_open = true;
        cx.defer(move |cx| { let _ = cx.open_window(opts, |window, cx| cx.new(|cx| DlMenu::new(me, window, cx))); });
        cx.notify();
    }

    /// Asks for Touch ID, then lists the vault. Off the main thread: the prompt waits for the human.
    fn unlock_vault(&mut self, cx: &mut Context<Self>) {
        self.vault_state = 1;
        let task = cx.background_executor().spawn(async move {
            vault::touch_id("open your Maev vault").map_err(|e| format!("Not unlocked: {e}"))?;
            vault::entries()
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |v, cx| {
                if v.vault_state != 1 { return; } // left the screen meanwhile
                match r {
                    Ok(items) => { v.vault_has = Some(items.iter().map(|x| (x.1.clone(), x.2.clone())).collect()); (v.vault_state, v.vault_items, v.vault_msg, v.vault_made) = (2, items, None, vault::exists()); }
                    Err(e) => { v.vault_state = 3; v.vault_msg = Some(e); }
                }
                cx.notify();
            }).ok();
        }).detach();
        vault::log("user", "", "", "opened the vault screen");
    }

    /// Opens the Vault screen, with the site field set to the page you were on.
    fn open_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.info(self.page_browser().as_ref());
        if let Some(o) = vault::origin_of(&cur.url) { self.vin[0].update(cx, |i, cx| i.set_value(o, window, cx)); }
        self.settings = Some(VAULT);
        self.sync_size(window);
        cx.notify();
    }

    fn save_vault_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let val = |k: usize, cx: &App| self.vin[k].read(cx).value().to_string();
        let (site, user) = (val(0, cx), val(1, cx).trim().to_string());
        let secret = zeroize::Zeroizing::new(val(2, cx));
        let new = !self.vault_made;
        let (pass, again) = (zeroize::Zeroizing::new(val(3, cx)), zeroize::Zeroizing::new(val(4, cx)));
        let host = vault::origin_of(&site).map(|o| o.split("://").nth(1).unwrap_or("").to_string()).unwrap_or_default();
        let name = if user.is_empty() { host } else { format!("{user} on {host}") };
        let r = if new && *pass != *again { Err("The recovery passphrases differ.".to_string()) }
            else { vault::put(&name, &site, &user, secret, new.then_some(pass.as_str()), "user") };
        match r {
            Ok(m) => {
                for k in 1..5 { self.vin[k].update(cx, |i, cx| i.set_value("", window, cx)); }
                self.vault_items = vault::entries().unwrap_or_default(); self.vault_has = Some(self.vault_items.iter().map(|x| (x.1.clone(), x.2.clone())).collect());
                self.vault_msg = Some(m);
                self.vault_made = true;
            }
            Err(e) => self.vault_msg = Some(e),
        }
        cx.notify();
    }

    /// Pins or unpins the current page.
    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let cur = self.info(self.page_browser().as_ref());
        if !cur.url.starts_with("http") { return; }
        if let Some(k) = self.pins.iter().position(|p| p.0 == cur.url) { self.pins.remove(k); }
        else { self.pins.push((cur.url.clone(), if cur.title.is_empty() { domain(&cur.url).to_string() } else { cur.title }, cur.icon)); }
        set_pref("pins", &serde_json::to_string(&self.pins).unwrap_or_default());
        cx.notify();
    }

    fn just_shut(&self) -> bool { self.menu_shut.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) }

    /// A new model or effort: saved, and used from each idle agent's next message (its chat resumes).
    fn pick(&mut self, model: Option<usize>, effort: Option<usize>, cx: &mut Context<Self>) {
        if let Some(m) = model { self.model = m; set_pref("model", MODELS[m].1); }
        if let Some(e) = effort { self.effort = e; set_pref("effort", EFFORTS[e].1); }
        runner::set_pick(MODELS[self.model].1, EFFORTS[self.effort].1);
        for t in &self.tasks { t.restart(); }
        self.menu = 0;
        cx.notify();
    }

    /// The start page, set to make a new agent from what you type.
    fn new_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask = true;
        self.creating = true;
        if self.home() { self.activate(self.active, window, cx) } else { self.new_tab(window, cx) }
    }

    /// Deletes agent `i` (its folder goes to agents/.trash) and renumbers what pointed past it.
    fn delete_agent(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.tasks.remove(i);
        runner::remove(&t);
        let shift = |x: Option<usize>| match x { Some(k) if k == i => None, Some(k) if k > i => Some(k - 1), x => x };
        for x in self.tab_task.iter_mut() { *x = shift(*x); }
        self.chat = shift(self.chat);
        self.toasts.list.retain(|x| x.task != Some(i));
        for x in self.toasts.list.iter_mut() { x.task = shift(x.task); }
        self.del_ask = None;
        self.sync_size(window);
        cx.notify();
    }

    /// After the agent moves: the agent's site for its tab, a picture per finished browse step, toasts.
    fn watch_tasks(&mut self, cx: &mut Context<Self>) {
        let pages = std::mem::take(&mut *IMPORTED.lock().unwrap());
        if !pages.is_empty() {
            let have: std::collections::HashSet<String> = self.history.iter().map(|v| v.url.clone()).collect();
            self.history.extend(pages.into_iter().filter(|p| !have.contains(&p.1))
                .map(|(time, url, title)| Visit { time, url, title, icon: String::new() }));
            self.history.sort_by_key(|v| v.time);
            let n = self.history.len();
            if n > 5000 { self.history.drain(..n - 5000); }
            save_history(&self.history);
        }
        let visible = self.task_here();
        for (k, t) in self.tasks.clone().iter().enumerate() {
            let st = t.state();
            let (was, seen, asked) = self.prev.get(&t.id).copied().unwrap_or((false, 0, false));
            if st.running || was {
                let agent = web::agent_tab().map(|t| t.identifier());
                if let Some(p) = PAGES.with_borrow(|p| agent.and_then(|a| p.get(&a).cloned())).filter(|p| p.url.starts_with("http") && !web::driving()) {
                    if !p.icon.is_empty() && !self.icons.contains_key(&p.icon) { self.fetch_icon(p.icon.clone(), cx); }
                    let moved = p.url != self.agent_url;
                    self.agent_url = p.url.clone();
                    self.task_site.insert(t.id, p);
                    // The page the agent works in is a tab (one agent browser: the latest agent's page).
                    match self.tab_task.iter().position(|x| x.is_some()) {
                        Some(tab) => self.tab_task[tab] = Some(k),
                        None if moved => { self.tabs.push(None); self.tab_task.push(Some(k)); self.asleep.push(None); self.used.push(now_secs()); }
                        None => {}
                    }
                }
                for (n, s) in st.steps.iter().enumerate().skip(seen) {
                    if let runner::Step::Tool { kind: "browse", done: true, .. } = s {
                        if !self.shots.contains_key(&(t.id, n)) { if let Some(img) = agent_shot() { self.shots.insert((t.id, n), img.clone()); self.last_shot = Some(img); } }
                        // Each is a full page picture in memory: keep the latest steps' only.
                        if self.shots.len() > 60 { if let Some(k) = self.shots.keys().min().copied() { self.shots.remove(&k); } }
                    }
                }
            }
            let done = st.steps.iter().filter(|s| !matches!(s, runner::Step::Tool { done: false, .. })).count();
            let now = (st.running, if st.running { done } else { st.steps.len() }, st.approval.is_some());
            if visible != Some(k) {
                if now.2 && !asked && !self.panel { self.toasts.push("hand", format!("{} needs your OK", t.title), "Open to allow or deny".into(), Some(k)); }
            }
            if was && !now.0 { sound::play(if st.error.is_some() { sound::Cue::Error } else { sound::Cue::Success }); }
            drop(st);
            self.prev.insert(t.id, now);
        }
    }

    /// The agent's working page as a real page: the same size and input as any tab (clicks, typing,
    /// scrolling go to the agent's browser), with a floating way back to the agent's chat.
    fn agent_page(&mut self, _k: usize, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // The agent's web view sits here (placed by sync_size); input goes straight to it.
        let (w, h, _) = VIEW.get();
        div().w(px(w as f32)).h(px(h as f32))
    }

    /// Bencho's Toast stack, in the sidebar (web pages draw above the app's own layers).
    fn toast_stack(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        use gpui_kit::component::Icon;
        if self.toasts.list.is_empty() { return None; }
        let n = self.toasts.list.len().min(3);
        let h = if self.toasts.open { n as f32 * (blocks::TOAST_H + 8.) } else { blocks::TOAST_H + 20. };
        let cards: Vec<_> = self.toasts.shown().map(|(depth, t)| {
            let (id, task) = (t.id, t.task);
            let shrink = if self.toasts.open { 0. } else { depth as f32 * 8. };
            ui::bevel(div().id(("toast", id)).absolute().left(px(shrink)).right(px(shrink)).top(px(t.y.pos.max(0.))).h(px(blocks::TOAST_H))
                .rounded(px(ui::R_LG)).bg(ui::card()).px_3().flex().items_center().gap_3().cursor_pointer()
                .opacity(if self.toasts.open || depth == 0 { 1. } else { 0.6 }))
                .child(Icon::empty().path(format!("icons/{}.svg", t.icon)).size_4().text_color(ui::accent()))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().text_sm().text_color(ui::text()).truncate().child(t.title.clone()))
                    .child(div().text_xs().text_color(ui::muted()).truncate().child(t.body.clone())))
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.toasts.dismiss(id);
                    if let Some(k) = task { v.open_task(k, window, cx); }
                    cx.notify();
                }))
        }).collect::<Vec<_>>().into_iter().rev().collect();
        Some(div().id("toasts").relative().w_full().h(px(h)).mb_2()
            .on_hover(cx.listener(|v, on: &bool, _window, cx| { v.toasts.open = *on; cx.notify(); }))
            .children(cards))
    }

    /// A task: the chat (centred), the live agent tab as a popup you can move, collapse or close (with a
    /// replay of its steps), approvals, and the prompt bar locked to the bottom.
    fn task_page(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{Icon, input::Input};
        let icon = |name: &str, c: Rgba| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(c);
        let white = rgb(0xFFFFFF);
        let task = self.tasks[i].clone();
        let tid = task.id;
        let st = task.state();
        if st.steps.len() != self.seen_steps { self.seen_steps = st.steps.len(); self.steps_scroll.scroll_to_bottom(); }
        // Entrances: steps that appear while the task runs fade and rise in; opened details likewise.
        let mut anim = false;
        if st.running { for k in 0..st.steps.len() { self.born.entry((tid, k)).or_insert_with(Instant::now); } }
        let ease = |at: Option<&Instant>, secs: f32, anim: &mut bool| at.map_or(1., |t| {
            let x = (t.elapsed().as_secs_f32() / secs).min(1.);
            if x < 1. { *anim = true; }
            motion::ease(x)
        });
        let enter = |d: Div, e: f32| d.opacity(e).mt(px((1. - e) * 10.));
        let spin = |c: Rgba| svg().path("icons/loader-circle.svg").size_4().flex_none().text_color(c)
            .with_transformation(Transformation::rotate(radians((std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() % 1000) as f32 / 1000. * std::f32::consts::TAU)));
        let shot_steps: Vec<usize> = (0..st.steps.len()).filter(|k| self.shots.contains_key(&(tid, *k))).collect();

        // ---- steps: what was said and done, in plain words (no code, no page dumps) ----
        // A tool step joins the next one with a line that grows down as that step arrives.
        let joins: Vec<bool> = (0..st.steps.len()).map(|k| matches!(st.steps.get(k + 1), Some(runner::Step::Tool { .. }))).collect();
        let turn_from = st.steps.iter().rposition(|s| matches!(s, runner::Step::User(_))).map_or(0, |i| i + 1);
        let narration: Vec<bool> = (0..st.steps.len()).map(|k| matches!(st.steps[k], runner::Step::Text(_)) && (
            (st.running && k >= turn_from)
            || st.steps[k + 1..].iter().take_while(|s| !matches!(s, runner::Step::User(_))).any(|s| matches!(s, runner::Step::Tool { .. })))).collect();
        let site_fav = self.task_site.get(&tid).and_then(|p| self.icons.get(&p.icon).cloned().flatten());
        let steps: Vec<AnyElement> = st.steps.iter().enumerate().map(|(k, s)| match s {
            // Your message rises from the prompt bar into place.
            runner::Step::User(t) => {
                let e = ease(self.born.get(&(tid, k)), motion::ENTER * 1.3, &mut anim);
                div().flex().justify_end().opacity(e).mt(px((1. - e) * 90.))
                    .child(div().max_w(px(560.)).px_4().py_2().rounded(px(ui::R_XL)).bg(ui::hover_strong()).text_base().text_color(ui::text()).child(t.clone()))
                    .into_any_element()
            }
            runner::Step::Text(t) if narration[k] => {
                let line = t.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
                enter(div(), ease(self.born.get(&(tid, k)), motion::ENTER, &mut anim)).pl(px(34.)).text_sm().text_color(ui::muted()).truncate().child(line).into_any_element()
            }
            runner::Step::Text(t) => {
                // Streamed text: show it a little behind the model, catching up smoothly.
                let len = t.chars().count() as f32;
                let shown = self.reveal.entry((tid, k)).or_insert(if self.born.contains_key(&(tid, k)) { 0. } else { len });
                if *shown < len { *shown = (*shown + self.dt * (90f32).max((len - *shown) * 5.)).min(len); anim = true; }
                let text: String = t.chars().take(*shown as usize).collect();
                enter(div(), ease(self.born.get(&(tid, k)), motion::ENTER, &mut anim)).text_sm().line_height(px(23.)).text_color(ui::text())
                    .child(gpui_kit::component::text::TextView::markdown(("md", tid * 100_000 + k), text).style(md_style())).into_any_element()
            }
            runner::Step::Tool { icon: ic, label, items, done, error, kind, .. } => {
                let open = self.open_steps.contains(&(tid, k));
                let shot = self.shots.get(&(tid, k)).cloned();
                let has = !items.is_empty() || shot.is_some();
                let mark = if *error { "circle-x" } else { ic };
                let born = ease(self.born.get(&(tid, k)), motion::ENTER, &mut anim);
                let line = if joins[k] { ease(self.born.get(&(tid, k + 1)), motion::ENTER * 1.4, &mut anim) } else { 0. };
                let opened_at = self.opened.get(&(tid, k)).copied();
                if !done { anim = true; }
                // Rows of an opened step come in one after another.
                let mut row_e = |n: usize| opened_at.map_or(1., |t| {
                    let x = ((t.elapsed().as_secs_f32() - n as f32 * 0.07) / motion::ENTER).clamp(0., 1.);
                    if x < 1. { anim = true; }
                    motion::ease(x)
                });
                let card_e = row_e(0);
                // "Searched memory for X": the subject in blue.
                let (head, tail) = match label.split_once(" for ") { Some((h, t)) if *kind == "recall" => (format!("{h} for "), t.to_string()), _ => (label.clone(), String::new()) };
                let rows: Vec<AnyElement> = items.iter().enumerate().map(|(n, (t, note))| {
                    // Memory rows: where it was saved, then the fact. Action rows: an icon for the verb.
                    let (title, sub, ico) = if *kind == "recall" {
                        if note.is_empty() { (t.clone(), String::new(), "book-open") } else { (format!("{note}.md"), t.clone(), "file-text") }
                    } else {
                        let v = t.split(' ').next().unwrap_or("");
                        (t.clone(), String::new(), match v { "Opened" => "globe", "Clicked" => "mouse-pointer-click", "Typed" | "Pressed" => "keyboard",
                            "Chose" => "list-checks", "Scrolled" => "arrow-down-up", "Went" => "undo-2", "Looked" => "eye", "Couldn't" => "circle-x", _ => "dot" })
                    };
                    let e = row_e(n + 1);
                    let fav = (ico == "globe").then(|| site_fav.clone()).flatten();
                    div().flex().items_center().gap_3().px_4().h(px(44.)).opacity(e).ml(px((1. - e) * 12.))
                        .child(match fav { Some(f) => img(f).size_4().flex_none().into_any_element(), None => icon(ico, ui::muted()).flex_none().into_any_element() })
                        .child(div().flex_none().max_w(px(320.)).truncate().text_base().text_color(ui::text()).child(title))
                        .when(!sub.is_empty(), |d| d.child(div().flex_1().min_w_0().truncate().text_base().text_color(ui::muted()).child(sub)))
                        .into_any_element()
                }).collect();
                enter(div(), born).flex().gap_3()
                    // Timeline rail: the step's icon, and the line down to the next step.
                    .child(div().w(px(22.)).flex_none().flex().flex_col().items_center()
                        .child(div().h(px(32.)).flex().items_center()
                            .child(if !done { spin(ui::muted()).into_any_element() } else { icon(mark, if *error { ui::danger() } else { ui::muted() }).size(px(18.)).into_any_element() }))
                        .when(joins[k], |d| d.child(div().flex_1().w_full().flex().justify_center()
                            .child(div().w(px(1.5)).h(relative(line)).rounded_full().bg(ui::hairline())))))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap_2().pb(px(if joins[k] { 10. } else { 4. }))
                        .child(div().id(("step", k)).h(px(32.)).flex().items_center().gap_2().text_base()
                            // Long labels (a remembered fact, a long URL) end in "…" instead of running off the window.
                            .child(div().min_w_0().truncate().text_color(if *done { ui::muted() } else { ui::text() }).child(head))
                            .when(!tail.is_empty(), |d| d.child(div().min_w_0().truncate().text_color(ui::accent()).child(tail)))
                            .when(has, |d| d.child(icon(if open { "chevron-up" } else { "chevron-down" }, ui::muted())))
                            .when(has, |d| d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                                if !v.open_steps.remove(&(tid, k)) { v.open_steps.insert((tid, k)); v.opened.insert((tid, k), Instant::now()); }
                                cx.notify();
                            }))))
                        .when(open, |d| d
                            .when(!rows.is_empty(), |d| d.child(ui::bevel(div().max_w(px(680.)).py_1().rounded(px(ui::R_LG)).bg(ui::card()).flex().flex_col()
                                .opacity(card_e).mt(px((1. - card_e) * 8.)).children(rows))))
                            .when_some(shot, |d, s| d.child(ui::bevel(div().w(px(560.)).h(px(350.)).rounded(px(ui::R_LG)).overflow_hidden().bg(ui::card())
                                .opacity(card_e).mt(px((1. - card_e) * 8.)).child(img(s).w(px(560.)).h(px(350.))))))))
                    .into_any_element()
            }
        }).collect();
        if anim { window.request_animation_frame(); }
        let approval = st.approval.as_ref().map(|(w, strong, _)| (w.clone(), *strong));
        let running = st.running;
        let error = st.error.clone();
        let retry = st.status.clone();
        let working = st.started.filter(|_| running).map(|t| t.elapsed().as_secs());
        let ctx_tokens = st.context;
        drop(st);

        // ---- Rolling counter: the working timer ----
        let timer = working.map(|s| format!("{}m {:02}s", s / 60, s % 60));
        if let Some(t) = &timer { if self.roll_timer.set(t, true) { window.request_animation_frame(); } }

        // ---- Context meter: used / 200K, fixed part vs conversation, the auto-compact mark ----
        const WINDOW_K: f32 = 200.;
        let used = ctx_tokens as f32 / 1000.;
        let fixed = (runner::base_tokens(&task.dir) as f32 / 1000.).min(used);
        let ctx_txt = format!("{used:.1}K");
        if self.roll_ctx.set(&ctx_txt, used >= self.ctx_shown) { window.request_animation_frame(); }
        self.ctx_shown = used;
        // A small ring in the prompt bar; hover for the numbers, click to compact when idle.
        let can_compact = !running && used > 20.;
        let tip = format!("{used:.1}K of 200K context used\nSetup {fixed:.1}K, chat {:.1}K\nCompacts on its own at 150K{}", used - fixed,
            if can_compact { "\nClick to compact now" } else { "" });
        let pct = ((used / WINDOW_K) * 100.).round().clamp(2., 100.) as u32;
        let meter = (ctx_tokens > 0).then(|| div().id("ctx-meter").flex_none().size(px(28.)).rounded_full().flex().items_center().justify_center()
            .hover(|d| d.bg(ui::hover()))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .child(img(orb::ring(pct, ui::dark())).size(px(16.)))
            .when(can_compact, |d| d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| { v.tasks[i].compact(); cx.notify(); }))));

        // ---- approval: a click for ordinary steps, Slide to confirm for pay/send/delete ----
        if let Some((what, _)) = &approval { if &self.slide_for != what { self.slide = Default::default(); self.slide_for = what.clone(); } }
        if self.slide.done.is_some_and(|t| t.elapsed() > Duration::from_millis(450)) {
            self.tasks[i].answer(true);
            self.slide = Default::default();
        }
        let btn = |id: &'static str, t: &'static str, primary: bool| {
            let d = div().id(id).px_4().h(px(30.)).rounded(px(ui::R_SM)).flex().items_center().text_sm().child(t);
            if primary { d.bg(ui::accent()).text_color(white) } else { ui::bevel(d.bg(ui::card()).text_color(ui::text())) }
        };
        let (hx, hw) = self.slide.handle();
        let slid = self.slide.done.is_some();
        let slide = div().relative().flex_none().w(px(blocks::SLIDE_W)).h(px(blocks::SLIDE_H)).rounded_full().bg(ui::hover_strong()).overflow_hidden()
            .child(div().absolute().left(px(blocks::SLIDE_PAD)).top(px(blocks::SLIDE_PAD)).h(px(blocks::SLIDE_GRIP)).w(px(hx + hw)).rounded_full().bg(ui::accent_soft()))
            .child(div().absolute().left_0().top_0().size_full().flex().items_center().justify_center().text_sm().text_color(ui::muted())
                .opacity(self.slide.label_alpha()).child(if slid { "" } else { "Slide to allow" }))
            .child(div().id("slide-grip").absolute().left(px(blocks::SLIDE_PAD + hx)).top(px(blocks::SLIDE_PAD)).w(px(hw)).h(px(blocks::SLIDE_GRIP))
                .rounded_full().bg(ui::accent()).flex().items_center().justify_center().gap_2().text_sm().text_color(white).cursor_grab()
                .child(icon(if slid { "check" } else { "arrow-right" }, white)).when(slid, |d| d.child("Allowed"))
                .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, cx| { v.slide.press(f32::from(e.position.x)); cx.notify(); })));
        let ask_card = approval.map(|(what, strong)| ui::bevel(div().p_4().rounded(px(ui::R_LG)).bg(ui::card()).flex().flex_col().gap_3())
            .child(div().flex().items_center().gap_3()
                .child(icon("hand", ui::accent()))
                .child(div().flex_1().text_sm().text_color(ui::text()).child(format!("Maev wants to: {what}"))))
            .child(div().flex().items_center().gap_3()
                .when(strong, |d| d.child(slide))
                .when(!strong, |d| d.child(btn("allow", "Allow", true).on_click(cx.listener(move |v, _, _, cx| { v.tasks[i].answer(true); cx.notify(); }))))
                .child(btn("deny", "Don't allow", false).on_click(cx.listener(move |v, _, _, cx| { v.tasks[i].answer(false); cx.notify(); })))));

        let column = div().id("steps").flex_1().min_w_0().overflow_y_scroll().track_scroll(&self.steps_scroll).px_10().pt_6().pb_6()
            .child(div().w_full().max_w(px(760.)).mx_auto().flex().flex_col().gap_4()
                .child(div().flex().items_center().gap_2().child(img(orb::image(task.color)).size(px(22.)))
                    .child(div().flex_1().text_lg().text_color(ui::text()).child(task.title.clone()))
                    )
                .children(steps)
                .when_some(ask_card, |d, c| d.child(c))
                .when_some(timer.clone(), |d, t| d.child(div().flex().items_center().gap_1().text_sm().text_color(ui::muted())
                    .child("Working for").child(rolled(&self.roll_timer, &t, 20.))
                    .when_some(retry, |d, r| d.child(format!("· {r}")))))
                .when_some(error, |d, e| d.child(div().text_sm().text_color(ui::danger()).child(e))));

        // ---- the agent's tab: live, or a step of its run (Bencho's Step player) ----
        let frame = self.last_shot.clone();
        let info = self.task_site.get(&tid).cloned().or_else(|| PAGES.with_borrow(|p| web::agent_tab().and_then(|a| p.get(&a.identifier()).cloned()))).unwrap_or_default();
        let fav = self.icons.get(&info.icon).cloned().flatten();
        let count = shot_steps.len();
        let fill = self.player.step(count);
        if self.player.playing() { window.request_animation_frame(); }
        let replay = self.player.at.and_then(|a| shot_steps.get(a)).and_then(|k| self.shots.get(&(tid, *k)).cloned());
        let mini = |id: &'static str, name: &'static str| div().id(id).square(24.)
            .hover(|d| d.bg(ui::hover_strong())).child(icon(name, ui::muted()).size_3p5());
        let collapsed = self.live == 1;
        let url = info.url.clone();
        let title = if info.title.is_empty() { page::domain(&info.url) } else { info.title.clone() };
        let at = self.player.at;
        let live = frame.filter(|_| self.live < 2).map(|buf| ui::bevel(div().w(px(384.)).rounded(px(ui::R_LG)).bg(ui::card()).overflow_hidden().flex().flex_col()
            .child(div().id("live-head").h(px(38.)).pl_3().pr_1p5().flex().items_center().gap_2().text_sm().text_color(ui::text()).cursor_grab()
                .on_mouse_down(MouseButton::Left, cx.listener(|v, e: &MouseDownEvent, _, _| v.live_drag = Some((e.position, v.live_at))))
                .child(match fav { Some(f) => img(f).size_4().into_any_element(), None => icon("globe", ui::muted()).into_any_element() })
                .child(div().flex_1().truncate().child(title))
                // Go to the real page in a tab of your own (it shares the agent's sign-ins).
                .when(url.starts_with("http"), |d| d.child(mini("live-open-tab", "external-link")
                    .on_click(cx.listener(move |v, _, window, cx| { cx.stop_propagation(); v.new_tab(window, cx); v.open_url(&url, window, cx); }))))
                .child(mini("live-collapse", if collapsed { "chevron-down" } else { "chevron-up" })
                    .on_click(cx.listener(|v, _, _, cx| { v.live = if v.live == 1 { 0 } else { 1 }; cx.notify(); })))
                .child(mini("live-close", "x").on_click(cx.listener(|v, _, _, cx| { v.live = 2; cx.notify(); }))))
            .when(!collapsed, |d| d
                .child(match replay {
                    Some(s) => img(s).w(px(384.)).h(px(240.)).into_any_element(),
                    None => img(buf).w(px(384.)).h(px(240.)).into_any_element(),
                })
                .when(count > 0, |d| d.child(div().h(px(36.)).px_2().flex().items_center().gap_2()
                    .child(mini("play", if self.player.playing() { "pause" } else { "play" })
                        .on_click(cx.listener(move |v, _, _, cx| { if v.player.playing() { v.player.pause() } else { v.player.play(count) } cx.notify(); })))
                    .child(div().flex_1().flex().items_center().gap(px(blocks::STEP_GAP)).children((0..count).map(|n| {
                        let cur = at == Some(n);
                        div().id(("dot", n)).h(px(blocks::STEP_DOT)).w(px(if cur { blocks::STEP_BAR } else { blocks::STEP_DOT })).rounded_full()
                            .bg(ui::hover_strong()).overflow_hidden()
                            .when(cur, |d| d.child(div().h_full().w(px(blocks::STEP_BAR * if self.player.playing() { fill } else { 1. })).bg(ui::text())))
                            .on_click(cx.listener(move |v, _, _, cx| { v.player.pick(Some(n)); cx.notify(); }))
                    })))
                    .child(div().id("live-now").px_2().h(px(22.)).rounded(px(ui::R_XS)).flex().items_center().text_xs()
                        .text_color(if at.is_none() { ui::accent() } else { ui::muted() }).child("Live")
                        .on_click(cx.listener(|v, _, _, cx| { v.player.pick(None); cx.notify(); }))))))));
        let reopen = (self.live == 2).then(|| ui::bevel(mini("live-reopen", "globe").size(px(32.)).rounded(px(ui::R_SM)).bg(ui::card()))
            .on_click(cx.listener(|v, _, _, cx| { v.live = 0; cx.notify(); })));
        let busy = running;
        let (right, top) = self.live_at;
        // Fills the space under the toolbar exactly, so the prompt bar stays locked to the bottom.
        div().flex_1().min_h_0().w_full().flex().flex_col()
            // Drags (the popup, the slide) follow the mouse anywhere over the task and end on release.
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if v.slide.grab.is_some() { v.slide.drag(f32::from(e.position.x)); cx.notify(); }
                let Some((from, (r0, t0))) = v.live_drag else { return };
                if !e.dragging() { v.live_drag = None; return; }
                v.live_at = ((r0 - f32::from(e.position.x - from.x)).max(0.), (t0 + f32::from(e.position.y - from.y)).max(0.));
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, cx| { v.live_drag = None; v.slide.release(); cx.notify(); }))
            .child(div().flex_1().min_h_0().flex().relative()
                .child(column)
                // Soft fade into the reply bar instead of a hard cut (gpui has no backdrop blur).
                .child(div().absolute().bottom_0().left_0().right_0().h(px(56.)).bg({
                    let c: Hsla = ui::surface().into();
                    linear_gradient(180., linear_color_stop(Hsla { a: 0., ..c }, 0.), linear_color_stop(c, 1.))
                }))
                .child(div().absolute().top(px(top)).right(px(right)).when_some(live, |d, l| d.child(l)).when_some(reopen, |d, r| d.child(r))))
            .child(div().flex_none().px_10().pb_4().pt_2().flex().flex_col().items_center().gap_2()
                .when_some(self.attached(cx), |d, c| d.child(c))
                .child(ui::bevel(div().w_full().max_w(px(760.)).h(px(52.)).rounded_full().bg(ui::card()).flex().items_center().gap_3().pl_5().pr(px(8.)))
                    .child(div().flex_1().text_sm().child(Input::new(&self.reply).appearance(false)))
                    .when_some(meter, |d, m| d.child(m))
                    .child(self.picker(true, cx))
                    .child(div().id("stop-send").size(px(36.)).rounded_full().flex().items_center().justify_center()
                        .bg(if busy { ui::text() } else { ui::hover() })
                        .child(icon(if busy { "square" } else { "arrow-up" }, if busy { ui::card() } else { ui::muted() }))
                        .on_click(cx.listener(move |v, _, window, cx| {
                            let t = v.tasks[i].clone();
                            if t.state().running { t.interrupt(); return; }
                            let text = v.reply.read(cx).value().trim().to_string();
                            if !text.is_empty() { t.send_files(&text, &v.page_context(i), &std::mem::take(&mut v.files)); v.reply.update(cx, |r, cx| r.set_value("", window, cx)); }
                        })))))
    }

    /// New-tab start page: logo, prompt box, mode switch. Laid out after Aside's.
    fn home_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{Icon, input::Input};
        let icon = |name: &str, c: Rgba| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(c);
        let seg = |id: &'static str, t: &'static str, on: bool| div().id(id).w(px(84.)).h(px(34.)).rounded_full().flex().items_center().justify_center()
            .text_sm().text_color(if on { ui::text() } else { ui::muted() }).child(t);
        // Centred, a little above the middle (optical centre). Agents live in the sidebar.
        div().size_full().flex().flex_col().items_center().justify_center().px_10().pb(px(96.))
            .child(img(orb::flat(if ui::dark() { 0x3A3A3F } else { 0xD1D1D6 })).size(px(80.)))
            .child(div().h(px(56.)))
            .when(self.creating, |d| d.child(div().w_full().max_w(px(760.)).mb_3().px_6().flex().items_center().gap_2().text_sm().text_color(ui::muted())
                .child(icon("plus", ui::accent())).child(div().flex_1().child("New agent: describe the job it should do. The first line becomes its name."))
                .child(div().id("cancel-agent").cursor_pointer().hover(|d| d.text_color(ui::text())).child("Cancel")
                    .on_click(cx.listener(|v, _, _, cx| { v.creating = false; cx.notify(); })))))
            .when(self.ask, |d| d.when_some(self.attached(cx), |d, c| d.child(div().w_full().max_w(px(760.)).mb_3().child(c))))
            .child(ui::bevel(div().w_full().max_w(px(760.)).h(px(60.)).rounded_full().bg(ui::card()).flex().items_center().pl_6().pr(px(6.)))
                .child(div().flex_1().text_base().child(Input::new(&self.input).appearance(false)))
                .child(div().relative().flex().items_center().p(px(3.)).rounded_full().bg(ui::hover())
                    .child(ui::bevel(div().absolute().top(px(3.)).left(px(3. + self.motion.to("mode-pill", 0, if self.ask { 84. } else { 0. }, motion::SLIDE)))
                        .w(px(84.)).h(px(34.)).rounded_full().bg(ui::card())))
                    .child(seg("mode-search", "Search", !self.ask).on_click(cx.listener(|v, _, _, cx| { v.ask = false; v.creating = false; cx.notify(); })))
                    .child(seg("mode-ask", "Ask", self.ask).on_click(cx.listener(|v, _, _, cx| { v.ask = true; cx.notify(); })))))
            .child(div().w_full().max_w(px(730.)).mt_4().flex().items_center().gap_5()
                .child(div().id("home-new-agent").flex().items_center().gap_1p5().text_sm().text_color(ui::muted()).cursor_pointer()
                    .hover(|d| d.text_color(ui::text())).child(icon("plus", ui::muted())).child("New agent")
                    .on_click(cx.listener(|v, _, window, cx| v.new_agent(window, cx))))
                .child({
                    let c = if self.ask_first { ui::accent() } else { ui::muted() };
                    let (a, b) = (self.toggle.thumb.pos, self.toggle.drop.pos);
                    let (l, r) = (a.min(b), a.max(b));
                    let pad = blocks::Toggle::pad();
                    let blob = |x: f32, s: f32| div().absolute().left(px(x + (blocks::TOGGLE_THUMB - s) / 2.)).top(px(pad + (blocks::TOGGLE_THUMB - s) / 2.)).size(px(s)).rounded_full().bg(white());
                    div().id("ask-first").flex().items_center().gap_2().text_sm().text_color(c).child("Ask first")
                        .child(div().relative().w(px(blocks::TOGGLE_W)).h(px(blocks::TOGGLE_H)).rounded_full().bg(if self.ask_first { ui::accent() } else { ui::hover_strong() })
                            // the waist between thumb and drop while crossing
                            .child(div().absolute().left(px(l + 4.)).top(px(pad + 5.)).w(px((r - l).max(0.) + blocks::TOGGLE_THUMB - 8.)).h(px(blocks::TOGGLE_THUMB - 10.)).rounded_full().bg(white()))
                            .child(blob(b, blocks::TOGGLE_THUMB * 0.7)).child(blob(a, blocks::TOGGLE_THUMB)))
                        .on_click(cx.listener(|v, _, _window, cx| {
                            v.ask_first = !v.ask_first; v.toggle.set(v.ask_first);
                            for t in &v.tasks { t.set_ask_first(v.ask_first); }
                            set_pref("ask_first", if v.ask_first { "1" } else { "0" }); cx.notify();
                        }))
                })
                .child(div().flex_1())
                .child(self.picker(false, cx)))
            .when_some(self.closed.last(), |d, u| d.child(div().id("reopen").mt_8().flex().items_center().gap_1p5().text_sm().text_color(ui::muted())
                .cursor_pointer().hover(|d| d.text_color(ui::text())).child(icon("rotate-ccw", ui::muted())).child(format!("Reopen {}", domain(u)))
                .on_click(cx.listener(|v, _, window, cx| v.reopen(window, cx)))))
    }
}

/// A hover tooltip with a few lines of text.
/// Chat reply markdown: quiet tables (hairline frame, muted small header, compact cells).
fn md_style() -> gpui_kit::component::text::TextViewStyle {
    use gpui::StyleRefinement as S;
    gpui_kit::component::text::TextViewStyle::default()
        .paragraph_gap(rems(0.6))
        .table(S::default().bg(ui::card()).border_1().border_color(ui::hairline()).rounded(px(ui::R_LG)))
        .table_head(S::default().bg(ui::surface()).text_color(ui::muted()).text_xs().font_weight(FontWeight::MEDIUM))
        .table_cell(S::default().px(px(12.)).py(px(7.)).border_color(ui::hairline()).text_sm())
}

struct Tip(String);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::bevel(div().px_3().py_2().rounded(px(ui::R_SM)).bg(ui::card()).text_xs().text_color(ui::text()).flex().flex_col().gap_1())
            .children(self.0.lines().map(|l| div().whitespace_nowrap().child(l.to_string())))
    }
}

/// The latest cookie import's progress or result, shown under its buttons ("…" while running).
static IMPORT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// History read by the import thread, merged into Maev's history on the UI thread (watch_tasks).
static IMPORTED: std::sync::Mutex<Vec<(u64, String, String)>> = std::sync::Mutex::new(Vec::new());

/// Address-bar form of a URL: no scheme, no "www.", no trailing slash.
fn bare(url: &str) -> &str {
    let u = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    u.strip_prefix("www.").unwrap_or(u).trim_end_matches('/')
}

/// Inline completion for `typed`: the most visited (then most recent) site starting with it. Completes to the
/// site alone until the user types a "/", then to whole addresses.
fn complete(history: &[Visit], typed: &str) -> Option<String> {
    let t = typed.to_ascii_lowercase();
    if t.is_empty() || t.contains(' ') || !t.is_ascii() { return None; }
    let mut best: HashMap<&str, (u32, u64)> = HashMap::new();
    for v in history {
        let b = bare(&v.url);
        let k = if t.contains('/') { b } else { b.split(['/', '?', '#']).next().unwrap_or(b) };
        if k.len() > t.len() && k.to_ascii_lowercase().starts_with(&t) {
            let e = best.entry(k).or_default();
            e.0 += 1; e.1 = e.1.max(v.time);
        }
    }
    let k = best.into_iter().max_by_key(|(k, s)| (s.0, s.1, std::cmp::Reverse(k.len())))?.0;
    Some(format!("{typed}{}", &k[typed.len()..]))
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn inline_complete() {
    let v = |t, u: &str| Visit { time: t, url: u.into(), title: String::new(), icon: String::new() };
    let h = [v(1, "https://www.github.com/a"), v(2, "https://github.com/b"), v(3, "https://gitlab.com/")];
    assert_eq!(complete(&h, "gi").as_deref(), Some("github.com"));
    assert_eq!(complete(&h, "GitL").as_deref(), Some("GitLab.com"));
    assert_eq!(complete(&h, "github.com/").as_deref(), Some("github.com/b"));
    assert_eq!(complete(&h, "github.com"), None);
    assert_eq!(complete(&h, "x"), None);
}

/// Imports on a thread: reading a browser's key waits on the macOS prompt.
fn import_from(list: Vec<import::Browser>) {
    let names: Vec<&str> = list.iter().map(|b| b.name()).collect();
    *IMPORT.lock().unwrap() = format!("Importing from {}…", names.join(" and "));
    std::thread::spawn(move || {
        let mut done = Vec::new();
        for b in list {
            let pages = import::read_history(b).unwrap_or_default();
            let n = pages.len();
            IMPORTED.lock().unwrap().extend(pages);
            done.push(match import::read(b) {
                Ok(c) => format!("{}: {} sign-in cookies, {n} pages of history", b.name(), engine::on_main(move || web::set_cookies(&c))),
                Err(e) => format!("{}: {e} ({n} pages of history)", b.name()),
            });
        }
        *IMPORT.lock().unwrap() = format!("Imported. {}. Reload open pages to use them.", done.join(", "));
        runner::DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

/// Recent downloads popup: the last 5 and a way to Finder. Closes when you click anywhere else.
gpui_kit::actions!(maev, [QuitMaev]);

struct DlMenu { owner: WeakEntity<Maev>, _sub: Subscription }

impl DlMenu {
    const W: f32 = 300.;
    fn new(owner: WeakEntity<Maev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe_window_activation(window, |m: &mut Self, window, cx| {
            if !window.is_window_active() { m.close(window, cx); }
        });
        DlMenu { owner, _sub }
    }
    fn close(&self, window: &mut Window, cx: &mut App) {
        let _ = self.owner.update(cx, |v, cx| { v.dl_open = false; v.menu_shut = Some(Instant::now()); cx.notify(); });
        window.remove_window();
    }
}

impl Render for DlMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::Icon;
        let icon = |name: &str| Icon::empty().path(format!("icons/{name}.svg")).size_4().text_color(ui::muted());
        let items = DOWNLOADS.with_borrow(|d| d.iter().rev().take(5).cloned().collect::<Vec<_>>());
        if items.iter().any(|d| !d.done && !d.canceled) { window.request_animation_frame(); } // live progress
        let sweep = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()) % 1400) as f32 / 1400. * 1.3 - 0.3;
        let rows: Vec<_> = items.into_iter().map(|d| {
            let status = if d.canceled { "Canceled".to_string() } else if d.done { fmt_size(d.received) }
                else if d.total > 0 { format!("{} of {} · {}%", fmt_size(d.received), fmt_size(d.total), d.received * 100 / d.total) } else { format!("{} so far", fmt_size(d.received)) };
            let path = d.path.clone();
            div().id(("dl", d.id as usize)).h(px(52.)).flex().items_center().gap_2p5().px_2p5().rounded(px(ui::R_SM)).hover(|d| d.bg(ui::hover()))
                .child(icon("file"))
                .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                    .child(div().truncate().text_sm().text_color(ui::text()).child(d.name.clone()))
                    .when(!d.done && !d.canceled, |c| c.child(div().relative().h(px(5.)).rounded_full().bg(ui::hover()).overflow_hidden()
                        .child(if d.total > 0 { div().h_full().rounded_full().bg(ui::accent()).w(relative(d.received as f32 / d.total as f32)) }
                            // Size unknown: a short segment sweeps across instead.
                            else { div().absolute().top_0().h_full().w(relative(0.3)).rounded_full().bg(ui::accent()).left(relative(sweep)) })))
                    .child(div().text_xs().text_color(ui::muted()).child(status)))
                .when(d.done, |c| c.cursor_pointer().on_click(move |_, _, _| { let _ = std::process::Command::new("open").arg(&path).spawn(); }))
        }).collect();
        let dir = download_dir();
        div().size_full().p(px(2.)).child(ui::overlay(div().size_full().p_1().rounded(px(ui::R_LG)).bg(ui::card()).flex().flex_col()
            .child(div().px_2p5().pt_1p5().pb_1().text_xs().text_color(ui::muted()).child("Recent downloads"))
            .children(rows)
            .child(div().mx_2().my_1().h(px(1.)).bg(ui::hairline()))
            .child(div().id("dl-finder").h(px(36.)).flex().items_center().gap_2p5().px_2p5().rounded(px(ui::R_SM)).cursor_pointer().hover(|d| d.bg(ui::hover()))
                .text_sm().text_color(ui::text()).child(icon("folder")).child("Show in Finder")
                .on_click(cx.listener(move |m, _, window, cx| { let _ = std::process::Command::new("open").arg(&dir).spawn(); m.close(window, cx); })))))
    }
}

/// At launch, off the main thread: empties WebKit's page cache once it passes 500 MB, and deletes cookie
/// temp files a crashed or killed Maev left behind (a live one is minutes old at most).
fn trim_storage() {
    fn size(p: &std::path::Path) -> u64 {
        std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size(&e.path()),
            _ => e.metadata().map_or(0, |m| m.len()),
        }).sum()
    }
    let lib = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library");
    if size(&lib.join("Caches/app.maev.browser")) > 500 << 20 { engine::on_main(web::clear_cache); }
    let day = Duration::from_secs(86_400);
    for e in std::fs::read_dir(lib.join("HTTPStorages")).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a > day));
        if old && e.file_name().to_string_lossy().starts_with("app.maev.browser.binarycookies_tmp_") { let _ = std::fs::remove_file(e.path()); }
    }
}

/// MAEV_PERF=1: logs time to first frame and slow redraws (stderr).
static PERF: std::sync::LazyLock<Option<Instant>> = std::sync::LazyLock::new(|| std::env::var_os("MAEV_PERF").map(|_| Instant::now()));

fn main() {
    std::sync::LazyLock::force(&PERF);
    // `maev vault ...` is a terminal command; it needs no browser.
    if std::env::args().nth(1).as_deref() == Some("vault") { std::process::exit(vault::cli(&std::env::args().skip(2).collect::<Vec<_>>())); }
    let url = std::env::args().nth(1).filter(|a| a.starts_with("http"));

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    // Links opened from other apps (Maev as the default browser) open as tabs.
    app.on_open_urls(|urls| {
        POPUPS.with_borrow_mut(|p| p.extend(urls.into_iter().filter(|u| u.starts_with("http"))));
        DIRTY.set(true);
    });
    app.on_reopen(|_| native::bring_back());
    app.run(move |cx| {
        gpui_kit::init(cx);
        ui::load_theme();
        // The menu-bar app menu (click "Maev"): Quit at least. ⌘Q is handled as a page shortcut already.
        cx.on_action(|_: &QuitMaev, cx| cx.quit());
        cx.set_menus(vec![Menu { name: "Maev".into(), items: vec![MenuItem::action("Quit Maev", QuitMaev)], disabled: false }]);
        shield::ON.store(pref("shield").trim() != "0", std::sync::atomic::Ordering::Relaxed);
        sound::ON.store(pref("sounds").trim() != "0", std::sync::atomic::Ordering::Relaxed);
        // Typing in Maev's own fields (pages report their typing themselves).
        cx.observe_keystrokes(|e, _, _| { let k = &e.keystroke; if !k.modifiers.platform && !k.modifiers.control { sound::key(if k.key == "space" { " " } else { &k.key }); } }).detach();
        std::thread::spawn(|| native::login_item::set(pref("login").trim() != "0")); // off the launch path
        web::start(pref("shield").trim() != "0");
        std::thread::spawn(trim_storage);
        web::watch_keys();
        update::watch();
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1440.), px(900.)), cx)),
            titlebar: Some(TitlebarOptions { appears_transparent: true, traffic_light_position: Some(point(px(16.), px(24.))), ..Default::default() }),
            window_background: WindowBackgroundAppearance::Transparent,
            // The tab strip lives in the titlebar; a native-movable window would move when a tab is dragged.
            // Empty strip space still moves it via start_window_move.
            is_movable: false,
            ..Default::default()
        };
        cx.open_window(opts, |window, cx| cx.new(|cx| Maev::new(window, cx, url.clone()))).unwrap();
        native::watch_chord(|| {
            SHORTCUTS.with_borrow_mut(|s| s.push(Shortcut::Panel));
            DIRTY.set(true);
        });
        cx.activate(true);
    });
}

/// A tab being dragged to a new place: its index, and its title drawn as a small pill under the pointer.
#[derive(Clone)]
struct TabDrag(usize, SharedString);

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_3().h(px(28.)).flex().items_center().rounded(px(ui::R_SM)).bg(ui::card()).border_1().border_color(ui::hairline()).shadow_md()
            .text_sm().text_color(ui::text()).max_w(px(220.)).truncate().child(self.1.clone())
    }
}
