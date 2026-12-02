//! Modules fed by chaophraya's state: workspaces, window title, keyboard
//! layout and binding mode. They all read the one subscription in `Shared`.

use super::{Action, Actions, Common, Item, Module, Shared};
use crate::markup::{escape, format};

pub struct Workspaces(Common);
pub struct Title(Common);
pub struct Keyboard(Common);
pub struct Mode(Common);

impl Workspaces {
    pub fn new(c: Common) -> Self {
        Workspaces(c)
    }
}

impl Module for Workspaces {
    /// One item per workspace that is shown or has windows, in order.
    /// State: focused, urgent, visible (shown on another output or in a
    /// combined view) or occupied.
    fn items(&self, shared: &Shared) -> Vec<Item> {
        let Some(cp) = &shared.cp else { return Vec::new() };
        let mut ws = cp.workspaces.clone();
        ws.sort_by_key(|w| w.num);
        ws.iter()
            .map(|w| {
                let state = if w.focused {
                    "focused"
                } else if w.urgent {
                    "urgent"
                } else if w.visible {
                    "visible"
                } else {
                    "occupied"
                };
                let num = w.num.to_string();
                let text = format(self.0.format(state, "{}"), |k, _| match k {
                    "" | "num" | "name" => Some(num.clone()),
                    "windows" => Some(w.windows.to_string()),
                    _ => None,
                });
                let out = w.output.clone().unwrap_or_default();
                let windows = w.windows;
                let tooltip = self.0.tooltip(
                    Some(format!(
                        "{windows} window{}{}",
                        if windows == 1 { "" } else { "s" },
                        if out.is_empty() { String::new() } else { format!(" on {}", escape(&out)) }
                    )),
                    |f| {
                        format(f, |k, _| match k {
                            "num" | "" => Some(num.clone()),
                            "windows" => Some(windows.to_string()),
                            "output" => Some(escape(&out)),
                            _ => None,
                        })
                    },
                );
                let defaults = Actions { left: Some(Action::Ipc(format!("workspace {}", w.num))), ..Default::default() };
                self.0.item(&text, &[state], tooltip, defaults)
            })
            .collect()
    }
}

impl Title {
    pub fn new(c: Common) -> Self {
        Title(c)
    }
}

impl Module for Title {
    /// The focused window's title (state "sticky" for a sticky window);
    /// tooltip: its app_id.
    fn items(&self, shared: &Shared) -> Vec<Item> {
        let Some(cp) = &shared.cp else { return Vec::new() };
        let title = cp.title.clone().unwrap_or_default();
        if title.is_empty() {
            return Vec::new();
        }
        let app = cp.app_id.clone().unwrap_or_default();
        let fill = |f: &str| {
            format(f, |k, _| match k {
                "" | "title" => Some(escape(&title)),
                "app_id" => Some(escape(&app)),
                "layout" => Some(escape(cp.layout.as_deref().unwrap_or(""))),
                _ => None,
            })
        };
        let state = if cp.sticky { "sticky" } else { "normal" };
        let text = fill(self.0.format(state, "{}"));
        let tooltip = self.0.tooltip((!app.is_empty()).then(|| escape(&app)), fill);
        vec![self.0.item(&text, &[state], tooltip, Actions::default())]
    }
}

impl Keyboard {
    pub fn new(c: Common) -> Self {
        Keyboard(c)
    }
}

impl Module for Keyboard {
    /// Active layout code ("US"); a click switches to the next layout.
    fn items(&self, shared: &Shared) -> Vec<Item> {
        let Some(code) = shared.cp.as_ref().and_then(|c| c.keyboard_layout.clone()) else { return Vec::new() };
        let state = code.to_lowercase();
        let fill = |f: &str| format(f, |k, _| matches!(k, "" | "layout").then(|| escape(&code)));
        let text = fill(self.0.format(&state, "{}"));
        let tooltip = self.0.tooltip(None, fill);
        let defaults = Actions { left: Some(Action::Ipc("keyboard layout next".into())), ..Default::default() };
        vec![self.0.item(&text, &[&state], tooltip, defaults)]
    }
}

impl Mode {
    pub fn new(c: Common) -> Self {
        Mode(c)
    }
}

impl Module for Mode {
    /// The binding mode's name; hidden in the default mode. A click returns
    /// to the default mode.
    fn items(&self, shared: &Shared) -> Vec<Item> {
        let Some(mode) = shared.cp.as_ref().map(|c| c.mode.clone()) else { return Vec::new() };
        if mode.is_empty() || mode == "default" {
            return Vec::new();
        }
        let text = format(self.0.format(&mode, "{}"), |k, _| matches!(k, "" | "mode").then(|| escape(&mode)));
        let defaults = Actions { left: Some(Action::Ipc("mode default".into())), ..Default::default() };
        vec![self.0.item(&text, &[&mode], None, defaults)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModuleConfig, Style};
    use crate::ipc::{Snapshot, WorkspaceInfo};

    #[test]
    fn workspace_states() {
        let ws = |num, visible, focused, urgent| WorkspaceInfo { num, visible, focused, urgent, windows: 1, output: None };
        let shared = Shared {
            cp: Some(Snapshot {
                workspaces: vec![ws(3, false, false, true), ws(1, true, true, false), ws(2, false, false, false)],
                ..Default::default()
            }),
            idle_inhibited: false,
        };
        let mut cfg = ModuleConfig::default();
        cfg.colors.insert("focused".into(), crate::config::Color([1, 1, 1, 255]));
        cfg.colors.insert("urgent".into(), crate::config::Color([2, 2, 2, 255]));
        let items = Workspaces::new(Common::new(&cfg, &Style::default())).items(&shared);
        let texts: Vec<_> = items.iter().map(|i| i.spans[0].text.clone()).collect();
        assert_eq!(texts, ["1", "2", "3"]);
        assert_eq!(items[0].color.0[0], 1);
        assert_eq!(items[2].color.0[0], 2);
        assert_eq!(items[1].actions.left, Some(Action::Ipc("workspace 2".into())));
    }
}
