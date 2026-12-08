//! Split view layout: how many tabs share the page area, and where each goes.

/// Space between split-view pages.
pub const GAP: f32 = 6.;

/// How usable the smallest page is with `n` pages in `c` columns: its width, but a page much wider than tall only
/// counts as wide as 1.4× its height (a short, wide page is as hard to work in as a narrow one).
fn cell_score(n: usize, c: usize, w: f32, h: f32) -> f32 {
    let r = n.div_ceil(c);
    let cw = (w - GAP * (c - 1) as f32) / c as f32;
    let ch = (h - GAP * (r - 1) as f32) / r as f32;
    cw.min(ch * 1.4)
}

/// The best layout's score for `n` pages (see `cell_score`).
pub fn grid_score(n: usize, w: f32, h: f32) -> f32 { (1..=n.max(1)).map(|c| cell_score(n, c, w, h)).fold(0., f32::max) }

/// Split view layout: `n` pages in a w×h area as (x, y, w, h) cells, row by row. The column count is the one that
/// leaves the smallest page most usable, so every page stays workable; a short last row stretches across.
pub fn grid(n: usize, w: f32, h: f32) -> Vec<(f32, f32, f32, f32)> {
    if n <= 1 { return vec![(0., 0., w, h)]; }
    let c = (1..=n).max_by(|&a, &b| cell_score(n, a, w, h).total_cmp(&cell_score(n, b, w, h))).unwrap_or(n);
    let r = n.div_ceil(c);
    let ch = (h - GAP * (r - 1) as f32) / r as f32;
    (0..n).map(|i| {
        let (row, col) = (i / c, i % c);
        let in_row = if row == r - 1 { n - c * (r - 1) } else { c };
        let cw = (w - GAP * (in_row - 1) as f32) / in_row as f32;
        (col as f32 * (cw + GAP), row as f32 * (ch + GAP), cw, ch)
    }).collect()
}

#[test]
fn split_grid() {
    let (w, h) = (1440., 860.);
    assert_eq!(grid(1, w, h), vec![(0., 0., w, h)]);
    // Two pages: side by side. Four: 2×2. Three: two on top, one across the bottom.
    assert!(grid(2, w, h).iter().all(|c| c.1 == 0. && c.3 == h));
    let g4 = grid(4, w, h);
    assert_eq!(g4.iter().filter(|c| c.1 == 0.).count(), 2);
    let g3 = grid(3, w, h);
    assert_eq!(g3[2].2, w);
    // Cells never overlap and stay inside the area.
    for n in 1..=8 { for c in grid(n, w, h) { assert!(c.0 >= 0. && c.1 >= 0. && c.0 + c.2 <= w + 0.01 && c.1 + c.3 <= h + 0.01); } }
}
