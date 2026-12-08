//! Agent orbs: Maev's logo (orb.svg, blue) recoloured per agent from one base colour.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

const SVG: &str = include_str!("orb.svg");
/// orb.svg's colours, in the order `shades` returns them for its base, #2B7BF0.
const BLUE: [&str; 4] = ["#95BDF8", "#2B7BF0", "#13376C", "#B5D1FA"];
/// Agent colours in order: Maev's blue first, then one per new agent.
pub const COLORS: [u32; 8] = [0x2B7BF0, 0xF27A1A, 0x22A861, 0x8B5CF6, 0xE5487A, 0x14B8B0, 0xE5484D, 0xE0B21A];

fn mix(c: u32, to: u32, a: f32) -> String {
    let ch = |v: u32, s: u32| (((v >> s) & 255) as f32 + ((((to >> s) & 255) as f32) - ((v >> s) & 255) as f32) * a).round() as u32;
    format!("#{:02X}{:02X}{:02X}", ch(c, 16), ch(c, 8), ch(c, 0))
}

/// Light, base, dark, the lit edge of the cut.
fn shades(c: u32) -> [String; 4] {
    [mix(c, 0xFFFFFF, 0.5), mix(c, 0, 0.), mix(c, 0, 0.55), mix(c, 0xFFFFFF, 0.65)]
}

pub fn svg(c: u32) -> String {
    shades(c).iter().zip(BLUE).fold(SVG.to_string(), |s, (to, from)| s.replace(from, to))
}

/// gpui rasterises an SVG once at its own size, then scales the bitmap. Orbs are drawn at 18-26pt, so a
/// 52px raster (26pt on Retina) stays sharp; the 100px default was squashed 2x and came out jagged.
fn sized(svg: String, px: u32) -> Vec<u8> {
    svg.replacen("<svg ", &format!("<svg width=\"{px}\" height=\"{px}\" "), 1).into_bytes()
}

thread_local! { static CACHE: RefCell<HashMap<u32, Arc<gpui_kit::Image>>> = RefCell::new(HashMap::new()); }

/// The orb in any base colour (the start page uses a quiet grey).
pub fn of(c: u32) -> Arc<gpui_kit::Image> {
    CACHE.with_borrow_mut(|m| m.entry(c).or_insert_with(|| Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Svg, sized(svg(c), 52)))).clone())
}

/// The flat logo: one solid colour with the Z cut through, no shine or shadow (start page, new tabs).
pub fn flat(c: u32) -> Arc<gpui_kit::Image> {
    CACHE.with_borrow_mut(|m| m.entry(c | 1 << 24).or_insert_with(|| {
        let cut = SVG.split("<mask").nth(1).and_then(|m| m.split("</mask>").next()).unwrap_or("");
        let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><mask{cut}</mask></defs><circle cx="50" cy="50" r="47" fill="#{c:06X}" mask="url(#cut)"/></svg>"##);
        Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Svg, svg.into_bytes()))
    }).clone())
}

/// Model makers' marks (from Simple Icons): Claude in its orange, OpenAI in the theme's text colour.
pub fn brand(openai: bool, dark: bool) -> Arc<gpui_kit::Image> {
    let key = 2 << 24 | (openai as u32) << 1 | dark as u32;
    CACHE.with_borrow_mut(|m| m.entry(key).or_insert_with(|| {
        let svg = if openai { include_str!("openai.svg").replace("COLOR", if dark { "#FFFFFF" } else { "#000000" }) } else { include_str!("claude.svg").to_string() };
        Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Svg, svg.into_bytes()))
    }).clone())
}

/// Context ring: a track and an arc filled to `pct` percent, from the top, clockwise.
pub fn ring(pct: u32, dark: bool) -> Arc<gpui_kit::Image> {
    let key = 3 << 24 | pct.min(100) << 1 | dark as u32;
    CACHE.with_borrow_mut(|m| m.entry(key).or_insert_with(|| {
        let c = 2. * std::f32::consts::PI * 7.;
        let on = c * pct.min(100) as f32 / 100.;
        let track = if dark { "#FFFFFF33" } else { "#00000026" };
        let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7" fill="none" stroke="{track}" stroke-width="3"/><circle cx="10" cy="10" r="7" fill="none" stroke="#2F6BFF" stroke-width="3" stroke-linecap="round" stroke-dasharray="{on:.2} {c:.2}" transform="rotate(-90 10 10)"/></svg>"##);
        Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Svg, svg.into_bytes()))
    }).clone())
}

/// The orb for agent `i` (0 is Maev).
pub fn image(i: usize) -> Arc<gpui_kit::Image> { of(COLORS[i % COLORS.len()]) }

#[test]
fn orb_colours() {
    // The template's colours are exactly the blue's shades, so recolouring finds every one.
    assert_eq!(shades(COLORS[0]).map(|s| s), BLUE.map(String::from));
    let orange = svg(COLORS[1]);
    assert!(BLUE.iter().all(|b| !orange.contains(b)));
    assert!(SVG.contains("<mask id=\"cut\""));
}
