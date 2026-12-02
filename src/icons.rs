//! Icons for the tray: freedesktop icon-theme lookup (the GTK theme, its
//! parents, hicolor, pixmaps), PNG and SVG decoding, and the raw ARGB
//! pixmaps StatusNotifierItems can send.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Straight-alpha RGBA pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Icon {
    /// Scale to fit `size` x `size` (box filter when shrinking).
    pub fn fit(&self, size: usize) -> Icon {
        if self.w == size && self.h == size || self.w == 0 || self.h == 0 {
            return self.clone();
        }
        let f = size as f32 / self.w.max(self.h) as f32;
        let (nw, nh) = (((self.w as f32 * f).round() as usize).max(1), ((self.h as f32 * f).round() as usize).max(1));
        let mut out = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                // Source area covered by this pixel.
                let (sx0, sx1) = ((x as f32 / f) as usize, (((x + 1) as f32 / f).ceil() as usize).min(self.w).max(1));
                let (sy0, sy1) = ((y as f32 / f) as usize, (((y + 1) as f32 / f).ceil() as usize).min(self.h).max(1));
                let mut acc = [0u32; 4];
                let mut n = 0;
                for sy in sy0..sy1.max(sy0 + 1) {
                    for sx in sx0..sx1.max(sx0 + 1) {
                        let o = (sy.min(self.h - 1) * self.w + sx.min(self.w - 1)) * 4;
                        let a = self.rgba[o + 3] as u32;
                        // Average in pre-multiplied space so edges don't darken.
                        acc[0] += self.rgba[o] as u32 * a;
                        acc[1] += self.rgba[o + 1] as u32 * a;
                        acc[2] += self.rgba[o + 2] as u32 * a;
                        acc[3] += a;
                        n += 1;
                    }
                }
                let o = (y * nw + x) * 4;
                if acc[3] > 0 {
                    out[o] = (acc[0] / acc[3]) as u8;
                    out[o + 1] = (acc[1] / acc[3]) as u8;
                    out[o + 2] = (acc[2] / acc[3]) as u8;
                }
                out[o + 3] = (acc[3] / n) as u8;
            }
        }
        Icon { w: nw, h: nh, rgba: out }
    }
}

/// An SNI pixmap: ARGB32 in network byte order.
pub fn from_argb(w: i32, h: i32, data: &[u8]) -> Option<Icon> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || data.len() < w * h * 4 {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for p in data[..w * h * 4].chunks_exact(4) {
        rgba.extend_from_slice(&[p[1], p[2], p[3], p[0]]);
    }
    Some(Icon { w, h, rgba })
}

pub fn load_file(path: &Path, size: usize) -> Option<Icon> {
    let data = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg" || e == "svgz") {
        load_svg(&data, size)
    } else {
        load_png(&data).map(|i| i.fit(size))
    }
}

fn load_png(data: &[u8]) -> Option<Icon> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..w * h * 4].to_vec(),
        png::ColorType::GrayscaleAlpha => buf[..w * h * 2].chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Rgb => buf[..w * h * 3].chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => buf[..w * h].iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        _ => return None,
    };
    Some(Icon { w, h, rgba })
}

fn load_svg(data: &[u8], size: usize) -> Option<Icon> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(data, &usvg::Options::default()).ok()?;
    let s = tree.size();
    let f = size as f32 / s.width().max(s.height());
    let mut pixmap = tiny_skia::Pixmap::new(size as u32, size as u32)?;
    let dx = (size as f32 - s.width() * f) / 2.0;
    let dy = (size as f32 - s.height() * f) / 2.0;
    resvg::render(&tree, tiny_skia::Transform::from_row(f, 0.0, 0.0, f, dx, dy), &mut pixmap.as_mut());
    // tiny-skia pixels are pre-multiplied; icons here are straight alpha.
    let mut rgba = pixmap.take();
    for p in rgba.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(Icon { w: size, h: size, rgba })
}

/// One directory of an icon theme (from index.theme).
#[derive(Clone, Debug)]
struct ThemeDir {
    path: String,
    size: u32,
    min: u32,
    max: u32,
    scalable: bool,
}

impl ThemeDir {
    /// How far this directory's icons are from `size` (0: fits).
    fn distance(&self, size: u32) -> u32 {
        if self.scalable && (self.min..=self.max).contains(&size) {
            0
        } else if size < self.min {
            self.min - size
        } else if size > self.max {
            size - self.max
        } else {
            self.size.abs_diff(size)
        }
    }
}

pub struct Loader {
    bases: Vec<PathBuf>,
    /// The theme and the themes it inherits from, then hicolor.
    themes: Vec<String>,
    dirs: HashMap<String, Vec<ThemeDir>>,
    found: HashMap<(String, u32, String), Option<PathBuf>>,
}

impl Loader {
    pub fn new() -> Loader {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
        let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or("/usr/local/share:/usr/share".into());
        let mut bases = vec![home.join(".icons"), data_home.join("icons")];
        bases.extend(data_dirs.split(':').map(|d| PathBuf::from(d).join("icons")));
        let mut l = Loader { bases, themes: Vec::new(), dirs: HashMap::new(), found: HashMap::new() };
        let gtk = std::fs::read_to_string(home.join(".config/gtk-3.0/settings.ini")).unwrap_or_default();
        let theme = gtk
            .lines()
            .find_map(|line| line.trim().strip_prefix("gtk-icon-theme-name").map(|v| v.trim_start_matches([' ', '=']).trim().to_owned()))
            .unwrap_or_else(|| "Adwaita".into());
        l.add_theme(&theme);
        l.add_theme("hicolor");
        l
    }

    fn add_theme(&mut self, name: &str) {
        if self.themes.iter().any(|t| t == name) {
            return;
        }
        let Some(index) = self.bases.iter().map(|b| b.join(name).join("index.theme")).find(|p| p.exists()) else {
            return;
        };
        let text = std::fs::read_to_string(index).unwrap_or_default();
        self.themes.push(name.to_owned());
        self.dirs.insert(name.to_owned(), parse_index(&text));
        let inherits = text.lines().find_map(|l| l.strip_prefix("Inherits=")).unwrap_or("").to_owned();
        for parent in inherits.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            self.add_theme(parent);
        }
    }

    /// The file for icon `name` at `size`, looking in `extra` (an item's
    /// IconThemePath) first.
    pub fn find(&mut self, name: &str, size: u32, extra: &str) -> Option<PathBuf> {
        let key = (name.to_owned(), size, extra.to_owned());
        if let Some(f) = self.found.get(&key) {
            return f.clone();
        }
        let f = self.lookup(name, size, extra);
        self.found.insert(key, f.clone());
        f
    }

    fn lookup(&self, name: &str, size: u32, extra: &str) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).exists().then(|| PathBuf::from(name));
        }
        let exts = ["png", "svg"];
        if !extra.is_empty() {
            if let Some(p) = find_in_tree(Path::new(extra), name, &exts, 4) {
                return Some(p);
            }
        }
        for theme in &self.themes {
            let mut best: Option<(u32, PathBuf)> = None;
            for d in &self.dirs[theme] {
                let dist = d.distance(size);
                if best.as_ref().is_some_and(|(b, _)| *b <= dist) {
                    continue;
                }
                for base in &self.bases {
                    for e in exts {
                        let p = base.join(theme).join(&d.path).join(format!("{name}.{e}"));
                        if p.exists() {
                            best = Some((dist, p));
                            break;
                        }
                    }
                }
            }
            if let Some((_, p)) = best {
                return Some(p);
            }
        }
        exts.iter().map(|e| PathBuf::from(format!("/usr/share/pixmaps/{name}.{e}"))).find(|p| p.exists())
    }
}

fn find_in_tree(dir: &Path, name: &str, exts: &[&str], depth: u32) -> Option<PathBuf> {
    for e in exts {
        let p = dir.join(format!("{name}.{e}"));
        if p.exists() {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subs.sort();
    subs.iter().find_map(|s| find_in_tree(s, name, exts, depth - 1))
}

fn parse_index(text: &str) -> Vec<ThemeDir> {
    let mut dirs = Vec::new();
    let mut cur: Option<(String, HashMap<String, String>)> = None;
    let finish = |c: Option<(String, HashMap<String, String>)>, dirs: &mut Vec<ThemeDir>| {
        if let Some((path, kv)) = c {
            let num = |k: &str| kv.get(k).and_then(|v| v.parse::<u32>().ok());
            let Some(size) = num("Size") else { return };
            let scale = num("Scale").unwrap_or(1).max(1);
            let ty = kv.get("Type").map(String::as_str).unwrap_or("Threshold");
            let threshold = num("Threshold").unwrap_or(2);
            let (min, max) = match ty {
                "Scalable" => (num("MinSize").unwrap_or(size), num("MaxSize").unwrap_or(size)),
                "Fixed" => (size, size),
                _ => (size.saturating_sub(threshold), size + threshold),
            };
            // Directories for HiDPI (Scale=2) hold icons at size*scale.
            let k = scale;
            dirs.push(ThemeDir { path, size: size * k, min: min * k, max: max * k, scalable: ty == "Scalable" });
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(sec) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            finish(cur.take(), &mut dirs);
            if sec != "Icon Theme" {
                cur = Some((sec.to_owned(), HashMap::new()));
            }
        } else if let (Some((_, kv)), Some((k, v))) = (cur.as_mut(), line.split_once('=')) {
            kv.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    finish(cur, &mut dirs);
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_and_fit() {
        let i = from_argb(1, 1, &[0x80, 1, 2, 3]).unwrap();
        assert_eq!(i.rgba, [1, 2, 3, 0x80]);
        let big = Icon { w: 4, h: 4, rgba: [255, 0, 0, 255].repeat(16) };
        let s = big.fit(2);
        assert_eq!((s.w, s.h), (2, 2));
        assert_eq!(&s.rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn index_dirs() {
        let d = parse_index("[Icon Theme]\nDirectories=a,b\n[a]\nSize=16\nType=Fixed\n[b]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].distance(16), 0);
        assert_eq!(d[0].distance(22), 6);
        assert_eq!(d[1].distance(22), 0);
    }
}
