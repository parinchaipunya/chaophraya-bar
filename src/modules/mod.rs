//! Modules produce items: a piece of styled text with click actions and a
//! tooltip. Most modules have one item; workspaces and the tray have several.

use std::os::fd::RawFd;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::{module_type, Color, Config, ModuleConfig, Style, Tooltip};
use crate::ipc::Snapshot;
use crate::markup::{self, Span};

pub mod chaophraya;
pub mod clock;
pub mod custom;
pub mod notifications;
pub mod pulse;
pub mod system;
pub mod tray;

/// What a click or scroll does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run a shell command.
    Shell(String),
    /// Send a command to chaophraya.
    Ipc(String),
    /// Toggle the idle inhibitor.
    ToggleIdle,
    /// Sent to the module that made the item (tray icons).
    Tray(crate::tray::Cmd),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Actions {
    pub left: Option<Action>,
    pub right: Option<Action>,
    pub middle: Option<Action>,
    pub up: Option<Action>,
    pub down: Option<Action>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub spans: Vec<Span>,
    pub color: Color,
    /// Tooltip markup.
    pub tooltip: Option<String>,
    pub actions: Actions,
    pub padding: i32,
    pub min_width: i32,
    pub offset_y: i32,
    /// Drawn instead of (before) the text: tray icons.
    pub icon: Option<std::sync::Arc<crate::icons::Icon>>,
}

/// State shared by several modules.
#[derive(Default)]
pub struct Shared {
    /// chaophraya's state (None when it isn't reachable).
    pub cp: Option<Snapshot>,
    pub idle_inhibited: bool,
}

pub trait Module {
    /// Next time `tick` should run.
    fn deadline(&self) -> Option<Instant> {
        None
    }
    /// Update; returns whether the items changed.
    fn tick(&mut self, _now: Instant) -> bool {
        false
    }
    /// File descriptors to watch for input.
    fn fds(&self) -> Vec<RawFd> {
        Vec::new()
    }
    fn readable(&mut self, _fd: RawFd) -> bool {
        false
    }
    /// SIGRTMIN+n arrived.
    fn signal(&mut self, _n: i32) -> bool {
        false
    }
    /// Real-time signals this module listens to.
    fn signals(&self) -> Vec<i32> {
        Vec::new()
    }
    fn items(&self, shared: &Shared) -> Vec<Item>;
    /// An `Action::Tray` on one of this module's items.
    fn command(&mut self, _cmd: &crate::tray::Cmd) {}
    /// A menu that arrived for one of this module's items.
    fn take_menu(&mut self) -> Option<(String, Vec<crate::tray::MenuEntry>)> {
        None
    }
}

/// Settings every module shares, resolved against [style].
pub struct Common {
    pub cfg: ModuleConfig,
    pub fg: Color,
    pub padding: i32,
    pub min_width: i32,
}

impl Common {
    pub fn new(cfg: &ModuleConfig, style: &Style) -> Common {
        Common {
            cfg: cfg.clone(),
            fg: style.foreground,
            padding: cfg.padding.unwrap_or(style.padding),
            min_width: cfg.min_width.unwrap_or(style.min_width),
        }
    }

    /// The format for `state` (`formats.STATE`), else `format`, else `default`.
    pub fn format<'a>(&'a self, state: &str, default: &'a str) -> &'a str {
        self.cfg.formats.get(state).or(self.cfg.format.as_ref()).map(String::as_str).unwrap_or(default)
    }

    pub fn interval(&self, default: f64) -> Duration {
        Duration::from_secs_f64(self.cfg.interval.unwrap_or(default).max(0.05))
    }

    /// Tooltip markup: the configured format filled by `fill`, else `default`.
    pub fn tooltip(&self, default: Option<String>, fill: impl FnOnce(&str) -> String) -> Option<String> {
        match &self.cfg.tooltip {
            Some(Tooltip::Enabled(false)) => None,
            Some(Tooltip::Format(f)) => Some(fill(f)),
            Some(Tooltip::Enabled(true)) | None => default,
        }
    }

    /// Configured click/scroll commands over `defaults`.
    pub fn actions(&self, defaults: Actions) -> Actions {
        let sh = |c: &Option<String>| c.as_ref().map(|c| Action::Shell(c.clone()));
        Actions {
            left: sh(&self.cfg.on_click).or(defaults.left),
            right: sh(&self.cfg.on_click_right).or(defaults.right),
            middle: sh(&self.cfg.on_click_middle).or(defaults.middle),
            up: sh(&self.cfg.on_scroll_up).or(defaults.up),
            down: sh(&self.cfg.on_scroll_down).or(defaults.down),
        }
    }

    /// An item showing `markup` in the colour for `states` (first that has
    /// one in `colors`, else `color`).
    pub fn item(&self, markup: &str, states: &[&str], tooltip: Option<String>, defaults: Actions) -> Item {
        let mut spans = markup::parse(markup);
        if let Some(max) = self.cfg.max_length {
            markup::truncate(&mut spans, max);
        }
        let color = states
            .iter()
            .find_map(|s| self.cfg.colors.get(*s))
            .or(self.cfg.color.as_ref())
            .copied()
            .unwrap_or(self.fg);
        Item {
            spans,
            color,
            tooltip,
            actions: self.actions(defaults),
            padding: self.padding,
            min_width: self.min_width,
            offset_y: self.cfg.offset_y.unwrap_or(0),
            icon: None,
        }
    }
}

/// A shell command whose process doesn't inherit the bar's blocked signals.
pub fn shell(cmd: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd).stdin(Stdio::null());
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    c
}

/// Format a number by a printf-like spec: "0.1f", ".2f", "" (as is).
pub fn fmt_num(v: f64, spec: &str) -> String {
    let p = spec.trim_end_matches('f').split('.').nth(1).and_then(|p| p.parse::<usize>().ok());
    match p {
        Some(p) => format!("{v:.p$}"),
        None if v.fract() == 0.0 => format!("{v:.0}"),
        None => format!("{v:.1}"),
    }
}

/// Instantiate every module the bars use (each name once).
pub fn build(config: &Config) -> Vec<(String, Box<dyn Module>)> {
    let mut names: Vec<&String> = Vec::new();
    for b in &config.bars {
        for m in b.left.iter().chain(&b.center).chain(&b.right) {
            if !names.contains(&m) {
                names.push(m);
            }
        }
    }
    let empty = ModuleConfig::default();
    names
        .into_iter()
        .map(|name| {
            let cfg = config.modules.get(name).unwrap_or(&empty);
            let c = Common::new(cfg, &config.style);
            let m: Box<dyn Module> = match module_type(name) {
                "clock" => Box::new(clock::Clock::new(c)),
                "cpu" => Box::new(system::Cpu::new(c)),
                "memory" => Box::new(system::Memory::new(c)),
                "temperature" => Box::new(system::Temperature::new(c)),
                "backlight" => Box::new(system::Backlight::new(c)),
                "battery" => Box::new(system::Battery::new(c)),
                "pulseaudio" => Box::new(pulse::Pulse::new(c)),
                "idle_inhibitor" => Box::new(system::IdleInhibitor::new(c)),
                "custom" => Box::new(custom::Custom::new(c)),
                "tray" => Box::new(tray::TrayModule::new(c)),
                "notifications" => Box::new(notifications::Notifications::new(c)),
                "chaophraya/workspaces" => Box::new(chaophraya::Workspaces::new(c)),
                "chaophraya/title" => Box::new(chaophraya::Title::new(c)),
                "chaophraya/keyboard" => Box::new(chaophraya::Keyboard::new(c)),
                "chaophraya/mode" => Box::new(chaophraya::Mode::new(c)),
                other => unreachable!("module type {other} passed the config check"),
            };
            (name.clone(), m)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(fmt_num(3.14159, "0.1f"), "3.1");
        assert_eq!(fmt_num(3.14159, ".2f"), "3.14");
        assert_eq!(fmt_num(42.0, ""), "42");
    }
}
