//! Lay out and paint one bar: modules in three sections (left, centre,
//! right), each module a row of items.

use crate::config::{BarConfig, Style};
use crate::modules::Item;
use crate::render::{Canvas, Painter};

/// Where an item was drawn (surface-local, logical pixels), for clicks and
/// tooltips.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub x0: i32,
    pub x1: i32,
    pub module: usize,
    pub item: usize,
}

/// A module's items with its spacing settings.
pub struct Placed<'a> {
    pub module: usize,
    pub margin: i32,
    pub spacing: i32,
    pub items: &'a [Item],
}

struct Measured {
    module: usize,
    margin: i32,
    spacing: i32,
    /// (item index, width)
    items: Vec<(usize, i32)>,
}

impl Measured {
    fn width(&self) -> i32 {
        let n = self.items.len() as i32;
        self.items.iter().map(|(_, w)| w).sum::<i32>() + self.spacing * (n - 1).max(0) + 2 * self.margin
    }
}

/// Paint a `w` x `h` (logical) bar at integer `scale`.
pub fn paint(
    painter: &mut Painter,
    bar: &BarConfig,
    style: &Style,
    sections: [Vec<Placed>; 3],
    w: i32,
    h: i32,
    scale: i32,
) -> (Canvas, Vec<Hit>) {
    let s = scale.max(1);
    let bg = bar.background.unwrap_or(style.background);
    let mut canvas = Canvas::new((w * s) as usize, (h * s) as usize, bg);
    let mut hits = Vec::new();

    // Measure every item: text width plus padding, at least min_width.
    let mut measured: Vec<Vec<Measured>> = Vec::new();
    for section in &sections {
        let mut v = Vec::new();
        for p in section {
            let items: Vec<(usize, i32)> = p
                .items
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    let t = painter.layout(&it.spans, s as f32, it.color);
                    let mut tw = (t.w + s - 1) / s;
                    if let Some(icon) = &it.icon {
                        tw += icon.w as i32 + if tw > 0 { 4 } else { 0 };
                    }
                    (i, (tw + 2 * it.padding).max(it.min_width))
                })
                .collect();
            if !items.is_empty() {
                v.push(Measured { module: p.module, margin: p.margin, spacing: p.spacing, items });
            }
        }
        measured.push(v);
    }
    let total = |v: &Vec<Measured>| v.iter().map(Measured::width).sum::<i32>();
    let starts = [0, (w - total(&measured[1])) / 2, w - total(&measured[2])];

    for (si, section) in measured.iter().enumerate() {
        let mut x = starts[si];
        for m in section {
            x += m.margin;
            let placed = sections[si].iter().find(|p| p.module == m.module).unwrap();
            for (k, (i, iw)) in m.items.iter().enumerate() {
                let it = &placed.items[*i];
                let t = painter.layout(&it.spans, s as f32, it.color);
                // Centre icon and text in the box (logical -> physical pixels).
                let iconw = it.icon.as_ref().map(|i| i.w as i32 + if t.w > 0 { 4 } else { 0 }).unwrap_or(0);
                let mut tx = x * s + (iw * s - t.w - iconw) / 2;
                if let Some(icon) = &it.icon {
                    let iy = (h * s - icon.h as i32) / 2 + it.offset_y * s;
                    canvas.blit_rgba(tx, iy, icon.w, icon.h, &icon.rgba);
                    tx += iconw;
                }
                let ty = (h * s - t.h) / 2 + it.offset_y * s;
                painter.draw(&mut canvas, &t, tx, ty, (x * s, 0, iw * s, h * s));
                hits.push(Hit { x0: x, x1: x + iw, module: m.module, item: *i });
                x += iw;
                if k + 1 < m.items.len() {
                    x += m.spacing;
                }
            }
            x += m.margin;
        }
    }
    canvas.round_corners(bar.radius_top * s, bar.radius_bottom * s);
    (canvas, hits)
}

/// The item under logical x, if any.
pub fn hit_at(hits: &[Hit], x: f64) -> Option<Hit> {
    hits.iter().copied().find(|h| x >= h.x0 as f64 && x < h.x1 as f64)
}
