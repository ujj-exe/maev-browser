//! Blocks ads, trackers and cookie banners, like Safari content blockers: EasyList, EasyPrivacy and the
//! EasyList Cookie List (built into the app, no list downloads at runtime), turned into WebKit content rules
//! by Brave's adblock-rust. WebKit applies them itself: requests never leave, banners are hidden before they paint.

use adblock::lists::{FilterSet, ParseOptions};
use std::sync::atomic::AtomicBool;

/// The Privacy page's switch.
pub static ON: AtomicBool = AtomicBool::new(true);

const LISTS: [&str; 3] = [include_str!("filters/easylist.txt"), include_str!("filters/easyprivacy.txt"),
                          include_str!("filters/fanboy-cookiemonster.txt")];
/// WebKit refuses a single list over 150,000 rules; stay well under.
const CHUNK: usize = 50_000;

/// The lists as WebKit content-rule JSON, in chunks: (identifier, JSON). The identifier changes with the
/// lists, so WebKit's compiled copy is reused until they do. Takes a second or two: call off the main thread.
pub fn rule_chunks() -> Vec<(String, String)> { chunks(&LISTS) }

/// Every chunk id of the current lists starts with this; WebKit's cached copy is current if it has any.
pub fn prefix() -> String { prefix_of(&LISTS) }

// "s2": the rule set changed shape; a new id makes WebKit compile it instead of reusing the cached one.
fn prefix_of(lists: &[&str]) -> String { format!("maev-shield-s2-{}-", lists.iter().map(|l| l.len()).sum::<usize>()) }

fn chunks(lists: &[&str]) -> Vec<(String, String)> {
    let mut set = FilterSet::new(true); // debug mode keeps the rule text the conversion needs
    for l in lists { set.add_filter_list(l.to_string(), ParseOptions::default()); }
    let Ok((rules, _)) = set.into_content_blocking() else { return vec![] };
    // Generic element hiding (##.ad on every site) becomes one ~29k-selector stylesheet that every page checks on
    // every style recalculation, which drags scrolling on heavy sites. Network blocking already stops the ads;
    // keep only hiding rules scoped to a site.
    let rules: Vec<serde_json::Value> = rules.iter().filter_map(|r| serde_json::to_value(r).ok())
        .filter(|r| r["action"]["type"] != "css-display-none" || r["trigger"].get("if-domain").is_some())
        .collect();
    let prefix = prefix_of(lists);
    rules.chunks(CHUNK).enumerate()
        .filter_map(|(i, c)| Some((format!("{prefix}{i}"), serde_json::to_string(c).ok()?)))
        .collect()
}

#[test]
fn shield_rules() {
    let c = chunks(&["||doubleclick.net^\n##.cookie-banner\nexample.com##.promo"]);
    assert_eq!(c.len(), 1);
    assert!(c[0].0.starts_with(&prefix_of(&["||doubleclick.net^\n##.cookie-banner\nexample.com##.promo"])));
    let json = &c[0].1;
    assert!(json.contains("doubleclick") && json.contains(r#""type":"block""#), "{json}");
    assert!(!json.contains(".cookie-banner"), "generic hiding is dropped: {json}");
    assert!(json.contains(".promo") && json.contains("css-display-none"), "site hiding stays: {json}");
}

