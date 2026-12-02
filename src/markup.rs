//! The part of Pango markup that waybar configs use: `<span color=...>`,
//! `<b>`, `<big>`, `<small>`, `<tt>`, `<u>`, `<i>` and the XML entities, plus
//! waybar-style `{placeholder}` / `{:strftime}` formatting.

use crate::config::Color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpanStyle {
    pub color: Option<Color>,
    /// Font size relative to the bar font.
    pub scale: f32,
    pub mono: bool,
    pub bold: bool,
    pub underline: bool,
}

impl Default for SpanStyle {
    fn default() -> Self {
        SpanStyle { color: None, scale: 1.0, mono: false, bold: false, underline: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: SpanStyle,
}

/// Escape text so it is shown literally inside markup.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Attributes of an opening tag: `span color='#fff' size="small"`.
fn attrs(tag: &str) -> Vec<(String, String)> {
    let mut v = Vec::new();
    let mut rest = tag;
    while let Some(eq) = rest.find('=') {
        let key = rest[..eq].split_whitespace().last().unwrap_or("").to_lowercase();
        let after = rest[eq + 1..].trim_start();
        let (val, next) = match after.chars().next() {
            Some(q @ ('\'' | '"')) => match after[1..].find(q) {
                Some(e) => (&after[1..1 + e], &after[e + 2..]),
                None => (&after[1..], ""),
            },
            _ => {
                let e = after.find(char::is_whitespace).unwrap_or(after.len());
                (&after[..e], &after[e..])
            }
        };
        v.push((key, val.to_owned()));
        rest = next;
    }
    v
}

fn apply_span_attrs(style: &mut SpanStyle, tag: &str) {
    for (k, v) in attrs(tag) {
        match k.as_str() {
            "color" | "foreground" | "fgcolor" | "fg" => {
                if let Ok(c) = Color::parse(&v) {
                    style.color = Some(c);
                }
            }
            "size" | "font_size" => {
                style.scale *= match v.as_str() {
                    "xx-small" => 0.58,
                    "x-small" => 0.69,
                    "small" | "smaller" => 0.83,
                    "large" | "larger" => 1.2,
                    "x-large" => 1.44,
                    "xx-large" => 1.73,
                    _ => 1.0,
                }
            }
            "weight" | "font_weight" => style.bold = matches!(v.as_str(), "bold" | "heavy" | "ultrabold" | "700" | "800" | "900"),
            "font_family" | "face" => style.mono = v.contains("mono"),
            "underline" => style.underline = v != "none",
            _ => {}
        }
    }
}

/// Parse markup into styled spans. Malformed tags are shown as text; unknown
/// tags are ignored.
pub fn parse(markup: &str) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut stack = vec![SpanStyle::default()];
    let mut text = String::new();
    let flush = |text: &mut String, spans: &mut Vec<Span>, style: SpanStyle| {
        if !text.is_empty() {
            let t = decode_entities(text);
            match spans.last_mut() {
                Some(last) if last.style == style => last.text.push_str(&t),
                _ => spans.push(Span { text: t, style }),
            }
            text.clear();
        }
    };
    let mut rest = markup;
    while let Some(lt) = rest.find('<') {
        text.push_str(&rest[..lt]);
        let after = &rest[lt + 1..];
        let Some(gt) = after.find('>') else {
            text.push('<');
            rest = after;
            continue;
        };
        let tag = after[..gt].trim();
        let name = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("").to_lowercase();
        let known = matches!(name.as_str(), "span" | "b" | "big" | "small" | "tt" | "u" | "i" | "s" | "sub" | "sup");
        if !known {
            // Not markup (e.g. "<3"): keep it as text.
            text.push('<');
            rest = after;
            continue;
        }
        let cur = *stack.last().unwrap();
        flush(&mut text, &mut spans, cur);
        if tag.starts_with('/') {
            if stack.len() > 1 {
                stack.pop();
            }
        } else {
            let mut s = cur;
            match name.as_str() {
                "span" => apply_span_attrs(&mut s, &tag[4..]),
                "b" => s.bold = true,
                "big" => s.scale *= 1.2,
                "small" => s.scale *= 0.83,
                "tt" => s.mono = true,
                "u" => s.underline = true,
                _ => {}
            }
            if !tag.ends_with('/') {
                stack.push(s);
            }
        }
        rest = &after[gt + 1..];
    }
    text.push_str(rest);
    let cur = *stack.last().unwrap();
    flush(&mut text, &mut spans, cur);
    spans
}

/// Total characters of the spans' text.
pub fn char_len(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

/// Cut spans to `max` characters, ending with "…".
pub fn truncate(spans: &mut Vec<Span>, max: usize) {
    if max == 0 || char_len(spans) <= max {
        return;
    }
    let mut left = max.saturating_sub(1);
    let mut out = Vec::new();
    for s in spans.drain(..) {
        if left == 0 {
            break;
        }
        let n = s.text.chars().count();
        if n <= left {
            left -= n;
            out.push(s);
        } else {
            out.push(Span { text: s.text.chars().take(left).collect(), style: s.style });
            left = 0;
        }
    }
    match out.last_mut() {
        Some(last) => last.text.push('…'),
        None => out.push(Span { text: "…".into(), style: SpanStyle::default() }),
    }
    *spans = out;
}

/// Replace `{key}` / `{key:spec}` / `{}` in `fmt` using `value(key, spec)`.
/// Unknown keys are left as they are; `{{` and `}}` are literal braces.
pub fn format(fmt: &str, mut value: impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(fmt.len());
    let mut chars = fmt.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if matches!(chars.peek(), Some((_, '{'))) => {
                chars.next();
                out.push('{');
            }
            '}' if matches!(chars.peek(), Some((_, '}'))) => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let Some(close) = fmt[i + 1..].find('}') else {
                    out.push_str(&fmt[i..]);
                    break;
                };
                let inner = &fmt[i + 1..i + 1 + close];
                let (key, spec) = inner.split_once(':').unwrap_or((inner, ""));
                match value(key.trim(), spec) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('{');
                        out.push_str(inner);
                        out.push('}');
                    }
                }
                // Skip past the closing brace.
                while let Some((j, _)) = chars.peek() {
                    if *j > i + close + 1 {
                        break;
                    }
                    chars.next();
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_and_entities() {
        let s = parse("<span color='#707880'>VOL</span> 5% &amp; <b>x</b>");
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].text, "VOL");
        assert_eq!(s[0].style.color, Some(Color([0x70, 0x78, 0x80, 0xff])));
        assert_eq!(s[1].text, " 5% & ");
        assert!(s[2].style.bold);
        let t = parse("<big>{2026}</big>\n<tt><small>a</small></tt>");
        assert!(t[0].style.scale > 1.0);
        assert!(t[2].style.mono && t[2].style.scale < 1.0);
        assert_eq!(parse("a <3 b")[0].text, "a <3 b");
        assert_eq!(parse(&escape("<b>&"))[0].text, "<b>&");
    }

    #[test]
    fn truncation() {
        let mut s = parse("<b>abc</b>defgh");
        truncate(&mut s, 5);
        assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<String>(), "abcd…");
    }

    #[test]
    fn formatting() {
        let f = |k: &str, spec: &str| match k {
            "volume" => Some("42".into()),
            "" => Some(format!("[{spec}]")),
            _ => None,
        };
        assert_eq!(format("VOL {volume}% {nope} {{x}}", f), "VOL 42% {nope} {x}");
        assert_eq!(format("{:%H:%M} {}", f), "[%H:%M] []");
    }
}
