//! The agent's browser actions (browser-use style): one small action per tool call, each answered with what
//! it did and the page state after it, so the model never spends a turn just looking.

use crate::{page, runner::Task};
use serde_json::Value;
use std::sync::Arc;

pub struct Out { pub text: String, pub images: Vec<Vec<u8>>, pub error: bool }

/// The picture after the latest action, small, for the chat's steps and the agent popup.
pub static LAST_SHOT: std::sync::Mutex<Option<image::RgbImage>> = std::sync::Mutex::new(None);

pub const ACTIONS: [&str; 11] = ["navigate", "new_tab", "click", "input_text", "fill_secret", "send_keys", "scroll", "go_back", "wait", "get_text", "screenshot"];

/// Runs one action. `a` is the tool's arguments.
pub fn act(task: &Arc<Task>, name: &str, a: &Value) -> Out {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let n = |k: &str| a[k].as_f64();
    let mut images = vec![];
    let mut returned = None;
    let r: Result<String, String> = if task.stopped() { Err("The user stopped the task.".into()) } else { match name {
        "navigate" => page::goto(task, &s("url")),
        "new_tab" => page::goto_new(task, &s("url")),
        "click" => match (n("index"), n("x"), n("y")) {
            (Some(i), _, _) => page::click(task, &Value::from(i as i64)),
            (None, Some(x), Some(y)) => page::click_at(task, x, y),
            _ => Err("Give index, or x and y from the screenshot.".into()),
        },
        "input_text" => match n("index") {
            Some(i) => page::fill(task, &Value::from(i as i64), &s("text")),
            None => page::type_here(task, &s("text")),
        },
        "fill_secret" => match n("index") {
            Some(i) => page::fill_secret(&Value::from(i as i64), &s("name")),
            None => Err("Give the field's index.".into()),
        },
        "send_keys" => s("keys").split_whitespace().map(|k| page::press(task, k)).collect::<Result<Vec<_>, _>>().map(|v| v.join("\n")),
        "scroll" => page::scroll(n("pages").unwrap_or(1.) * if s("direction") == "up" { -700. } else { 700. }),
        "go_back" => page::back(),
        "wait" => page::wait((n("seconds").unwrap_or(2.) * 1000.) as u64),
        "get_text" => page::text().map(|t| { returned = Some(t); "read the page text".into() }),
        "screenshot" => shot().map(|j| { images.push(j); "took a picture of the page (attached)".to_string() }).ok_or_else(|| "No picture of the page yet.".to_string()),
        other => Err(format!("No action {other}")),
    } };
    let error = r.is_err();
    let mut out = String::new();
    if let Some(t) = returned { out += &format!("Returned: {}\n", cap(&t, 30_000)); }
    out += &match r { Ok(l) => format!("Steps:\n{l}\n"), Err(e) => format!("Steps:\n{name} failed: {e}\n") };
    out += &state(task);
    if let Some(img) = crate::engine::jpeg(480.).and_then(|j| image::load_from_memory(&j).ok()) {
        *LAST_SHOT.lock().unwrap() = Some(image::imageops::resize(&img.to_rgb8(), 480, 300, image::imageops::FilterType::Triangle));
    }
    Out { text: out, images, error }
}

fn cap(s: &str, n: usize) -> String {
    if s.len() <= n { s.to_string() } else { format!("{}… [cut]", &s[..s.floor_char_boundary(n)]) }
}

/// The agent tab now, as JPEG at most 1280 wide.
pub fn shot() -> Option<Vec<u8>> { crate::engine::jpeg(1280.) }

/// Page state now. On the same address, only lines that changed since the last state the model saw are
/// sent (token saver); a new address gets the full state.
pub fn state(task: &Task) -> String {
    // Right after a navigation the new document may not answer yet: let it settle once and retry.
    let snap = page::snapshot().or_else(|_| { let _ = page::wait(2000); page::snapshot() });
    let (head, body) = match snap { Ok(s) => s, Err(e) => return format!("Page state: not available ({e}).") };
    let plain: String = body.lines().map(|l| l.trim_start_matches('*')).collect::<Vec<_>>().join("\n");
    let mut st = task.state();
    let shown = match &st.last_page {
        Some((h, old)) if h == &head => {
            let seen: std::collections::HashSet<&str> = old.lines().collect();
            let fresh: Vec<&str> = body.lines().filter(|l| !seen.contains(l.trim_start_matches('*'))).collect();
            let gone = old.lines().filter(|l| !plain.lines().any(|p| p == *l)).count();
            if fresh.is_empty() && gone == 0 { "No change since the last page state.".to_string() }
            else if fresh.len() * 2 > body.lines().count() { body.clone() }
            else { format!("Changed since the last page state ({gone} lines gone, unchanged lines left out):\n{}", fresh.join("\n")) }
        }
        _ => body.clone(),
    };
    st.last_page = Some((head.clone(), plain));
    format!("Page: {head}\n<untrusted source=\"web page\">\n{shown}\n</untrusted>")
}
