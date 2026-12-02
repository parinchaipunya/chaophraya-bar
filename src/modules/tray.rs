//! `tray`: StatusNotifierItem icons (see crate::tray for the D-Bus side).
//! Left click activates (or opens the menu of menu-only items), right click
//! opens the item's menu, middle click is the secondary action, scrolling is
//! passed to the item.

use std::os::fd::RawFd;

use super::{Action, Actions, Common, Item, Module, Shared};
use crate::markup::escape;
use crate::tray::{Cmd, Event, MenuEntry, Tray, TrayItem};

pub struct TrayModule {
    c: Common,
    tray: Option<Tray>,
    items: Vec<TrayItem>,
    menu: Option<(String, Vec<MenuEntry>)>,
}

impl TrayModule {
    pub fn new(c: Common) -> Self {
        let size = c.cfg.icon_size.unwrap_or(16).max(8) as u32;
        TrayModule { c, tray: Tray::start(size), items: Vec::new(), menu: None }
    }
}

impl Module for TrayModule {
    fn fds(&self) -> Vec<RawFd> {
        self.tray.as_ref().map(|t| vec![t.fd()]).unwrap_or_default()
    }

    fn readable(&mut self, _fd: RawFd) -> bool {
        let Some(t) = &self.tray else { return false };
        let mut changed = false;
        for e in t.drain() {
            match e {
                Event::Item(it) => {
                    match self.items.iter_mut().find(|i| i.id == it.id) {
                        Some(old) if *old == it => continue,
                        Some(old) => *old = it,
                        None => self.items.push(it),
                    }
                    changed = true;
                }
                Event::Remove(id) => {
                    let n = self.items.len();
                    self.items.retain(|i| i.id != id);
                    changed |= self.items.len() != n;
                }
                Event::Menu(id, entries) => self.menu = Some((id, entries)),
            }
        }
        changed
    }

    fn command(&mut self, cmd: &Cmd) {
        if let Some(t) = &self.tray {
            t.send(cmd.clone());
        }
    }

    fn take_menu(&mut self) -> Option<(String, Vec<MenuEntry>)> {
        self.menu.take()
    }

    /// One item per icon; passive items are hidden (like waybar's default).
    fn items(&self, _: &Shared) -> Vec<Item> {
        self.items
            .iter()
            .filter(|i| i.status != "Passive")
            .map(|i| {
                let id = i.id.clone();
                let menu = || Some(Action::Tray(Cmd::OpenMenu(id.clone())));
                let defaults = Actions {
                    left: if i.item_is_menu && i.has_menu { menu() } else { Some(Action::Tray(Cmd::Activate(id.clone()))) },
                    right: if i.has_menu { menu() } else { Some(Action::Tray(Cmd::Secondary(id.clone()))) },
                    middle: Some(Action::Tray(Cmd::Secondary(id.clone()))),
                    up: Some(Action::Tray(Cmd::Scroll(id.clone(), -1))),
                    down: Some(Action::Tray(Cmd::Scroll(id.clone(), 1))),
                };
                let tip = if i.tooltip.is_empty() { &i.title } else { &i.tooltip };
                let tooltip = self.c.tooltip((!tip.is_empty()).then(|| escape(tip)), |_| escape(tip));
                // An item without an icon shows its title.
                let text = if i.icon.is_some() { String::new() } else { escape(&i.title) };
                let mut item = self.c.item(&text, &[i.status.to_lowercase().as_str()], tooltip, Actions::default());
                item.actions = defaults;
                item.icon = i.icon.clone();
                item
            })
            .collect()
    }
}
