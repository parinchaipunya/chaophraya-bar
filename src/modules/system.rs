//! Modules that read /proc and /sys: cpu, memory, temperature, backlight,
//! battery; plus the idle inhibitor (state lives in `Shared`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{fmt_num, Action, Actions, Common, Item, Module, Shared};
use crate::markup::format;

fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_num(path: impl AsRef<std::path::Path>) -> Option<f64> {
    read(path)?.parse().ok()
}

/// The device directory `dir/name`, or the first entry of `dir` matching `pick`.
fn device(dir: &str, name: Option<&String>, pick: impl Fn(&str) -> bool) -> Option<PathBuf> {
    if let Some(n) = name {
        return Some(PathBuf::from(dir).join(n));
    }
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| pick(n))
        .collect();
    names.sort();
    names.first().map(|n| PathBuf::from(dir).join(n))
}

// ---- cpu ------------------------------------------------------------------

pub struct Cpu {
    c: Common,
    prev: Option<(u64, u64)>,
    usage: Option<u32>,
    next: Instant,
}

impl Cpu {
    pub fn new(c: Common) -> Self {
        Cpu { c, prev: None, usage: None, next: Instant::now() }
    }
}

/// (idle, total) jiffies from /proc/stat.
fn cpu_times() -> Option<(u64, u64)> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().next()?;
    let v: Vec<u64> = line.split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    Some((v[3] + v[4], v.iter().sum()))
}

impl Module for Cpu {
    fn deadline(&self) -> Option<Instant> {
        Some(self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        // Measure over one second at first, then over the interval.
        let first = self.prev.is_none();
        self.next = now + if first { Duration::from_secs(1) } else { self.c.interval(10.0) };
        let Some((idle, total)) = cpu_times() else { return false };
        let usage = self.prev.map(|(pi, pt)| {
            let (di, dt) = (idle.saturating_sub(pi), total.saturating_sub(pt));
            if dt == 0 {
                0
            } else {
                (100 * (dt - di.min(dt)) / dt) as u32
            }
        });
        self.prev = Some((idle, total));
        let changed = usage.is_some() && usage != self.usage;
        if usage.is_some() {
            self.usage = usage;
        }
        changed
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some(u) = self.usage else { return Vec::new() };
        let fill = |f: &str| format(f, |k, _| matches!(k, "" | "usage").then(|| u.to_string()));
        let text = fill(self.c.format("normal", "{usage}%"));
        let tooltip = self.c.tooltip(None, fill);
        vec![self.c.item(&text, &["normal"], tooltip, Actions::default())]
    }
}

// ---- memory ---------------------------------------------------------------

pub struct Memory {
    c: Common,
    /// (total, available) in KiB.
    mem: Option<(u64, u64)>,
    next: Instant,
}

impl Memory {
    pub fn new(c: Common) -> Self {
        Memory { c, mem: None, next: Instant::now() }
    }
}

impl Module for Memory {
    fn deadline(&self) -> Option<Instant> {
        Some(self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.next = now + self.c.interval(30.0);
        let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let get = |k: &str| {
            info.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok())
        };
        let mem = get("MemTotal:").zip(get("MemAvailable:"));
        let changed = mem != self.mem;
        self.mem = mem;
        changed
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some((total, avail)) = self.mem else { return Vec::new() };
        let used = total.saturating_sub(avail);
        let pct = (used as f64 * 100.0 / total.max(1) as f64).round();
        let gib = |kib: u64| kib as f64 / 1024.0 / 1024.0;
        let fill = |f: &str| {
            format(f, |k, spec| match k {
                "" | "percentage" => Some(fmt_num(pct, spec)),
                "used" => Some(fmt_num(gib(used), spec)),
                "total" => Some(fmt_num(gib(total), spec)),
                "avail" => Some(fmt_num(gib(avail), spec)),
                _ => None,
            })
        };
        let text = fill(self.c.format("normal", "{percentage}%"));
        let tooltip = self.c.tooltip(Some(fill("{used:0.1f}GiB used")), fill);
        vec![self.c.item(&text, &["normal"], tooltip, Actions::default())]
    }
}

// ---- temperature ----------------------------------------------------------

pub struct Temperature {
    c: Common,
    path: PathBuf,
    celsius: Option<f64>,
    next: Instant,
}

impl Temperature {
    pub fn new(c: Common) -> Self {
        let path = match &c.cfg.hwmon_path {
            Some(p) => PathBuf::from(p),
            None => PathBuf::from(format!("/sys/class/thermal/thermal_zone{}/temp", c.cfg.thermal_zone.unwrap_or(0))),
        };
        Temperature { c, path, celsius: None, next: Instant::now() }
    }
}

impl Module for Temperature {
    fn deadline(&self) -> Option<Instant> {
        Some(self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.next = now + self.c.interval(10.0);
        let t = read_num(&self.path).map(|m| (m / 1000.0).round());
        let changed = t != self.celsius;
        self.celsius = t;
        changed
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some(c) = self.celsius else { return Vec::new() };
        let critical = self.c.cfg.critical_threshold.is_some_and(|t| c >= t as f64);
        let state = if critical { "critical" } else { "normal" };
        let fill = |f: &str| {
            format(f, |k, spec| match k {
                "" | "temperatureC" => Some(fmt_num(c, spec)),
                "temperatureF" => Some(fmt_num((c * 9.0 / 5.0 + 32.0).round(), spec)),
                "temperatureK" => Some(fmt_num((c + 273.15).round(), spec)),
                _ => None,
            })
        };
        let text = fill(self.c.format(state, "{temperatureC}°C"));
        let tooltip = self.c.tooltip(Some(fill("{temperatureC}°C")), fill);
        vec![self.c.item(&text, &[state], tooltip, Actions::default())]
    }
}

// ---- backlight ------------------------------------------------------------

pub struct Backlight {
    c: Common,
    dir: Option<PathBuf>,
    /// (brightness, max)
    value: Option<(u64, u64)>,
    next: Instant,
}

impl Backlight {
    pub fn new(c: Common) -> Self {
        let dir = device("/sys/class/backlight", c.cfg.device.as_ref(), |_| true);
        Backlight { c, dir, value: None, next: Instant::now() }
    }
}

impl Module for Backlight {
    fn deadline(&self) -> Option<Instant> {
        self.dir.as_ref().map(|_| self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        // sysfs has no change events for brightness; reading two small files
        // twice a second is cheap.
        self.next = now + self.c.interval(0.5);
        let Some(dir) = &self.dir else { return false };
        let v = read_num(dir.join("brightness")).zip(read_num(dir.join("max_brightness"))).map(|(b, m)| (b as u64, m as u64));
        let changed = v != self.value;
        self.value = v;
        changed
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let (Some((b, max)), Some(dir)) = (self.value, &self.dir) else { return Vec::new() };
        let pct = (b as f64 * 100.0 / max.max(1) as f64).round();
        let fill = |f: &str| format(f, |k, spec| matches!(k, "" | "percent").then(|| fmt_num(pct, spec)));
        let text = fill(self.c.format("normal", "{percent}%"));
        let tooltip = self.c.tooltip(None, fill);
        // Scrolling sets the brightness through logind, like waybar does
        // (no root, no extra tool).
        let step = self.c.cfg.scroll_step.unwrap_or(1.0);
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let set = |delta: f64| {
            let target = ((pct + delta).clamp(1.0, 100.0) * max as f64 / 100.0).round() as u64;
            Action::Shell(format!(
                "busctl call org.freedesktop.login1 /org/freedesktop/login1/session/auto \
                 org.freedesktop.login1.Session SetBrightness ssu backlight {name} {target}"
            ))
        };
        let defaults = if step > 0.0 {
            Actions { up: Some(set(step)), down: Some(set(-step)), ..Default::default() }
        } else {
            Actions::default()
        };
        vec![self.c.item(&text, &["normal"], tooltip, defaults)]
    }
}

// ---- battery --------------------------------------------------------------

#[derive(Clone, PartialEq, Default)]
struct BatteryInfo {
    capacity: u32,
    status: String,
    /// Watts.
    power: f64,
    /// Hours until empty (discharging) or full (charging).
    hours: Option<f64>,
    cycles: Option<u64>,
    health: Option<f64>,
}

pub struct Battery {
    c: Common,
    dir: Option<PathBuf>,
    info: Option<BatteryInfo>,
    next: Instant,
}

impl Battery {
    pub fn new(c: Common) -> Self {
        let dir = device("/sys/class/power_supply", c.cfg.device.as_ref(), |n| n.starts_with("BAT"));
        Battery { c, dir, info: None, next: Instant::now() }
    }
}

fn battery_info(dir: &std::path::Path) -> Option<BatteryInfo> {
    let n = |f: &str| read_num(dir.join(f));
    let capacity = n("capacity")? as u32;
    let status = read(dir.join("status")).unwrap_or_default();
    // Energy in µWh and power in µW, or charge in µAh and current in µA.
    let volt = n("voltage_now").map(|v| v / 1e6);
    let (now, full, design, rate) = match (n("energy_now"), n("energy_full")) {
        (Some(e), Some(f)) => (e, f, n("energy_full_design"), n("power_now").unwrap_or(0.0)),
        _ => {
            let v = volt.unwrap_or(1.0);
            let c = n("charge_now")? * v;
            let f = n("charge_full")? * v;
            (c, f, n("charge_full_design").map(|d| d * v), n("current_now").unwrap_or(0.0) * v)
        }
    };
    let hours = match status.as_str() {
        "Discharging" if rate > 0.0 => Some(now / rate),
        "Charging" if rate > 0.0 => Some((full - now).max(0.0) / rate),
        _ => None,
    };
    Some(BatteryInfo {
        capacity: capacity.min(100),
        status,
        power: rate / 1e6,
        hours,
        cycles: n("cycle_count").map(|c| c as u64),
        health: design.filter(|d| *d > 0.0).map(|d| (full / d * 100.0).round()),
    })
}

impl Module for Battery {
    fn deadline(&self) -> Option<Instant> {
        self.dir.as_ref().map(|_| self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.next = now + self.c.interval(5.0);
        let info = self.dir.as_deref().and_then(battery_info);
        let changed = info != self.info;
        self.info = info;
        changed
    }

    /// States: the status ("charging", "discharging", "full", "plugged") and
    /// the lowest `states` threshold the charge is at or below.
    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some(b) = &self.info else { return Vec::new() };
        let status = match b.status.as_str() {
            "Charging" => "charging",
            "Discharging" => "discharging",
            "Full" => "full",
            _ => "plugged",
        };
        let level = self
            .c
            .cfg
            .states
            .iter()
            .filter(|(_, v)| b.capacity as i32 <= **v)
            .min_by_key(|(_, v)| **v)
            .map(|(k, _)| k.as_str());
        let mut states = vec![status];
        if let Some(l) = level {
            states.insert(0, l);
        }
        let icons = self
            .c
            .cfg
            .icons
            .get(status)
            .filter(|_| status == "charging")
            .or_else(|| self.c.cfg.icons.get("default"));
        let icon = icons
            .filter(|i| !i.is_empty())
            .map(|i| i[((b.capacity as usize * (i.len() - 1) + 50) / 100).min(i.len() - 1)].clone())
            .unwrap_or_default();
        let time = b
            .hours
            .map(|h| {
                let total = (h * 60.0).round() as u64;
                let (hh, mm) = (total / 60, total % 60);
                format(self.c.cfg.formats.get("time").map(String::as_str).unwrap_or("{H} h {M} min"), |k, _| match k {
                    "H" => Some(hh.to_string()),
                    "M" => Some(mm.to_string()),
                    "m" => Some(format!("{mm:02}")),
                    _ => None,
                })
            })
            .unwrap_or_default();
        let time_to = match (status, time.is_empty()) {
            (_, true) => b.status.clone(),
            ("charging", false) => format!("Time to full: {time}"),
            _ => format!("Time to empty: {time}"),
        };
        let fill = |f: &str| {
            format(f, |k, spec| match k {
                "" | "capacity" => Some(b.capacity.to_string()),
                "icon" => Some(icon.clone()),
                "time" => Some(time.clone()),
                "timeTo" => Some(time_to.clone()),
                "power" => Some(fmt_num(b.power, if spec.is_empty() { ".2f" } else { spec })),
                "cycles" => Some(b.cycles.map(|c| c.to_string()).unwrap_or_default()),
                "health" => Some(b.health.map(|h| fmt_num(h, spec)).unwrap_or_default()),
                "status" => Some(b.status.clone()),
                _ => None,
            })
        };
        let fmt = states.iter().find_map(|s| self.c.cfg.formats.get(*s)).map(String::as_str);
        let text = fill(fmt.unwrap_or_else(|| self.c.format("", "{capacity}% {icon}")));
        let tooltip = self.c.tooltip(Some(fill("{timeTo}")), fill);
        vec![self.c.item(&text, &states, tooltip, Actions::default())]
    }
}

// ---- idle inhibitor -------------------------------------------------------

pub struct IdleInhibitor(Common);

impl IdleInhibitor {
    pub fn new(c: Common) -> Self {
        IdleInhibitor(c)
    }
}

impl Module for IdleInhibitor {
    /// States "activated" / "deactivated"; a click toggles.
    fn items(&self, shared: &Shared) -> Vec<Item> {
        let state = if shared.idle_inhibited { "activated" } else { "deactivated" };
        let icon = self.0.cfg.icons.get(state).and_then(|i| i.first()).cloned().unwrap_or_else(|| state.to_owned());
        let fill = |f: &str| {
            format(f, |k, _| match k {
                "" | "icon" => Some(icon.clone()),
                "status" => Some(state.to_owned()),
                _ => None,
            })
        };
        let text = fill(self.0.format(state, "{icon}"));
        let tooltip = self.0.tooltip(Some(fill("Idle inhibitor: {status}")), fill);
        let defaults = Actions { left: Some(Action::ToggleIdle), ..Default::default() };
        vec![self.0.item(&text, &[state], tooltip, defaults)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_from_sysfs() {
        let d = std::env::temp_dir().join(format!("cpbar-bat-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (f, v) in [
            ("capacity", "57"),
            ("status", "Discharging"),
            ("energy_now", "30000000"),
            ("energy_full", "50000000"),
            ("energy_full_design", "57000000"),
            ("power_now", "10000000"),
            ("cycle_count", "123"),
        ] {
            std::fs::write(d.join(f), v).unwrap();
        }
        let b = battery_info(&d).unwrap();
        assert_eq!(b.capacity, 57);
        assert_eq!(b.hours, Some(3.0));
        assert_eq!(b.power, 10.0);
        assert_eq!(b.cycles, Some(123));
        std::fs::remove_dir_all(&d).ok();
    }
}
