//! `notifications`: dunst in one button: silent mode and past notifications.
//!
//! Shows how many past notifications there are; a click opens a menu: a
//! "Silent mode" toggle, the notifications of this session (dunst's history;
//! choosing one shows it again through `history-pop`, so its actions work
//! again), "Earlier" ones from previous sessions, "Show all…" (every message
//! in full) and "Clear all".
//!
//! dunst forgets its history when it restarts, so notifications are also
//! logged to a file by `chaophraya-bar log-notification`, run from a dunst
//! script for each notification; the log keeps a few days.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use super::{shell, Action, Actions, Common, Item, Module, Shared};
use crate::markup::format;
use crate::tray::{Cmd, MenuEntry};

/// Menu entry ids of "Clear all" and "Show all".
const CLEAR: i32 = -1;
const SHOW_ALL: i32 = -2;
const SILENT: i32 = -3;
/// Ids of "Earlier" entries: EARLIER - index.
const EARLIER: i32 = -1000;
/// Stack tag of re-shown earlier notifications (the logging script skips it).
const RECALL_TAG: &str = "chaophraya-bar-recall";
const DEFAULT_KEEP_DAYS: f64 = 3.0;
/// Most notifications listed in the menu; "Show all…" has every one.
const DEFAULT_MAX_ITEMS: usize = 10;
/// app_id of the "Show all" window (for window rules).
pub const VIEWER_APP_ID: &str = "chaophraya-bar-notifications";
/// Name used for this module's menu (stands in for a tray item id).
const MENU: &str = "notifications";

pub struct Notifications {
    c: Common,
    count: Option<u32>,
    /// dunst paused ("Silent mode", do not disturb).
    paused: bool,
    next: Instant,
    menu: Option<(String, Vec<MenuEntry>)>,
    viewers: Vec<Child>,
    /// The "Earlier" entries of the open menu, by position.
    earlier: Vec<Past>,
}

impl Notifications {
    pub fn new(c: Common) -> Self {
        Notifications { c, count: None, paused: false, next: Instant::now(), menu: None, viewers: Vec::new(), earlier: Vec::new() }
    }

    fn keep_days(&self) -> f64 {
        self.c.cfg.keep_days.unwrap_or(DEFAULT_KEEP_DAYS)
    }
}

fn dunstctl(args: &str) -> Option<String> {
    let out = shell(&format!("dunstctl {args}")).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Clone)]
struct Past {
    id: i32,
    app: String,
    summary: String,
    body: String,
    urgency: String,
    /// Microseconds: since boot as dunst records them, or since 1970 for
    /// logged ones (`seconds_ago` tells them apart).
    timestamp: i64,
}

// ---- the log of earlier sessions --------------------------------------------

fn log_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("chaophraya-bar").join("notifications.jsonl")
}

/// A dunst instance: this boot's id and its process id.
fn session_of(pid: u32) -> String {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    format!("{}:{pid}", boot.trim())
}

/// The session of the dunst that serves notifications on this D-Bus session
/// (the one dunstctl and notify-send talk to), if any.
fn current_session() -> Option<String> {
    let out = shell(
        "busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
         GetConnectionUnixProcessID s org.freedesktop.Notifications",
    )
    .stderr(Stdio::null())
    .output()
    .ok()?;
    // Reply: "u 1234"
    let pid = String::from_utf8_lossy(&out.stdout).split_whitespace().nth(1)?.parse().ok()?;
    Some(session_of(pid))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Logged {
    /// Wall clock, microseconds since 1970.
    t: i64,
    /// Session (see session_of) that showed it.
    s: String,
    a: String,
    sum: String,
    b: String,
    u: String,
}

fn read_log() -> Vec<Logged> {
    std::fs::read_to_string(log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn write_log(entries: &[Logged]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = log_path();
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    for e in entries {
        writeln!(f, "{}", serde_json::to_string(e).unwrap_or_default())?;
    }
    std::fs::rename(tmp, path)
}

/// `chaophraya-bar log-notification [--session PID] [--keep-days N]`, run
/// by a dunst script: append the notification described by dunst's DUNST_*
/// variables to the log and drop entries older than N days. The session is
/// the running dunst's (or dunst process PID's).
pub fn log_notification(args: &[String]) -> Result<(), String> {
    let mut pid = None;
    let mut keep = DEFAULT_KEEP_DAYS;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => pid = it.next().and_then(|p| p.parse::<u32>().ok()),
            "--keep-days" => keep = it.next().and_then(|d| d.parse().ok()).ok_or("--keep-days needs a number")?,
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    let session = match pid {
        Some(p) => session_of(p),
        None => current_session().ok_or("dunst isn't running")?,
    };
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    if var("DUNST_SUMMARY").is_empty() && var("DUNST_BODY").is_empty() {
        return Ok(());
    }
    let now = wall_now();
    let oldest = now - (keep * 86_400.0 * 1e6) as i64;
    let mut entries: Vec<Logged> = read_log().into_iter().filter(|e| e.t >= oldest).collect();
    entries.push(Logged {
        t: now,
        s: session,
        a: var("DUNST_APP_NAME"),
        sum: var("DUNST_SUMMARY"),
        b: var("DUNST_BODY"),
        u: var("DUNST_URGENCY"),
    });
    write_log(&entries).map_err(|e| format!("{}: {e}", log_path().display()))
}

/// Logged notifications of earlier sessions within `keep_days`, newest first.
fn earlier(keep_days: f64) -> Vec<Past> {
    let now = wall_now();
    let oldest = now - (keep_days * 86_400.0 * 1e6) as i64;
    let current = current_session();
    let mut out: Vec<Past> = read_log()
        .into_iter()
        .filter(|e| e.t >= oldest && Some(&e.s) != current.as_ref())
        .map(|e| Past { id: 0, app: e.a, summary: e.sum, body: e.b, urgency: e.u, timestamp: e.t })
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.timestamp));
    out
}

/// `dunstctl history`: {"data": [[{"id": {"data": 3}, "appname": {...}, ...}]]}
fn history() -> Vec<Past> {
    let Some(json) = dunstctl("history") else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else { return Vec::new() };
    let Some(list) = v["data"][0].as_array() else { return Vec::new() };
    let mut out: Vec<Past> = list
        .iter()
        .filter_map(|n| {
            Some(Past {
                id: n["id"]["data"].as_i64()? as i32,
                app: n["appname"]["data"].as_str().unwrap_or("").to_owned(),
                summary: n["summary"]["data"].as_str().unwrap_or("").to_owned(),
                body: n["body"]["data"].as_str().unwrap_or("").to_owned(),
                urgency: n["urgency"]["data"].as_str().unwrap_or("").to_owned(),
                timestamp: n["timestamp"]["data"].as_i64().unwrap_or(0),
            })
        })
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.timestamp));
    out
}

fn wall_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Seconds since `timestamp`. dunst stamps notifications with the
/// monotonic clock (µs since boot); a wall-clock stamp is handled too.
fn seconds_ago(timestamp: i64) -> i64 {
    let now = if timestamp > 1_000_000_000_000_000 {
        wall_now()
    } else {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec * 1_000_000 + ts.tv_nsec / 1000
    };
    (now - timestamp).max(0) / 1_000_000
}

/// "now", "5 min", "2 h", "3 d".
fn age(timestamp: i64) -> String {
    let s = seconds_ago(timestamp);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{} min", s / 60),
        3600..=86_399 => format!("{} h", s / 3600),
        _ => format!("{} d", s / 86_400),
    }
}

/// Clock time of `timestamp`: "14:32" today, else "Fri 27 Nov 14:32".
fn clock(timestamp: i64) -> String {
    use chrono::{Local, TimeZone};
    let secs = wall_now() / 1_000_000 - seconds_ago(timestamp);
    let Some(t) = Local.timestamp_opt(secs, 0).single() else { return String::new() };
    if t.date_naive() == Local::now().date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%a %d %b %H:%M").to_string()
    }
}

/// The whole history as text for a terminal pager (`chaophraya-bar
/// notifications [--keep-days N]`): this session's notifications, then
/// earlier sessions', newest first: app and time, summary, full message.
/// Colours unless NO_COLOR is set.
pub fn print_history(args: &[String]) -> String {
    let keep = match args {
        [flag, n] if flag == "--keep-days" => n.parse().unwrap_or(DEFAULT_KEEP_DAYS),
        _ => DEFAULT_KEEP_DAYS,
    };
    let colour = std::env::var_os("NO_COLOR").is_none();
    let c = |code: &str, s: &str| if colour { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_owned() };
    let now = history();
    let before = earlier(keep);
    if now.is_empty() && before.is_empty() {
        return "No past notifications.\n".into();
    }
    let mut out = String::new();
    print_list(&mut out, &now, &c);
    if !before.is_empty() {
        if !now.is_empty() {
            out.push('\n');
        }
        out.push_str(&c("1;2", &format!("Earlier sessions (last {keep} days)")));
        out.push_str("\n\n");
        print_list(&mut out, &before, &c);
    }
    out
}

fn print_list(out: &mut String, past: &[Past], c: &impl Fn(&str, &str) -> String) {
    let plain = |m: &str| crate::markup::parse(m).into_iter().map(|s| s.text).collect::<String>();
    for (i, p) in past.iter().enumerate() {
        if i > 0 {
            out.push_str(&c("2", &"─".repeat(48)));
            out.push('\n');
        }
        let app = if p.app.is_empty() { "(unknown app)" } else { &p.app };
        let app_colour = if p.urgency == "CRITICAL" { "1;31" } else { "1;33" };
        out.push_str(&format!("{}  {}\n", c(app_colour, app), c("2", &format!("{} · {}", clock(p.timestamp), age(p.timestamp)))));
        if !p.summary.is_empty() {
            out.push_str(&c("1", &plain(&p.summary)));
            out.push('\n');
        }
        let body = plain(&p.body);
        if !body.trim().is_empty() {
            out.push_str(body.trim_end());
            out.push('\n');
        }
    }
}

fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max {
        s.chars().take(max - 1).chain(std::iter::once('…')).collect()
    } else {
        s
    }
}

impl Module for Notifications {
    fn deadline(&self) -> Option<Instant> {
        Some(self.next)
    }

    fn tick(&mut self, now: Instant) -> bool {
        self.next = now + self.c.interval(2.0);
        self.viewers.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        // This session's (dunst) plus earlier sessions' (the log).
        let count = dunstctl("count history")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|n| n + earlier(self.keep_days()).len() as u32);
        let paused = dunstctl("is-paused").is_some_and(|s| s.trim() == "true");
        let changed = count != self.count || paused != self.paused;
        self.count = count;
        self.paused = paused;
        changed
    }

    fn signals(&self) -> Vec<i32> {
        self.c.cfg.signal.into_iter().collect()
    }

    /// Refresh now (e.g. a do-not-disturb script toggled dunst).
    fn signal(&mut self, _n: i32) -> bool {
        self.next = Instant::now();
        false
    }

    /// States: "silent" (dunst paused) first, then "empty" or "some".
    /// Hidden when dunst isn't running.
    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some(n) = self.count else { return Vec::new() };
        let count_state = if n == 0 { "empty" } else { "some" };
        let mut states = vec![count_state];
        if self.paused {
            states.insert(0, "silent");
        }
        let fill = |f: &str| format(f, |k, _| matches!(k, "" | "count").then(|| n.to_string()));
        let fmt = states.iter().find_map(|s| self.c.cfg.formats.get(*s)).map(String::as_str);
        let text = fill(fmt.unwrap_or_else(|| self.c.format("", "{count}")));
        let tip = format!(
            "{n} past notification{}{}",
            if n == 1 { "" } else { "s" },
            if self.paused { " — silent mode" } else { "" }
        );
        let tooltip = self.c.tooltip(Some(tip), fill);
        let defaults = Actions { left: Some(Action::Tray(Cmd::OpenMenu(MENU.into()))), ..Default::default() };
        vec![self.c.item(&text, &states, tooltip, defaults)]
    }

    fn command(&mut self, cmd: &Cmd) {
        match cmd {
            Cmd::OpenMenu(_) => {
                let mut past = history();
                let mut earlier = earlier(self.keep_days());
                let total = past.len() + earlier.len();
                let max = self.c.cfg.max_items.unwrap_or(DEFAULT_MAX_ITEMS);
                past.truncate(max);
                earlier.truncate(max - past.len());
                let hidden = total - past.len() - earlier.len();
                let entry = |id: i32, label: String, detail: String, enabled: bool| MenuEntry {
                    id,
                    label,
                    enabled,
                    separator: false,
                    toggle: None,
                    children: Vec::new(),
                    detail,
                };
                let sep = || MenuEntry { separator: true, ..entry(0, String::new(), String::new(), false) };
                let mut entries =
                    vec![MenuEntry { toggle: Some((false, self.paused)), ..entry(SILENT, "Silent mode".into(), String::new(), true) }, sep()];
                let first_past = entries.len();
                entries.extend(past.iter().map(|p| {
                    let text = if p.summary.is_empty() { p.app.clone() } else { format!("{}: {}", p.app, p.summary) };
                    entry(p.id, one_line(&text, 60), age(p.timestamp), true)
                }));
                self.earlier = earlier;
                if !self.earlier.is_empty() {
                    if entries.len() > first_past {
                        entries.push(sep());
                    }
                    entries.push(entry(0, "Earlier".into(), String::new(), false));
                    entries.extend(self.earlier.iter().enumerate().map(|(i, p)| {
                        let text = if p.summary.is_empty() { p.app.clone() } else { format!("{}: {}", p.app, p.summary) };
                        entry(EARLIER - i as i32, one_line(&text, 60), age(p.timestamp), true)
                    }));
                }
                if total == 0 {
                    entries.push(entry(0, "No past notifications".into(), String::new(), false));
                }
                let any = total > 0;
                entries.push(sep());
                let more = if hidden > 0 { format!("{hidden} more") } else { String::new() };
                entries.push(entry(SHOW_ALL, "Show all…".into(), more, any));
                entries.push(entry(CLEAR, "Clear all".into(), String::new(), any));
                self.menu = Some((MENU.into(), entries));
            }
            Cmd::MenuClick(_, id) => {
                if *id == SILENT {
                    let cmd = self.c.cfg.silent_toggle.clone().unwrap_or_else(|| "dunstctl set-paused toggle".into());
                    match shell(&cmd).spawn() {
                        Ok(child) => self.viewers.push(child),
                        Err(e) => eprintln!("chaophraya-bar: {cmd}: {e}"),
                    }
                    // dunstctl is quick; a script may take a moment.
                    self.next = Instant::now() + Duration::from_millis(300);
                    return;
                }
                if *id == SHOW_ALL {
                    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "chaophraya-bar".into());
                    let cmd = self.c.cfg.viewer.clone().unwrap_or_else(|| {
                        let days = self.keep_days();
                        format!(
                            "foot --app-id {VIEWER_APP_ID} --title Notifications -e sh -c '\"{exe}\" notifications --keep-days {days} | less -R --tilde'"
                        )
                    });
                    match shell(&cmd).spawn() {
                        Ok(child) => self.viewers.push(child),
                        Err(e) => eprintln!("chaophraya-bar: {cmd}: {e}"),
                    }
                } else if *id == CLEAR {
                    dunstctl("history-clear");
                    if let Err(e) = write_log(&[]) {
                        eprintln!("chaophraya-bar: {}: {e}", log_path().display());
                    }
                } else if *id <= EARLIER {
                    // Earlier sessions' notifications aren't in dunst: send
                    // them again (tagged so the logging script skips them).
                    if let Some(p) = self.earlier.get((EARLIER - *id) as usize) {
                        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
                        let urgency = match p.urgency.as_str() {
                            "CRITICAL" | "critical" => "critical",
                            "LOW" | "low" => "low",
                            _ => "normal",
                        };
                        let cmd = format!(
                            "notify-send -a {} -u {urgency} -h string:x-dunst-stack-tag:{RECALL_TAG} {} {}",
                            q(&p.app),
                            q(&p.summary),
                            q(&p.body)
                        );
                        if let Ok(child) = shell(&cmd).spawn() {
                            self.viewers.push(child);
                        }
                    }
                } else {
                    dunstctl(&format!("history-pop {id}"));
                }
                // Show the new count right away.
                self.next = Instant::now() + Duration::from_millis(100);
            }
            _ => {}
        }
    }

    fn take_menu(&mut self) -> Option<(String, Vec<MenuEntry>)> {
        self.menu.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_round_trip_and_pruning() {
        let dir = std::env::temp_dir().join(format!("cpbar-log-{}", std::process::id()));
        std::env::set_var("XDG_STATE_HOME", &dir);
        let old = Logged { t: wall_now() - 5 * 86_400 * 1_000_000, s: "x:1".into(), a: "old".into(), sum: "s".into(), b: String::new(), u: String::new() };
        write_log(&[old]).unwrap();
        std::env::set_var("DUNST_APP_NAME", "Thunderbird");
        std::env::set_var("DUNST_SUMMARY", "New mail");
        std::env::set_var("DUNST_BODY", "line 1\nline 2");
        log_notification(&["--session".into(), "4000000".into()]).unwrap();
        let log = read_log();
        assert_eq!(log.len(), 1, "the 5-day-old entry is pruned");
        assert_eq!(log[0].b, "line 1\nline 2");
        let e = earlier(3.0);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].app, "Thunderbird");
        assert!(age(e[0].timestamp) == "now");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lines_and_ages() {
        assert_eq!(one_line("a\n  b", 10), "a b");
        assert_eq!(one_line("abcdefghijk", 5), "abcd…");
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        let now = ts.tv_sec * 1_000_000;
        assert_eq!(age(now - 5 * 60 * 1_000_000), "5 min");
        assert_eq!(age(now), "now");
    }
}
