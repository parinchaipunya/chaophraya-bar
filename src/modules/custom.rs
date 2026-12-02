//! `custom/NAME`: shows a command's output, as waybar's custom modules do.
//!
//! - A command that keeps running updates the module with every line.
//! - A command that exits gives its result: text, or "text\ntooltip\nclass",
//!   or with `return_type = "json"` {"text", "tooltip", "class", "alt"}.
//!   It runs again every `interval` seconds, on SIGRTMIN+`signal`, or after
//!   `restart_interval` seconds.
//! - Without `exec`, the module just shows `format`.

use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use super::{shell, Actions, Common, Item, Module, Shared};
use crate::markup::format;

#[derive(Clone, Default, PartialEq)]
struct Output {
    text: String,
    tooltip: Option<String>,
    classes: Vec<String>,
    alt: String,
    percentage: Option<f64>,
}

pub struct Custom {
    c: Common,
    child: Option<(Child, ChildStdout)>,
    buf: Vec<u8>,
    /// Lines of the current run.
    lines: Vec<String>,
    out: Output,
    next_run: Option<Instant>,
    started: Instant,
}

impl Custom {
    pub fn new(c: Common) -> Self {
        let has_exec = c.cfg.exec.is_some();
        Custom {
            c,
            child: None,
            buf: Vec::new(),
            lines: Vec::new(),
            out: Output::default(),
            next_run: has_exec.then(Instant::now),
            started: Instant::now(),
        }
    }

    fn json(&self) -> bool {
        self.c.cfg.return_type.as_deref() == Some("json")
    }

    fn run(&mut self, now: Instant) {
        self.next_run = None;
        let Some(cmd) = self.c.cfg.exec.clone() else { return };
        self.stop();
        let mut c = shell(&cmd);
        c.stdout(Stdio::piped());
        match c.spawn() {
            Ok(mut child) => {
                let out = child.stdout.take().unwrap();
                unsafe {
                    let fd = out.as_raw_fd();
                    libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
                }
                self.child = Some((child, out));
                self.lines.clear();
                self.buf.clear();
                self.started = now;
            }
            Err(e) => {
                eprintln!("chaophraya-bar: {cmd}: {e}");
                self.schedule(now);
            }
        }
    }

    fn stop(&mut self) {
        if let Some((mut c, _)) = self.child.take() {
            c.kill().ok();
            c.wait().ok();
        }
    }

    /// After a run ended: when to run again.
    fn schedule(&mut self, now: Instant) {
        if let Some(i) = self.c.cfg.interval {
            self.next_run = Some((self.started + Duration::from_secs_f64(i.max(0.1))).max(now));
        } else if let Some(r) = self.c.cfg.restart_interval {
            self.next_run = Some(now + Duration::from_secs_f64(r.max(0.1)));
        }
    }

    fn parse_json(line: &str) -> Option<Output> {
        let v: serde_json::Value = serde_json::from_str(line).ok()?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
        let classes = match v.get("class") {
            Some(serde_json::Value::String(c)) => vec![c.clone()],
            Some(serde_json::Value::Array(a)) => a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect(),
            _ => Vec::new(),
        };
        Some(Output {
            text: s("text").unwrap_or_default(),
            tooltip: s("tooltip").filter(|t| !t.is_empty()),
            classes,
            alt: s("alt").unwrap_or_default(),
            percentage: v.get("percentage").and_then(|p| p.as_f64()),
        })
    }
}

impl Drop for Custom {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Module for Custom {
    fn deadline(&self) -> Option<Instant> {
        self.next_run
    }

    fn tick(&mut self, now: Instant) -> bool {
        if self.next_run.is_some_and(|t| t <= now) {
            self.run(now);
        }
        false
    }

    fn fds(&self) -> Vec<RawFd> {
        self.child.as_ref().map(|(_, o)| vec![o.as_raw_fd()]).unwrap_or_default()
    }

    fn readable(&mut self, _fd: RawFd) -> bool {
        let Some((_, out)) = self.child.as_mut() else { return false };
        let mut chunk = [0u8; 4096];
        let mut eof = false;
        loop {
            match out.read(&mut chunk) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    eof = true;
                    break;
                }
            }
        }
        if eof && !self.buf.is_empty() && !self.buf.ends_with(b"\n") {
            self.buf.push(b'\n');
        }
        let before = self.out.clone();
        while let Some(nl) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..nl + 1).collect();
            let line = String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_owned();
            if self.json() {
                if let Some(o) = Self::parse_json(&line) {
                    self.out = o;
                }
            } else {
                // While the command runs, every line is the new text.
                self.lines.push(line.clone());
                if self.lines.len() == 1 || !eof {
                    self.out = Output { text: line, ..Default::default() };
                }
            }
        }
        if eof {
            if !self.json() && self.lines.len() > 1 && self.lines.len() <= 3 {
                // A one-shot result: text, tooltip, class.
                self.out = Output {
                    text: self.lines[0].clone(),
                    tooltip: self.lines.get(1).filter(|t| !t.is_empty()).cloned(),
                    classes: self.lines.get(2).map(|c| vec![c.clone()]).unwrap_or_default(),
                    ..Default::default()
                };
            }
            if let Some((mut c, _)) = self.child.take() {
                c.wait().ok();
            }
            self.schedule(Instant::now());
        }
        self.out != before
    }

    fn signals(&self) -> Vec<i32> {
        self.c.cfg.signal.into_iter().collect()
    }

    fn signal(&mut self, n: i32) -> bool {
        if self.c.cfg.signal == Some(n) && self.c.cfg.exec.is_some() {
            self.run(Instant::now());
        }
        false
    }

    fn items(&self, _: &Shared) -> Vec<Item> {
        let o = &self.out;
        if self.c.cfg.exec.is_some() && o.text.is_empty() {
            return Vec::new();
        }
        let fill = |f: &str| {
            format(f, |k, _| match k {
                "" | "text" => Some(o.text.clone()),
                "alt" => Some(o.alt.clone()),
                "percentage" => o.percentage.map(|p| format!("{p:.0}")),
                _ => None,
            })
        };
        let states: Vec<&str> = o.classes.iter().map(String::as_str).chain(std::iter::once("normal")).collect();
        let fmt = states.iter().find_map(|s| self.c.cfg.formats.get(*s)).map(String::as_str);
        let text = fill(fmt.unwrap_or_else(|| self.c.format("", "{}")));
        if text.is_empty() {
            return Vec::new();
        }
        let tooltip = self.c.tooltip(o.tooltip.clone(), fill);
        vec![self.c.item(&text, &states, tooltip, Actions::default())]
    }
}
