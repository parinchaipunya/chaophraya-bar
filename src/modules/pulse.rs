//! Volume of the default output (PipeWire or PulseAudio), through `pactl`:
//! `pactl subscribe` reports changes, `pactl -f json list sinks` the values.

use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use super::{fmt_num, shell, Action, Actions, Common, Item, Module, Shared};
use crate::markup::{escape, format};

#[derive(Clone, PartialEq, Default)]
struct Sink {
    volume: u32,
    muted: bool,
    desc: String,
    bluetooth: bool,
}

pub struct Pulse {
    c: Common,
    child: Option<(Child, ChildStdout)>,
    buf: Vec<u8>,
    sink: Option<Sink>,
    /// Re-read the sink (soon after a change event, batching bursts).
    refresh_at: Option<Instant>,
    /// Restart `pactl subscribe` (after the sound server went away).
    restart_at: Option<Instant>,
}

impl Pulse {
    pub fn new(c: Common) -> Self {
        let mut p = Pulse { c, child: None, buf: Vec::new(), sink: None, refresh_at: Some(Instant::now()), restart_at: None };
        p.subscribe();
        p
    }

    fn subscribe(&mut self) {
        self.restart_at = None;
        let mut cmd = shell("exec pactl subscribe");
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                let out = child.stdout.take().unwrap();
                unsafe {
                    let fd = out.as_raw_fd();
                    libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
                }
                self.child = Some((child, out));
            }
            Err(_) => self.restart_at = Some(Instant::now() + Duration::from_secs(5)),
        }
    }

    fn read_sink() -> Option<Sink> {
        let out = |args: &str| shell(args).stderr(Stdio::null()).output().ok().filter(|o| o.status.success());
        let default = String::from_utf8(out("pactl get-default-sink")?.stdout).ok()?.trim().to_owned();
        let list: serde_json::Value = serde_json::from_slice(&out("pactl -f json list sinks")?.stdout).ok()?;
        let sink = list.as_array()?.iter().find(|s| s["name"] == default.as_str())?;
        let vols: Vec<f64> = sink["volume"]
            .as_object()?
            .values()
            .filter_map(|v| v["value_percent"].as_str()?.trim_end_matches('%').parse().ok())
            .collect();
        let volume = if vols.is_empty() { 0.0 } else { vols.iter().sum::<f64>() / vols.len() as f64 };
        Some(Sink {
            volume: volume.round() as u32,
            muted: sink["mute"].as_bool().unwrap_or(false),
            desc: sink["description"].as_str().unwrap_or("").to_owned(),
            bluetooth: default.starts_with("bluez"),
        })
    }
}

impl Drop for Pulse {
    fn drop(&mut self) {
        if let Some((mut c, _)) = self.child.take() {
            c.kill().ok();
            c.wait().ok();
        }
    }
}

impl Module for Pulse {
    fn deadline(&self) -> Option<Instant> {
        match (self.refresh_at, self.restart_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        if self.restart_at.is_some_and(|t| t <= now) {
            self.subscribe();
            self.refresh_at = Some(now);
        }
        if self.refresh_at.is_some_and(|t| t <= now) {
            self.refresh_at = None;
            let s = Self::read_sink();
            let changed = s != self.sink;
            self.sink = s;
            return changed;
        }
        false
    }

    fn fds(&self) -> Vec<RawFd> {
        self.child.as_ref().map(|(_, o)| vec![o.as_raw_fd()]).unwrap_or_default()
    }

    fn readable(&mut self, _fd: RawFd) -> bool {
        let Some((child, out)) = self.child.as_mut() else { return false };
        let mut chunk = [0u8; 4096];
        loop {
            match out.read(&mut chunk) {
                Ok(0) => {
                    // The sound server went away: try again later.
                    child.kill().ok();
                    child.wait().ok();
                    self.child = None;
                    self.restart_at = Some(Instant::now() + Duration::from_secs(2));
                    let changed = self.sink.is_some();
                    self.sink = None;
                    return changed;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        while let Some(nl) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            if line.contains(" on sink ") || line.contains(" on server") || line.contains(" on card") {
                self.refresh_at.get_or_insert(Instant::now() + Duration::from_millis(15));
            }
        }
        false
    }

    /// States: "muted", "bluetooth" (a Bluetooth output), "normal".
    fn items(&self, _: &Shared) -> Vec<Item> {
        let Some(s) = &self.sink else { return Vec::new() };
        let mut states = Vec::new();
        if s.muted {
            states.push("muted");
        }
        if s.bluetooth {
            states.push("bluetooth");
        }
        states.push("normal");
        let fill = |f: &str| {
            format(f, |k, spec| match k {
                "" | "volume" => Some(fmt_num(s.volume as f64, spec)),
                "desc" => Some(escape(&s.desc)),
                _ => None,
            })
        };
        let fmt = states.iter().find_map(|st| self.c.cfg.formats.get(*st)).map(String::as_str);
        let text = fill(fmt.unwrap_or_else(|| self.c.format("", "{volume}%")));
        let tooltip = self.c.tooltip(Some(escape(&s.desc)), fill);
        // Scrolling changes the volume, up to 100% (like waybar's default).
        let step = self.c.cfg.scroll_step.unwrap_or(1.0);
        let up = if s.volume as f64 + step >= 100.0 { "100%".to_owned() } else { format!("+{step}%") };
        let defaults = if step > 0.0 {
            Actions {
                up: Some(Action::Shell(format!("pactl set-sink-volume @DEFAULT_SINK@ {up}"))),
                down: Some(Action::Shell(format!("pactl set-sink-volume @DEFAULT_SINK@ -{step}%"))),
                ..Default::default()
            }
        } else {
            Actions::default()
        };
        vec![self.c.item(&text, &states, tooltip, defaults)]
    }
}
