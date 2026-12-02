//! chaophraya's IPC: one `subscribe` connection for the state, and short
//! connections for commands (`workspace 3`, `keyboard layout next`).

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct WorkspaceInfo {
    pub num: u8,
    pub output: Option<String>,
    pub visible: bool,
    pub focused: bool,
    pub windows: usize,
    pub urgent: bool,
}

/// chaophraya's state line (fields this bar uses; others are ignored).
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Snapshot {
    pub focused_output: Option<String>,
    pub workspaces: Vec<WorkspaceInfo>,
    pub title: Option<String>,
    pub app_id: Option<String>,
    pub layout: Option<String>,
    pub sticky: bool,
    pub keyboard_layout: Option<String>,
    pub mode: String,
}

impl Snapshot {
    /// Outputs that show a workspace (the ones that should get bars).
    pub fn active_outputs(&self) -> Vec<String> {
        let mut v: Vec<String> = self.workspaces.iter().filter(|w| w.visible).filter_map(|w| w.output.clone()).collect();
        v.sort();
        v.dedup();
        v
    }
}

/// `$CHAOPHRAYA_SOCK`, else the socket of the current Wayland display.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CHAOPHRAYA_SOCK") {
        return Some(PathBuf::from(p));
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    Some(PathBuf::from(runtime).join(format!("chaophraya.{display}.sock")))
}

/// Run one command; returns chaophraya's reply ("ok" or "error: ...").
pub fn send(command: &str) -> Result<String, String> {
    let path = socket_path().ok_or("no chaophraya socket")?;
    let mut s = UnixStream::connect(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok();
    writeln!(s, "{command}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line.trim().to_owned())
}

/// The state subscription. Reconnects every few seconds while chaophraya
/// isn't reachable (not started yet, restarted, or not running at all).
pub struct Subscription {
    stream: Option<UnixStream>,
    buf: Vec<u8>,
    retry_at: Option<Instant>,
    /// Whether a connection ever succeeded (bars wait for the first state).
    pub ever_connected: bool,
}

impl Subscription {
    pub fn new() -> Subscription {
        let mut s = Subscription { stream: None, buf: Vec::new(), retry_at: None, ever_connected: false };
        s.connect();
        s
    }

    fn connect(&mut self) {
        self.retry_at = None;
        let Some(path) = socket_path() else { return };
        match UnixStream::connect(&path) {
            Ok(mut s) => {
                if writeln!(s, "subscribe").is_ok() && s.set_nonblocking(true).is_ok() {
                    self.stream = Some(s);
                    self.buf.clear();
                    self.ever_connected = true;
                    return;
                }
            }
            Err(_) => {}
        }
        self.retry_at = Some(Instant::now() + Duration::from_secs(2));
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.stream.as_ref().map(|s| s.as_raw_fd())
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Retry the connection if it's time.
    pub fn tick(&mut self, now: Instant) {
        if self.stream.is_none() && self.retry_at.is_some_and(|t| t <= now) {
            self.connect();
        }
    }

    /// Read what arrived; returns the newest complete state, if any. On a
    /// lost connection, returns `Err(())` (the caller drops the old state).
    pub fn read(&mut self) -> Result<Option<Snapshot>, ()> {
        let Some(s) = self.stream.as_mut() else { return Ok(None) };
        let mut chunk = [0u8; 16384];
        loop {
            match s.read(&mut chunk) {
                Ok(0) => {
                    self.stream = None;
                    self.retry_at = Some(Instant::now() + Duration::from_secs(1));
                    return Err(());
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.stream = None;
                    self.retry_at = Some(Instant::now() + Duration::from_secs(1));
                    return Err(());
                }
            }
        }
        let mut latest = None;
        while let Some(nl) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            if let Ok(snap) = serde_json::from_slice::<Snapshot>(&line) {
                latest = Some(snap);
            }
        }
        Ok(latest)
    }
}
