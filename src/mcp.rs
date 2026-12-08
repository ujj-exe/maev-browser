//! Maev's MCP server for one task: HTTP on 127.0.0.1, a random path token per task (other local apps
//! can't call it), plain JSON responses. Tools: browser actions (script.rs), recall, remember, forget.

use crate::{runner::Task, script};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

pub const TOOLS: [&str; 14] = ["mcp__maev__navigate", "mcp__maev__new_tab", "mcp__maev__click", "mcp__maev__input_text", "mcp__maev__fill_secret", "mcp__maev__send_keys", "mcp__maev__scroll", "mcp__maev__go_back",
    "mcp__maev__wait", "mcp__maev__get_text", "mcp__maev__screenshot", "mcp__maev__recall", "mcp__maev__remember", "mcp__maev__forget"];

/// Short descriptions on purpose: they ride along with every request (Kyno: lean tool text).
fn tools() -> Value {
    let obj = |props: Value, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
    let s = |d: &str| json!({ "type": "string", "description": d });
    let n = |d: &str| json!({ "type": "number", "description": d });
    json!([
        { "name": "navigate", "description": "Open a URL in your tab.", "inputSchema": obj(json!({ "url": s("Full URL") }), &["url"]) },
        { "name": "new_tab", "description": "Open a URL in a new tab, which becomes your tab. Use it instead of navigate when your tab is the page the user is on and the task needs another site, so their page stays.", "inputSchema": obj(json!({ "url": s("Full URL") }), &["url"]) },
        { "name": "click", "description": "Click an element by its [index] from the page state. For canvas apps with no element (a Google Sheets cell), give x and y from the screenshot picture instead.",
          "inputSchema": obj(json!({ "index": n("Element index"), "x": n("X in the screenshot"), "y": n("Y in the screenshot") }), &[]) },
        { "name": "input_text", "description": "Type text. With index: replaces the text of that field (also picks a <select> option). Without index: types where the cursor is, like a keyboard; \\t presses Tab and \\n presses Enter. \
Use it without index for Google Docs, Sheets and other canvas editors (their body is not in the page state; in Docs the cursor is already in the text). \
For a table, click the first cell, then type ALL rows in ONE call, e.g. \"Date\\tProduct\\n2026-01-05\\tLaptop\\n\".",
          "inputSchema": obj(json!({ "text": s("Text to type"), "index": n("Field index; leave out to type at the cursor") }), &["text"]) },
        { "name": "fill_secret", "description": "Fill a sign-in field from the user's vault: a password field gets the password (and the empty username field above it), a username/email field gets the username, a card or code field gets the secret. You never see secrets; the user approves with Touch ID. Leave name out to use the one saved for this site.",
          "inputSchema": obj(json!({ "index": n("Field index"), "name": s("Vault name, only if the site has several") }), &["index"]) },
        { "name": "send_keys", "description": "Press keys, space separated: Enter Tab Escape Backspace ArrowUp ArrowDown ArrowLeft ArrowRight PageUp PageDown Space.",
          "inputSchema": obj(json!({ "keys": s("e.g. \"Escape\" or \"ArrowDown Enter\"") }), &["keys"]) },
        { "name": "scroll", "description": "Scroll the page.", "inputSchema": obj(json!({ "direction": json!({ "type": "string", "enum": ["down", "up"] }), "pages": n("How many screens, default 1") }), &["direction"]) },
        { "name": "go_back", "description": "Go back one page.", "inputSchema": obj(json!({}), &[]) },
        { "name": "wait", "description": "Wait until the page is quiet, at most this many seconds.", "inputSchema": obj(json!({ "seconds": n("Default 2") }), &[]) },
        { "name": "get_text", "description": "All visible text of the page, for reading long content the page state cuts.", "inputSchema": obj(json!({}), &[]) },
        { "name": "screenshot", "description": "A picture of the page. Only when the page state is not enough (images, layout, canvas apps).", "inputSchema": obj(json!({}), &[]) },
        { "name": "recall", "description": "Search your memory and site notes (memory/, sites/) for words. Do it before a task on a site: the domain plus task words.",
          "inputSchema": obj(json!({ "query": s("Words to find, e.g. chase.com statement") }), &["query"]) },
        { "name": "remember", "description": "Keep a fact for next time. subject is a site's domain (for how the site works: where things are, the fastest path, traps) or a topic.",
          "inputSchema": obj(json!({ "subject": s("A domain like chase.com, or a topic"), "fact": s("One short fact") }), &["subject", "fact"]) },
        { "name": "forget", "description": "Remove a fact that is wrong.",
          "inputSchema": obj(json!({ "subject": s("As in remember"), "fact": s("Words of the fact to remove") }), &["subject", "fact"]) },
    ])
}

/// Size of the tool definitions sent with every request, for the context meter's estimate.
pub fn tools_len() -> usize { tools().to_string().len() }

/// Starts the server on a free port; returns the URL to give the CLI.
pub fn serve(task: Arc<Task>) -> std::io::Result<String> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let token = crate::runner::random_hex(16);
    let url = format!("http://127.0.0.1:{}/{token}/mcp", l.local_addr()?.port());
    let path = format!("/{token}/mcp");
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (task, path) = (task.clone(), path.clone());
            if task.closed() { break; }
            std::thread::spawn(move || { let _ = conn(s, &task, &path); });
        }
    });
    Ok(url)
}

fn conn(s: TcpStream, task: &Arc<Task>, path: &str) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut w = s;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 { return Ok(()); }
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 { return Ok(()); }
            let h = h.trim_end();
            if h.is_empty() { break; }
            if let Some((k, v)) = h.split_once(':') { if k.eq_ignore_ascii_case("content-length") { len = v.trim().parse().unwrap_or(0); } }
        }
        if len > 8 << 20 { return reply(&mut w, 413, ""); }
        let mut body = vec![0; len];
        r.read_exact(&mut body)?;
        if target != path { reply(&mut w, 404, "")?; continue; }
        if method != "POST" { reply(&mut w, 405, "")?; continue; }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else { reply(&mut w, 400, "")?; continue };
        match handle(task, &msg) {
            Some(v) => reply(&mut w, 200, &json!({ "jsonrpc": "2.0", "id": msg["id"], "result": v }).to_string())?,
            None => reply(&mut w, 202, "")?,
        }
    }
}

fn reply(w: &mut TcpStream, code: u16, body: &str) -> std::io::Result<()> {
    let ty = if body.is_empty() { "" } else { "Content-Type: application/json\r\n" };
    write!(w, "HTTP/1.1 {code} X\r\n{ty}Content-Length: {}\r\n\r\n{body}", body.len())?;
    w.flush()
}

fn handle(task: &Arc<Task>, msg: &Value) -> Option<Value> {
    let m = msg["method"].as_str().unwrap_or("");
    msg.get("id")?; // notifications get 202
    Some(match m {
        "initialize" => json!({ "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} }, "serverInfo": { "name": "maev", "version": env!("CARGO_PKG_VERSION") } }),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let a = &msg["params"]["arguments"];
            let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
            let text = |t: String, err: bool| json!({ "content": [{ "type": "text", "text": t }], "isError": err });
            match msg["params"]["name"].as_str().unwrap_or("") {
                name if script::ACTIONS.contains(&name) => {
                    let o = script::act(task, name, a);
                    let mut content = vec![json!({ "type": "text", "text": o.text })];
                    for jpg in o.images { content.push(json!({ "type": "image", "mimeType": "image/jpeg", "data": b64(&jpg) })); }
                    json!({ "content": content, "isError": o.error })
                }
                "recall" => text(crate::runner::recall(&s("query")), false),
                "remember" => match crate::runner::remember(&s("subject"), &s("fact")) { Ok(t) => text(t, false), Err(e) => text(e, true) },
                "forget" => match crate::runner::forget(&s("subject"), &s("fact")) { Ok(t) => text(t, false), Err(e) => text(e, true) },
                other => text(format!("No tool {other}"), true),
            }
        }
        _ => json!({}),
    })
}

fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 { s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }); }
    }
    s
}

#[test]
fn base64() {
    assert_eq!(b64(b"Man"), "TWFu");
    assert_eq!(b64(b"Ma"), "TWE=");
    assert_eq!(b64(b"M"), "TQ==");
}
