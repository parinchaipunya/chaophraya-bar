//! Software rendering into shared-memory buffers: a pre-multiplied ARGB8888
//! canvas, rounded corners, and text (cosmic-text) with per-span styles.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap};

use crate::config::Color;
use crate::markup::Span;

/// Pre-multiplied ARGB8888 pixels.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

fn premul(c: Color) -> u32 {
    let [r, g, b, a] = c.0.map(u32::from);
    (a << 24) | ((r * a / 255) << 16) | ((g * a / 255) << 8) | (b * a / 255)
}

impl Canvas {
    pub fn new(w: usize, h: usize, bg: Color) -> Canvas {
        Canvas { w, h, px: vec![premul(bg); w * h] }
    }

    /// Draw colour `c` over pixel (x, y) with coverage `cov` (0-255).
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, cov: u32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let a = c.0[3] as u32 * cov / 255;
        if a == 0 {
            return;
        }
        let i = y as usize * self.w + x as usize;
        let d = self.px[i];
        let inv = 255 - a;
        let ch = |shift: u32, s: u32| ((s * a / 255) + ((d >> shift) & 0xff) * inv / 255).min(255);
        let [r, g, b, _] = c.0.map(u32::from);
        self.px[i] = (ch(24, 255) << 24) | (ch(16, r) << 16) | (ch(8, g) << 8) | ch(0, b);
    }

    /// Fill a rectangle with rounded corners of radius `r` (anti-aliased).
    pub fn fill_rounded(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: Color) {
        let r = r.min(w / 2).min(h / 2).max(0);
        for yy in 0..h {
            for xx in 0..w {
                let cov = corner_coverage(xx, yy, w, h, r, r);
                if cov > 0 {
                    self.blend(x + xx, y + yy, c, cov);
                }
            }
        }
    }

    /// Cut the corners of the whole canvas: radius `top` for the two top
    /// corners, `bottom` for the two bottom ones.
    pub fn round_corners(&mut self, top: i32, bottom: i32) {
        let (w, h) = (self.w as i32, self.h as i32);
        let max = top.max(bottom);
        if max <= 0 {
            return;
        }
        for y in (0..max.min(h)).chain((h - max).max(0)..h) {
            for x in (0..max.min(w)).chain((w - max).max(0)..w) {
                let cov = corner_coverage(x, y, w, h, top, bottom);
                if cov < 255 {
                    let i = y as usize * self.w + x as usize;
                    let p = self.px[i];
                    let sc = |s: u32| ((p >> s) & 0xff) * cov / 255;
                    self.px[i] = (sc(24) << 24) | (sc(16) << 16) | (sc(8) << 8) | sc(0);
                }
            }
        }
    }

    /// Copy straight-alpha RGBA pixels (tray icons) (`iw` x `ih`) to (x, y).
    pub fn blit_rgba(&mut self, x: i32, y: i32, iw: usize, ih: usize, rgba: &[u8]) {
        for yy in 0..ih {
            for xx in 0..iw {
                let o = (yy * iw + xx) * 4;
                if let Some(p) = rgba.get(o..o + 4) {
                    self.blend(x + xx as i32, y + yy as i32, Color([p[0], p[1], p[2], p[3]]), 255);
                }
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.px.iter().flat_map(|p| p.to_le_bytes()).collect()
    }
}

/// Coverage (0-255) of pixel (x, y) in a w x h box with rounded corners.
fn corner_coverage(x: i32, y: i32, w: i32, h: i32, top: i32, bottom: i32) -> u32 {
    let r = if y < h / 2 { top } else { bottom };
    if r <= 0 {
        return 255;
    }
    let cx = if x < r { r } else if x >= w - r { w - r } else { return 255 };
    let cy = if y < r && y < h / 2 { r } else if y >= h - r && y >= h / 2 { h - r } else { return 255 };
    // Distance from the corner circle's centre to the pixel centre.
    let dx = (x as f32 + 0.5) - cx as f32;
    let dy = (y as f32 + 0.5) - cy as f32;
    let d = (dx * dx + dy * dy).sqrt();
    ((r as f32 - d + 0.5).clamp(0.0, 1.0) * 255.0) as u32
}

/// Shaped text, ready to draw.
pub struct TextLayout {
    buffer: Buffer,
    pub w: i32,
    pub h: i32,
    /// Underlines: (x0, x1, y) relative to the text's top-left.
    underlines: Vec<(f32, f32, f32)>,
    color: Color,
    /// Alpha of each text colour (by RGB): cosmic-text drops it for
    /// ordinary glyphs, so it is applied when drawing.
    alphas: Vec<([u8; 3], u8)>,
}

pub struct Painter {
    fonts: FontSystem,
    cache: SwashCache,
    family: String,
    mono: String,
    /// Font size in pixels at scale 1.
    px: f32,
    weight: u16,
    layouts: HashMap<String, Rc<TextLayout>>,
}

impl Painter {
    /// `font` is "<family> <size in pt>", e.g. "JetBrainsMono Nerd Font Propo 10".
    pub fn new(font: &str, weight: u16, mono: &str) -> Painter {
        let (family, size) = match font.rsplit_once(' ') {
            Some((f, s)) if s.parse::<f32>().is_ok() => (f.to_owned(), s.parse::<f32>().unwrap()),
            _ => (font.to_owned(), 10.0),
        };
        Painter {
            fonts: FontSystem::new(),
            cache: SwashCache::new(),
            family,
            mono: mono.to_owned(),
            px: size * 96.0 / 72.0,
            weight,
            layouts: HashMap::new(),
        }
    }

    /// Shape `spans` (default colour `color`) at integer output `scale`.
    pub fn layout(&mut self, spans: &[Span], scale: f32, color: Color) -> Rc<TextLayout> {
        let key = format!("{spans:?}|{scale}|{color:?}");
        if let Some(l) = self.layouts.get(&key) {
            return l.clone();
        }
        if self.layouts.len() > 512 {
            self.layouts.clear();
        }
        let base = self.px * scale;
        let metrics = Metrics::new(base, (base * 1.25).ceil());
        let mut buf = Buffer::new(&mut self.fonts, metrics);
        buf.set_wrap(&mut self.fonts, Wrap::None);
        buf.set_size(&mut self.fonts, None, None);
        let (family, mono, weight) = (self.family.clone(), self.mono.clone(), self.weight);
        let attrs_of = |i: usize, s: &Span| {
            let st = s.style;
            let fam = if st.mono { Family::Name(&mono) } else { Family::Name(&family) };
            let mut a = Attrs::new().family(fam).weight(Weight(if st.bold { 700 } else { weight })).metadata(i);
            if let Some(c) = st.color {
                let [r, g, b, al] = c.0;
                a = a.color(cosmic_text::Color::rgba(r, g, b, al));
            }
            if (st.scale - 1.0).abs() > 0.01 {
                let p = base * st.scale;
                a = a.metrics(Metrics::new(p, (p * 1.25).ceil()));
            }
            a
        };
        let rich: Vec<(&str, Attrs)> = spans.iter().enumerate().map(|(i, s)| (s.text.as_str(), attrs_of(i, s))).collect();
        let default = Attrs::new().family(Family::Name(&family)).weight(Weight(weight));
        buf.set_rich_text(&mut self.fonts, rich, default, Shaping::Advanced);
        buf.shape_until_scroll(&mut self.fonts, false);
        let mut w = 0.0f32;
        let mut h = 0.0f32;
        let mut underlines = Vec::new();
        for run in buf.layout_runs() {
            w = w.max(run.line_w);
            h = h.max(run.line_top + run.line_height);
            let mut cur: Option<(f32, f32)> = None;
            for g in run.glyphs {
                let ul = spans.get(g.metadata).is_some_and(|s| s.style.underline);
                match (&mut cur, ul) {
                    (Some((_, x1)), true) => *x1 = g.x + g.w,
                    (None, true) => cur = Some((g.x, g.x + g.w)),
                    (Some(_), false) => underlines.push((cur.take().unwrap(), run.line_y + 2.0 * scale)),
                    (None, false) => {}
                }
            }
            if let Some(c) = cur {
                underlines.push((c, run.line_y + 2.0 * scale));
            }
        }
        let mut alphas = vec![([color.0[0], color.0[1], color.0[2]], color.0[3])];
        for sp in spans {
            if let Some(c) = sp.style.color {
                alphas.push(([c.0[0], c.0[1], c.0[2]], c.0[3]));
            }
        }
        let layout = Rc::new(TextLayout {
            alphas,
            buffer: buf,
            w: w.ceil() as i32,
            h: h.ceil().max(metrics.line_height) as i32,
            underlines: underlines.into_iter().map(|((a, b), y)| (a, b, y)).collect(),
            color,
        });
        self.layouts.insert(key, layout.clone());
        layout
    }

    /// Draw `t` with its top-left at (x, y), clipped to `clip` (x, y, w, h).
    pub fn draw(&mut self, canvas: &mut Canvas, t: &TextLayout, x: i32, y: i32, clip: (i32, i32, i32, i32)) {
        let (cx0, cy0) = (clip.0, clip.1);
        let (cx1, cy1) = (clip.0 + clip.2, clip.1 + clip.3);
        let [r, g, b, a] = t.color.0;
        t.buffer.draw(&mut self.fonts, &mut self.cache, cosmic_text::Color::rgba(r, g, b, a), |gx, gy, w, h, c| {
            let col = Color([c.r(), c.g(), c.b(), 255]);
            let base = t.alphas.iter().find(|(rgb, _)| *rgb == [c.r(), c.g(), c.b()]).map(|(_, a)| *a as u32).unwrap_or(255);
            let cov = c.a() as u32 * base / 255;
            for dy in 0..h as i32 {
                for dx in 0..w as i32 {
                    let (px, py) = (x + gx + dx, y + gy + dy);
                    if px >= cx0 && px < cx1 && py >= cy0 && py < cy1 {
                        canvas.blend(px, py, col, cov);
                    }
                }
            }
        });
        for (x0, x1, uy) in &t.underlines {
            let yy = y + *uy as i32;
            if yy >= cy0 && yy < cy1 {
                for xx in (x + *x0 as i32).max(cx0)..(x + *x1 as i32).min(cx1) {
                    canvas.blend(xx, yy, t.color, 255);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending() {
        let mut c = Canvas::new(2, 1, Color([0, 0, 0, 0x80]));
        assert_eq!(c.px[0], 0x8000_0000);
        c.blend(0, 0, Color([255, 255, 255, 255]), 255);
        assert_eq!(c.px[0], 0xffff_ffff);
        c.blend(1, 0, Color([255, 0, 0, 255]), 0);
        assert_eq!(c.px[1], 0x8000_0000);
    }

    #[test]
    fn corners() {
        let mut c = Canvas::new(20, 20, Color([255, 255, 255, 255]));
        c.round_corners(8, 0);
        assert_eq!(c.px[0] >> 24, 0); // top-left corner cut
        assert_eq!(c.px[19 * 20] >> 24, 255); // bottom-left kept
        assert_eq!(c.px[10 * 20 + 10] >> 24, 255);
    }
}
