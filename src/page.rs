//! The browser actions behind the agent's tools: real input over CDP, compact page state with stable ids,
//! waits on DOM quiet (never fixed sleeps), the approval policy and the hard blocks.

use crate::engine;
use crate::runner::Task;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Installed once per document, in Maev's own script world (the page can't see or change it): the agent's tab
/// gets it as a user script, any other tab on first use. Element ids live in a Map, so they stay stable.
pub const HELPER: &str = r#"window.__maev || (() => {
const m = window.__maev = { next: 1, els: new Map(), ids: new WeakMap(), seen: new Set(), muts: 0 };
new MutationObserver(() => m.muts++).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
const vis = el => { const r = el.getBoundingClientRect(); if (r.width < 1 || r.height < 1) return false;
  const s = getComputedStyle(el); return s.visibility !== 'hidden' && s.display !== 'none' && +s.opacity !== 0; };
const clean = s => String(s || '').replace(/\s+/g, ' ').trim();
const name = el => clean(el.getAttribute('aria-label') || (el.labels && el.labels[0] && el.labels[0].innerText) || el.getAttribute('placeholder')
  || el.innerText || el.alt || el.getAttribute('title') || (el.type === 'submit' && el.value) || el.name).slice(0, 80);
const role = el => el.getAttribute('role') || ({ A: 'link', BUTTON: 'button', SELECT: 'select', TEXTAREA: 'textbox', SUMMARY: 'button' })[el.tagName]
  || (el.tagName === 'INPUT' ? ({ checkbox: 'checkbox', radio: 'radio', submit: 'button', button: 'button' })[el.type] || 'textbox' : el.isContentEditable ? 'textbox' : 'clickable');
const INTER = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=radio],[role=tab],[role=menuitem],[role=option],[role=switch],[role=combobox],[role=textbox],[contenteditable=""],[contenteditable=true],[onclick]';
// Inline text without controls inside reads as part of its parent's sentence.
const INLINE = /^(A|B|I|EM|STRONG|SPAN|CODE|SMALL|SUP|SUB|ABBR|MARK|U|S|TIME|Q|CITE|KBD|LABEL)$/;
const inlineText = el => INLINE.test(el.tagName) && !(el.tagName !== 'A' && el.matches(INTER)) && !el.querySelector(INTER);
const idOf = el => { let i = m.ids.get(el); if (!i) { i = m.next++; m.ids.set(el, i); m.els.set(i, el); } return i; };
m.snap = max => {
  const out = []; let len = 0; const push = s => { out.push(s); len += s.length + 1; };
  const walk = node => { for (const el of node.children) {
    if (len > max) return;
    if (/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|svg|IFRAME)$/.test(el.tagName)) continue;
    if (el.tagName !== 'A' && inlineText(el)) continue; // already in the parent's text
    if (el.matches(INTER)) { if (!vis(el)) continue;
      const i = idOf(el), fresh = !m.seen.has(i); m.seen.add(i);
      let s = `${fresh ? '*' : ''}[${i}] ${role(el)} "${name(el)}"`;
      if (el.type === 'password' || /cc-|one-time-code|cardnumber|card-number|cvv|cvc|csc/.test(`${el.autocomplete || ''} ${el.name || ''} ${el.id || ''}`.toLowerCase())) s += ' (secret: use fill_secret, never type it)';
      else if (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) && el.value && !/checkbox|radio|submit|button/.test(el.type)) s += ` = "${clean(el.value).slice(0, 60)}"`;
      if (el.checked) s += ' checked'; if (el.disabled) s += ' disabled';
      if (el.getAttribute('aria-expanded') === 'true') s += ' expanded';
      push(s);
      if (/^(A|BUTTON|SELECT|INPUT|TEXTAREA)$/.test(el.tagName)) continue;
    } else if (/^H[1-6]$/.test(el.tagName)) { if (vis(el)) push('## ' + clean(el.innerText).slice(0, 120)); continue; }
    // A sentence keeps its link text; a bare link is already its own [id] line.
    let own = '', plain = '';
    for (const t of el.childNodes) {
      if (t.nodeType === 3) { own += t.textContent; plain += t.textContent; }
      else if (t.nodeType === 1 && inlineText(t)) { own += ' ' + t.textContent + ' '; if (t.tagName !== 'A') plain += t.textContent; }
    }
    own = clean(own); if (clean(plain).length > 1 && vis(el)) push(own.slice(0, 200));
    if (el.shadowRoot) walk(el.shadowRoot);
    walk(el);
  } };
  walk(document.body || document.documentElement);
  return out.join('\n') + (len > max ? '\n[cut here: use page.text() or scroll for more]' : '');
};
m.find = ref => typeof ref === 'number' ? m.els.get(ref)
  : [...document.querySelectorAll(INTER)].find(e => vis(e) && name(e).toLowerCase().includes(String(ref).toLowerCase()));
m.box = ref => { const el = m.find(ref);
  if (!el || !el.isConnected) return { error: `No element ${JSON.stringify(ref)} on the page now. Use the latest page state.` };
  el.scrollIntoView({ block: 'center', inline: 'center' });
  const r = el.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2, top = document.elementFromPoint(x, y);
  return { x, y, label: name(el) || role(el), tag: el.tagName, type: el.type || '', secret: `${el.autocomplete || ''} ${el.name || ''} ${el.id || ''}`,
    covered: top && !el.contains(top) && !top.contains(el) ? (name(top) || top.tagName) : '' }; };
m.settle = max => new Promise(res => { const t0 = Date.now(); let last = m.muts, quiet = Date.now();
  const tick = () => { if (m.muts !== last) { last = m.muts; quiet = Date.now(); }
    if ((document.readyState === 'complete' && Date.now() - quiet >= 150) || Date.now() - t0 >= max) return res(true); setTimeout(tick, 30); };
  tick(); });
return m; })()"#;

/// Runs `expr` in Maev's world on the page. The helper (~5 KB) is sent only when the page doesn't have it yet.
fn eval(expr: &str) -> Result<Value, String> {
    const MISSING: &str = "\u{1}maev-helper-missing";
    let v = engine::call(&format!("if (!window.__maev) return {}; return ({expr});", json!(MISSING)))?;
    if v == MISSING { engine::call(&format!("{HELPER};\nreturn ({expr});")) } else { Ok(v) }
}

/// Waits until the page has loaded and the DOM has been quiet for 150 ms (at most `max_ms`).
/// Retries while a navigation swaps the document out from under us.
fn settle(max_ms: u64) {
    let until = Instant::now() + Duration::from_millis(max_ms);
    while Instant::now() < until {
        let left = until.saturating_duration_since(Instant::now()).as_millis();
        match eval(&format!("window.__maev.settle({left})")) {
            Ok(_) => return,
            Err(e) if e.contains("context") || e.contains("navigat") => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => return,
        }
    }
}

fn where_now() -> (String, i64, (u32, u32)) {
    let v = eval("[location.href, window.__maev.muts]").unwrap_or_default();
    (v[0].as_str().unwrap_or("").to_string(), v[1].as_i64().unwrap_or(0), engine::navs())
}

/// What an action did, so the model rarely needs a separate read. A page load the action caused is waited for
/// exactly (WebKit tells us it started); otherwise until the DOM is quiet.
fn outcome(before: (String, i64, (u32, u32))) -> String {
    engine::await_nav(before.2, Duration::from_secs(10));
    // shortcut: pages that never go quiet (Docs, Sheets, feeds) cost the full cap; 1.2 s like browser-use's short waits.
    settle(1200);
    let after = where_now();
    if after.0 != before.0 { format!("navigated to {}", after.0) } else if after.2.1 != before.2.1 { "loaded a new page".into() }
    else if after.1 != before.1 { "page changed".into() } else { "no change".into() }
}

pub fn domain(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("").split(':').next().unwrap_or("")
        .trim_start_matches("www.").to_lowercase()
}

// ---------- policy ----------

/// Words on a control that act as the user toward someone else, or can't be undone (Kyno D14).
// shortcut: a word list on the control's label; misses icon-only buttons and Enter-to-send. Classify by request (POST to payment hosts) later.
const INVASIVE: [&str; 24] = ["buy", "pay", "purchase", "order", "checkout", "send", "post", "publish", "tweet", "reply", "delete",
    "remove", "transfer", "submit", "confirm", "book", "subscribe", "unsubscribe", "donate", "cancel", "share", "invite", "register", "agree"];

fn invasive(label: &str) -> bool {
    label.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| INVASIVE.contains(&w))
}

enum Act<'a> { Visit(&'a str), Click(&'a str), Type(&'a str), Key(&'a str) }

fn allow(task: &Task, act: Act) -> Result<(), String> {
    let ask = task.ask_first();
    let (need, what) = match act {
        Act::Visit(d) => (ask && !task.state().allowed.contains(d), format!("Open {d}")),
        Act::Click(l) => (ask || invasive(l), format!("Click \"{l}\"")),
        Act::Type(l) => (ask, format!("Type into \"{l}\"")),
        Act::Key(k) => (ask && k == "Enter", "Press Enter".to_string()),
    };
    if !need { return Ok(()); }
    let strong = matches!(act, Act::Click(l) if invasive(l));
    if task.approve(&what, strong) {
        if let Act::Visit(d) = act { task.state().allowed.insert(d.to_string()); }
        Ok(())
    } else {
        Err(format!("The user did not allow: {what}. Do not try it another way; tell the user."))
    }
}

/// Never typed by the agent: passwords, card numbers, one-time codes (the vault fills those).
fn secret_field(b: &Value) -> bool {
    let t = b["type"].as_str().unwrap_or("");
    let s = b["secret"].as_str().unwrap_or("").to_lowercase();
    t == "password" || s.contains("cc-") || s.contains("one-time-code") || ["cardnumber", "card-number", "cvv", "cvc", "csc"].iter().any(|k| s.contains(k))
}

/// A sign-in name field: email, username or login.
fn user_field(b: &Value) -> bool {
    let s = b["secret"].as_str().unwrap_or("").to_lowercase();
    b["tag"] == "INPUT" && (b["type"] == "email" || ["user", "email", "login"].iter().any(|k| s.contains(k)))
}

// ---------- actions ----------

fn box_of(r: &Value) -> Result<Value, String> {
    let b = eval(&format!("window.__maev.box({r})"))?;
    if let Some(e) = b["error"].as_str() { return Err(e.into()); }
    Ok(b)
}

/// A named key as macOS sends it: (characters, key code).
fn key_event(name: &str) -> Result<(String, u16), String> {
    let (c, code) = match name {
        "Enter" => ('\r', 36), "Tab" => ('\t', 48), "Escape" => ('\u{1b}', 53), "Backspace" => ('\u{7f}', 51),
        "ArrowUp" => ('\u{F700}', 126), "ArrowDown" => ('\u{F701}', 125), "ArrowLeft" => ('\u{F702}', 123), "ArrowRight" => ('\u{F703}', 124),
        "PageUp" => ('\u{F72C}', 116), "PageDown" => ('\u{F72D}', 121), "Space" => (' ', 49),
        _ => return Err(format!("Unknown key {name}. Use Enter, Tab, Escape, Backspace, Arrow keys, PageUp/PageDown or Space.")),
    };
    Ok((c.to_string(), code))
}

fn key(name: &str) -> Result<(), String> { engine::keys(vec![key_event(name)?]) }

/// Like goto, in a new tab that becomes the driven one (the user's page stays as it was).
pub fn goto_new(task: &Task, url: &str) -> Result<String, String> {
    let before = engine::on_main(|| crate::web::driven().identifier());
    engine::on_main(crate::agent_new_tab);
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while engine::on_main(|| crate::web::driven().identifier()) == before {
        if std::time::Instant::now() > until { return Err("Could not open a new tab.".into()); }
        std::thread::sleep(Duration::from_millis(20));
    }
    goto(task, url)
}

pub fn goto(task: &Task, url: &str) -> Result<String, String> {
    let url = url.trim();
    let url = if url.starts_with("https://") || url.starts_with("http://") { url.to_string() }
        else if !url.contains("://") && !url.contains(' ') && url.contains('.') { format!("https://{url}") }
        else { return Err("Only http and https addresses can be opened.".into()) };
    allow(task, Act::Visit(&domain(&url)))?;
    engine::navigate(&url, Duration::from_secs(15)).map_err(|e| format!("Could not open {url}: {e}"))?;
    settle(3000);
    Ok(format!("opened {}", where_now().0))
}

pub fn click(task: &Task, r: &Value) -> Result<String, String> {
    let b = box_of(r)?;
    let label = b["label"].as_str().unwrap_or("");
    if let Some(c) = b["covered"].as_str().filter(|c| !c.is_empty()) {
        return Err(format!("\"{label}\" is covered by \"{c}\": close or answer that first."));
    }
    allow(task, Act::Click(label))?;
    let before = where_now();
    engine::click(b["x"].as_f64().unwrap_or(0.), b["y"].as_f64().unwrap_or(0.))?;
    Ok(format!("clicked \"{label}\": {}", outcome(before)))
}

pub fn fill(task: &Task, r: &Value, text: &str) -> Result<String, String> {
    let b = box_of(r)?;
    if secret_field(&b) { return Err("Blocked: passwords, card numbers and codes are never typed by the agent. Use fill_secret for this field.".into()); }
    let label = b["label"].as_str().unwrap_or("").to_string();
    allow(task, Act::Type(&label))?;
    if b["tag"] == "SELECT" {
        let ok = eval(&format!("(() => {{ const el = window.__maev.find({r}), t = {t}.toLowerCase();
            const o = [...el.options].find(o => o.text.trim().toLowerCase() === t || o.value.toLowerCase() === t) || [...el.options].find(o => o.text.toLowerCase().includes(t));
            if (!o) return false; el.value = o.value; el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return true; }})()",
            t = json!(text)))?;
        return if ok == true { Ok(format!("chose \"{text}\" in \"{label}\"")) } else { Err(format!("\"{label}\" has no option \"{text}\"")) };
    }
    eval(&format!("(() => {{ const el = window.__maev.find({r}); el.focus();
        if (el.select) el.select(); else {{ const g = document.createRange(); g.selectNodeContents(el); const s = getSelection(); s.removeAllRanges(); s.addRange(g); }} }})()"))?;
    if text.is_empty() { key("Backspace")?; } else { engine::insert_text(text); }
    Ok(format!("typed into \"{label}\""))
}

/// Fills a password, card or code field from the vault. The secret goes from the vault to the page in this
/// process; the agent only names it (or not, if the site has one) and never sees it.
pub fn fill_secret(r: &Value, name: &str) -> Result<String, String> {
    let b = box_of(r)?;
    let user_field = !secret_field(&b) && user_field(&b);
    if !secret_field(&b) && !user_field { return Err("fill_secret fills sign-in fields only: username, password, card and code.".into()); }
    let here = origin_now()?;
    let it = crate::vault::find(&here, Some(name)).inspect_err(|e| crate::vault::log("agent", name, &here, e))?;
    let name = it.name.clone();
    if user_field && it.user.is_empty() { return Err(format!("\"{name}\" has no username saved. Ask the user.")); }
    if let Err(e) = crate::vault::touch_id(&format!("let the agent fill \"{name}\" on {here}")) {
        crate::vault::log("agent", &name, &here, &format!("not approved: {e}"));
        return Err("The user did not allow it. Do not try another way; tell the user.".into());
    }
    // The page may have moved while the human answered: check the origin again right before typing.
    if origin_now()? != here { crate::vault::log("agent", &name, &here, "page changed site"); return Err("The page changed site. Not filled.".into()); }
    let mut done = vec![];
    // A password field also gets the username, into the empty username field before it in the same form.
    if !user_field && b["type"] == "password" && !it.user.is_empty() && eval(&format!("(() => {{ const p = window.__maev.find({r}), scope = p.form || document;
        const u = [...scope.querySelectorAll('input')].filter(e => e !== p && !e.disabled && !/hidden|password|checkbox|radio|submit|button/.test(e.type)
          && (e.type === 'email' || /user|email|login/i.test(`${{e.autocomplete}} ${{e.name}} ${{e.id}}`)) && (e.compareDocumentPosition(p) & 4)).pop();
        if (!u || u.value) return false; u.focus(); if (u.select) u.select(); return true; }})()"))? == true {
        engine::insert_text(&it.user);
        done.push("username");
    }
    eval(&format!("(() => {{ const el = window.__maev.find({r}); el.focus(); if (el.select) el.select(); }})()"))?;
    // shortcut: the secret passes through an NSString (not wiped) on its way to the page; still never through the model.
    engine::insert_text(if user_field { it.user.as_str() } else { it.secret.as_str() });
    done.push(if user_field { "username" } else { "secret" });
    drop(it);
    crate::vault::log("agent", &name, &here, &format!("filled {}", done.join(" + ")));
    Ok(format!("filled the {} of \"{name}\" from the vault", done.join(" and ")))
}

/// The tab's origin from the browser itself; page script can't fake it.
fn origin_now() -> Result<String, String> {
    crate::vault::origin_of(&engine::url()).ok_or("The vault only fills on https sites.".into())
}

/// Types at the focused spot like a keyboard: text goes in as typed, "\t" presses Tab, "\n" presses Enter.
/// For grids and canvas editors (Google Sheets, Docs, Notion) where there is no field to `fill`.
pub fn type_here(task: &Task, text: &str) -> Result<String, String> {
    allow(task, Act::Type("where the cursor is"))?;
    let mut run = String::new();
    let flush = |run: &mut String| -> Result<(), String> {
        // Real key presses, not insertText: Sheets only opens a cell for editing on a keydown and drops pasted-in text.
        let mut chars: Vec<(String, u16)> = std::mem::take(run).chars().map(|c| (c.to_string(), 0)).collect();
        if chars.is_empty() { return Ok(()); }
        let rest = chars.split_off(1);
        engine::keys(chars)?;
        std::thread::sleep(Duration::from_millis(60)); // let the cell editor open
        if !rest.is_empty() { engine::keys(rest)?; }
        Ok(())
    };
    for c in text.chars() {
        match c {
            // Docs and Sheets handle Enter/Tab asynchronously and drop text that arrives before they finish.
            '\t' => { flush(&mut run)?; key("Tab")?; std::thread::sleep(Duration::from_millis(120)); }
            '\n' => { flush(&mut run)?; key("Enter")?; std::thread::sleep(Duration::from_millis(120)); }
            '\r' => {}
            c => run.push(c),
        }
    }
    flush(&mut run)?;
    settle(500);
    Ok(format!("typed {} characters", text.chars().count()))
}

/// Clicks a spot given in page.look() picture coordinates: for canvas apps (a cell in Google Sheets) with no element to name.
pub fn click_at(task: &Task, x: f64, y: f64) -> Result<String, String> {
    allow(task, Act::Click("a spot on the page"))?;
    // look() pictures are the page at most 1280 pixels wide.
    let w = eval("innerWidth")?.as_f64().unwrap_or(1280.);
    let scale = w / w.min(1280.);
    let (x, y) = (x * scale, y * scale);
    let before = where_now();
    engine::click(x, y)?;
    Ok(format!("clicked at {x:.0},{y:.0}: {}", outcome(before)))
}

pub fn press(task: &Task, k: &str) -> Result<String, String> {
    allow(task, Act::Key(k))?;
    let before = where_now();
    key(k)?;
    Ok(format!("pressed {k}: {}", outcome(before)))
}

/// Scrolls what's in the middle of the page (an inner pane like a mail list, or else the page itself), instantly.
pub fn scroll(dy: f64) -> Result<String, String> {
    eval(&format!("(() => {{ let el = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
        while (el && el !== document.body && !(el.scrollHeight > el.clientHeight + 1 && /auto|scroll|overlay/.test(getComputedStyle(el).overflowY))) el = el.parentElement;
        (el && el !== document.body ? el : document.scrollingElement || document.documentElement).scrollBy({{ top: {dy}, behavior: 'instant' }}); }})()"))?;
    settle(600);
    Ok(format!("scrolled {dy}px"))
}

pub fn back() -> Result<String, String> {
    let before = where_now();
    engine::back()?;
    Ok(format!("went back: {}", outcome(before)))
}

pub fn wait(ms: u64) -> Result<String, String> { settle(ms.min(15_000)); Ok("page is quiet".into()) }

pub fn text() -> Result<String, String> {
    let t = eval("(document.body ? document.body.innerText : '')")?;
    let t = t.as_str().unwrap_or("");
    Ok(if t.len() > 30_000 { format!("{}\n[cut at 30,000 characters]", &t[..t.floor_char_boundary(30_000)]) } else { t.to_string() })
}


/// Title, address and the compact list of controls and text.
pub fn snapshot() -> Result<(String, String), String> {
    let v = eval("[document.title, location.href, window.__maev.snap(12000)]")?;
    let s = |i: usize| v[i].as_str().unwrap_or("").to_string();
    Ok((format!("{} — {}", s(0), s(1)), s(2)))
}

#[test]
fn policy_words() {
    assert!(invasive("Place order"));
    assert!(invasive("Send"));
    assert!(!invasive("Search"));
    assert!(!invasive("Sender details"));
    assert_eq!(domain("https://www.Chase.com:443/x?y"), "chase.com");
    assert!(secret_field(&json!({ "type": "text", "secret": "cc-number" })));
    assert!(!secret_field(&json!({ "type": "email", "secret": "email" })));
    assert!(user_field(&json!({ "tag": "INPUT", "type": "text", "secret": "username login-id" })));
    assert!(!user_field(&json!({ "tag": "INPUT", "type": "search", "secret": "q" })));
}
