//! Tray menus: layout and painting of one menu level (the popup surfaces
//! and pointer handling live in main.rs).

use crate::config::{Color, Style};
use crate::markup::{self, Span};
use crate::render::{Canvas, Painter};
use crate::tray::MenuEntry;

const PAD: i32 = 4;
const LEFT: i32 = 26;
const RIGHT: i32 = 24;
const SEP_H: i32 = 9;

pub struct Row {
    pub y0: i32,
    pub y1: i32,
    pub entry: usize,
}

pub struct Level {
    pub entries: Vec<MenuEntry>,
    pub rows: Vec<Row>,
    pub size: (i32, i32),
    pub hover: Option<usize>,
}

fn label(e: &MenuEntry) -> Vec<Span> {
    markup::parse(&markup::escape(&e.label))
}

fn detail(e: &MenuEntry) -> Vec<Span> {
    markup::parse(&markup::escape(&e.detail))
}

const DETAIL_GAP: i32 = 24;

impl Level {
    pub fn new(painter: &mut Painter, entries: Vec<MenuEntry>, fg: Color) -> Level {
        let mut rows = Vec::new();
        let mut y = PAD;
        let mut w = 120;
        for (i, e) in entries.iter().enumerate() {
            let h = if e.separator {
                SEP_H
            } else {
                let t = painter.layout(&label(e), 1.0, fg);
                let d = if e.detail.is_empty() { 0 } else { painter.layout(&detail(e), 1.0, fg).w + DETAIL_GAP };
                w = w.max(t.w + d + LEFT + RIGHT);
                t.h + 8
            };
            rows.push(Row { y0: y, y1: y + h, entry: i });
            y += h;
        }
        Level { entries, rows, size: (w + 2, y + PAD), hover: None }
    }

    /// The row (index into rows) at surface y, if it can be chosen.
    pub fn row_at(&self, y: f64) -> Option<usize> {
        let r = self.rows.iter().position(|r| y >= r.y0 as f64 && y < r.y1 as f64)?;
        let e = &self.entries[self.rows[r].entry];
        (!e.separator && e.enabled).then_some(r)
    }

    pub fn paint(&self, painter: &mut Painter, style: &Style, scale: i32) -> Canvas {
        let s = scale.max(1);
        let (w, h) = self.size;
        let mut c = Canvas::new((w * s) as usize, (h * s) as usize, Color([0, 0, 0, 0]));
        c.fill_rounded(0, 0, w * s, h * s, 6 * s, style.tooltip_border);
        c.fill_rounded(s, s, (w - 2) * s, (h - 2) * s, 5 * s, style.tooltip_background);
        let fg = style.tooltip_foreground;
        let dim = Color([fg.0[0], fg.0[1], fg.0[2], 0x70]);
        for (ri, r) in self.rows.iter().enumerate() {
            let e = &self.entries[r.entry];
            if e.separator {
                let y = (r.y0 + SEP_H / 2) * s;
                c.fill_rounded(8 * s, y, (w - 16) * s, s, 0, style.tooltip_border);
                continue;
            }
            if self.hover == Some(ri) {
                c.fill_rounded(3 * s, r.y0 * s, (w - 6) * s, (r.y1 - r.y0) * s, 4 * s, Color([fg.0[0], fg.0[1], fg.0[2], 0x30]));
            }
            let col = if e.enabled { fg } else { dim };
            let t = painter.layout(&label(e), s as f32, col);
            let ty = r.y0 * s + ((r.y1 - r.y0) * s - t.h) / 2;
            painter.draw(&mut c, &t, LEFT * s, ty, (0, 0, w * s, h * s));
            let mark = match e.toggle {
                Some((false, true)) => Some("✓"),
                Some((true, true)) => Some("●"),
                _ => None,
            };
            if let Some(m) = mark {
                let t = painter.layout(&markup::parse(m), s as f32, col);
                painter.draw(&mut c, &t, (LEFT * s - t.w) / 2, ty, (0, 0, w * s, h * s));
            }
            if !e.detail.is_empty() {
                let t = painter.layout(&detail(e), s as f32, dim);
                painter.draw(&mut c, &t, (w - RIGHT) * s - t.w, ty, (0, 0, w * s, h * s));
            }
            if !e.children.is_empty() {
                let t = painter.layout(&markup::parse("›"), s as f32, col);
                painter.draw(&mut c, &t, (w - RIGHT / 2) * s - t.w / 2, ty, (0, 0, w * s, h * s));
            }
        }
        c
    }
}
