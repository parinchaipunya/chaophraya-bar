//! TOML configuration: `$XDG_CONFIG_HOME/chaophraya-bar/config.toml`.
//!
//! The layout follows waybar's: bars list module names per section, and
//! `[module.NAME]` tables configure each module (`format`, `on_click`, ...).
//! Styling that waybar does in CSS (colours, padding) lives in `[style]` and
//! in the module tables.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

/// Built-in config used when the user has none.
pub const DEFAULT_CONFIG: &str = include_str!("../default-config.toml");

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub style: Style,
    #[serde(rename = "bar")]
    pub bars: Vec<BarConfig>,
    #[serde(rename = "module")]
    pub modules: BTreeMap<String, ModuleConfig>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    /// "<family> <size in pt>".
    pub font: String,
    /// 100 (thin) .. 900 (black); 400 is regular.
    pub font_weight: u16,
    /// Family for <tt> in markup (e.g. the calendar tooltip).
    pub mono_font: String,
    pub background: Color,
    pub foreground: Color,
    /// Space inside a module, left and right of its text.
    pub padding: i32,
    /// Space around a module.
    pub margin: i32,
    pub min_width: i32,
    pub tooltip_background: Color,
    pub tooltip_foreground: Color,
    pub tooltip_border: Color,
    /// Milliseconds the pointer rests on a module before its tooltip shows.
    pub tooltip_delay: u64,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            font: "monospace 10".into(),
            font_weight: 400,
            mono_font: "monospace".into(),
            background: Color([0, 0, 0, 0x80]),
            foreground: Color([0xd8, 0xd8, 0xd8, 0xff]),
            padding: 6,
            margin: 2,
            min_width: 0,
            tooltip_background: Color([0x20, 0x20, 0x20, 0xf0]),
            tooltip_foreground: Color([0xd8, 0xd8, 0xd8, 0xff]),
            tooltip_border: Color([0x50, 0x50, 0x50, 0xff]),
            tooltip_delay: 500,
        }
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    #[default]
    Top,
    Bottom,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct BarConfig {
    pub name: String,
    pub position: Position,
    pub height: i32,
    /// Rounded corners on the top / bottom edge.
    pub radius_top: i32,
    pub radius_bottom: i32,
    /// Overrides style.background for this bar.
    pub background: Option<Color>,
    /// Keep windows from covering the bar.
    pub exclusive: bool,
    /// Outputs to show the bar on; empty: every output that shows a workspace.
    pub outputs: Vec<String>,
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
}

impl Default for BarConfig {
    fn default() -> Self {
        BarConfig {
            name: String::new(),
            position: Position::Top,
            height: 20,
            radius_top: 0,
            radius_bottom: 0,
            background: None,
            exclusive: true,
            outputs: Vec::new(),
            left: Vec::new(),
            center: Vec::new(),
            right: Vec::new(),
        }
    }
}

/// `tooltip = false` or `tooltip = "format"`.
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum Tooltip {
    Enabled(bool),
    Format(String),
}

/// Settings of one module. Each module type reads the keys it knows; the
/// rest are rejected by `check`.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ModuleConfig {
    pub format: Option<String>,
    /// Format per state, e.g. `formats = { muted = "muted" }`.
    pub formats: BTreeMap<String, String>,
    pub tooltip: Option<Tooltip>,
    /// Seconds between updates.
    pub interval: Option<f64>,
    pub color: Option<Color>,
    /// Text colour per state, e.g. `colors = { critical = "#ff6b00" }`.
    pub colors: BTreeMap<String, Color>,
    pub padding: Option<i32>,
    pub margin: Option<i32>,
    pub min_width: Option<i32>,
    /// Move the text down (positive) or up, in pixels.
    pub offset_y: Option<i32>,
    /// Characters before the text is cut with "…".
    pub max_length: Option<usize>,
    /// Space between the items of a module (workspaces, tray icons).
    pub spacing: Option<i32>,

    pub on_click: Option<String>,
    pub on_click_right: Option<String>,
    pub on_click_middle: Option<String>,
    pub on_scroll_up: Option<String>,
    pub on_scroll_down: Option<String>,

    /// Icons per state: battery `default`/`charging` (by charge level),
    /// idle_inhibitor `activated`/`deactivated`.
    pub icons: BTreeMap<String, Vec<String>>,
    /// battery: `states = { warning = 20, critical = 10 }`.
    pub states: BTreeMap<String, i32>,
    /// temperature: °C from which the module is `critical`.
    pub critical_threshold: Option<i32>,
    /// temperature: /sys/class/thermal/thermal_zone<N>.
    pub thermal_zone: Option<u32>,
    /// temperature: a hwmon temp*_input file instead of a thermal zone.
    pub hwmon_path: Option<String>,
    /// backlight / battery device name (default: the first one).
    pub device: Option<String>,
    /// pulseaudio / backlight: percent per scroll step (0 disables scrolling).
    pub scroll_step: Option<f64>,

    /// custom: shell command whose output is shown.
    pub exec: Option<String>,
    /// custom: "json" for {"text", "tooltip", "class"} lines.
    pub return_type: Option<String>,
    /// custom: re-run on SIGRTMIN+N (`pkill -RTMIN+N chaophraya-bar`).
    pub signal: Option<i32>,
    /// custom: restart a command that exited after this many seconds.
    pub restart_interval: Option<f64>,

    /// clock: calendar week start, "sunday" or "monday".
    pub first_weekday: Option<String>,
    /// clock: markup for today in the calendar; {} is the day.
    pub today_format: Option<String>,

    /// tray: icon size in pixels.
    pub icon_size: Option<i32>,

    /// notifications: command for "Show all" (default: the full history in
    /// `less` in a foot window).
    pub viewer: Option<String>,
    /// notifications: command for the "Silent mode" row (default:
    /// `dunstctl set-paused toggle`).
    pub silent_toggle: Option<String>,
    /// notifications: days of logged notifications from earlier sessions to
    /// show (see `chaophraya-bar log-notification`; default 3).
    pub keep_days: Option<f64>,
    /// notifications: most notifications listed in the menu (default 10);
    /// "Show all…" has the rest.
    pub max_items: Option<usize>,
}

/// 8-bit RGBA colour, written "#rrggbb" or "#rrggbbaa".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 4]);

impl Color {
    pub fn parse(s: &str) -> Result<Color, String> {
        let hex = s.trim().strip_prefix('#').ok_or_else(|| format!("invalid colour '{s}' (use #rrggbb or #rrggbbaa)"))?;
        let v = u32::from_str_radix(hex, 16).map_err(|_| format!("invalid colour '{s}'"))?;
        match hex.len() {
            3 => {
                let n = |i: u32| (((v >> (8 - 4 * i)) & 0xf) * 17) as u8;
                Ok(Color([n(0), n(1), n(2), 0xff]))
            }
            6 => Ok(Color([(v >> 16) as u8, (v >> 8) as u8, v as u8, 0xff])),
            8 => Ok(Color([(v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8])),
            _ => Err(format!("invalid colour '{s}' (use #rrggbb or #rrggbbaa)")),
        }
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Color::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Module types and the keys each of them uses (besides the common ones).
const MODULE_KEYS: &[(&str, &[&str])] = &[
    ("clock", &["first_weekday", "today_format"]),
    ("cpu", &[]),
    ("memory", &[]),
    ("temperature", &["critical_threshold", "thermal_zone", "hwmon_path"]),
    ("backlight", &["device", "scroll_step"]),
    ("battery", &["device", "icons", "states"]),
    ("pulseaudio", &["scroll_step"]),
    ("idle_inhibitor", &["icons"]),
    ("custom", &["exec", "return_type", "signal", "restart_interval"]),
    ("tray", &["icon_size"]),
    ("notifications", &["viewer", "silent_toggle", "signal", "keep_days", "max_items"]),
    ("chaophraya/workspaces", &[]),
    ("chaophraya/title", &[]),
    ("chaophraya/keyboard", &[]),
    ("chaophraya/mode", &[]),
];

/// Type of a module name: "clock#utc" -> "clock", "custom/dnd" -> "custom".
pub fn module_type(name: &str) -> &str {
    let base = name.split('#').next().unwrap_or(name);
    if base.starts_with("custom/") {
        "custom"
    } else {
        base
    }
}

impl Config {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("chaophraya-bar").join("config.toml")
    }

    /// Load `path` (default: the user's config, or the built-in one if there
    /// is none).
    /// CHAOPHRAYA_DEFAULT_CONFIG=1 (unadvertised, shared with chaophraya, for
    /// trying the defaults) ignores the user's file, reloads included.
    pub fn load(path: Option<&PathBuf>) -> Result<Config, String> {
        if path.is_none() && std::env::var_os("CHAOPHRAYA_DEFAULT_CONFIG").is_some_and(|v| v == "1") {
            return Self::parse(DEFAULT_CONFIG);
        }
        let p = path.cloned().unwrap_or_else(Self::path);
        match std::fs::read_to_string(&p) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && path.is_none() => Self::parse(DEFAULT_CONFIG),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        c.check()?;
        Ok(c)
    }

    fn check(&self) -> Result<(), String> {
        if self.bars.is_empty() {
            return Err("no [[bar]] defined".into());
        }
        let known = |t: &str| MODULE_KEYS.iter().find(|(k, _)| *k == t).map(|(_, keys)| *keys);
        for bar in &self.bars {
            if bar.height <= 0 {
                return Err(format!("bar '{}': height must be positive", bar.name));
            }
            for m in bar.left.iter().chain(&bar.center).chain(&bar.right) {
                if known(module_type(m)).is_none() {
                    return Err(format!("bar '{}': unknown module '{m}'", bar.name));
                }
            }
        }
        // Keys that only make sense for some module types.
        let specific: Vec<&str> = MODULE_KEYS.iter().flat_map(|(_, k)| k.iter().copied()).collect();
        for (name, m) in &self.modules {
            let Some(allowed) = known(module_type(name)) else {
                return Err(format!("[module.\"{name}\"]: unknown module type"));
            };
            let set = module_specific_keys(m);
            for key in set {
                if specific.contains(&key) && !allowed.contains(&key) {
                    return Err(format!("[module.\"{name}\"]: '{key}' doesn't apply to this module"));
                }
            }
            if module_type(name) == "custom" && m.exec.is_none() && m.format.is_none() {
                return Err(format!("[module.\"{name}\"]: a custom module needs exec or format"));
            }
        }
        Ok(())
    }
}

/// Module-specific keys that are set in `m`.
fn module_specific_keys(m: &ModuleConfig) -> Vec<&'static str> {
    let mut v = Vec::new();
    let mut add = |set: bool, k: &'static str| {
        if set {
            v.push(k)
        }
    };
    add(!m.icons.is_empty(), "icons");
    add(!m.states.is_empty(), "states");
    add(m.critical_threshold.is_some(), "critical_threshold");
    add(m.thermal_zone.is_some(), "thermal_zone");
    add(m.hwmon_path.is_some(), "hwmon_path");
    add(m.device.is_some(), "device");
    add(m.scroll_step.is_some(), "scroll_step");
    add(m.exec.is_some(), "exec");
    add(m.return_type.is_some(), "return_type");
    add(m.signal.is_some(), "signal");
    add(m.restart_interval.is_some(), "restart_interval");
    add(m.first_weekday.is_some(), "first_weekday");
    add(m.today_format.is_some(), "today_format");
    add(m.icon_size.is_some(), "icon_size");
    add(m.viewer.is_some(), "viewer");
    add(m.silent_toggle.is_some(), "silent_toggle");
    add(m.keep_days.is_some(), "keep_days");
    add(m.max_items.is_some(), "max_items");
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert!(!c.bars.is_empty());
    }

    #[test]
    fn colours() {
        assert_eq!(Color::parse("#ff6b00").unwrap(), Color([0xff, 0x6b, 0, 0xff]));
        assert_eq!(Color::parse("#00000080").unwrap(), Color([0, 0, 0, 0x80]));
        assert_eq!(Color::parse("#fff").unwrap(), Color([255, 255, 255, 255]));
        assert!(Color::parse("red").is_err());
    }

    #[test]
    fn checks() {
        let bar = "[[bar]]\nleft = [\"clock\"]\n";
        assert!(Config::parse(bar).is_ok());
        assert!(Config::parse("[[bar]]\nleft = [\"nope\"]\n").is_err());
        assert!(Config::parse(&format!("{bar}[module.clock]\nexec = \"x\"\n")).is_err());
        assert!(Config::parse(&format!("{bar}[module.clock]\nbogus = 1\n")).is_err());
        assert!(Config::parse(&format!("{bar}[module.\"custom/x\"]\nexec = \"date\"\nsignal = 3\n")).is_ok());
        assert_eq!(module_type("clock#2"), "clock");
        assert_eq!(module_type("custom/dnd"), "custom");
    }
}
