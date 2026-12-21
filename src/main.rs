//! chaophraya-bar: status bars for the chaophraya window manager, drawn
//! with wlr-layer-shell surfaces and software rendering (no toolkit).

mod bar;
mod config;
mod icons;
mod ipc;
mod markup;
mod menu;
mod modules;
mod render;
mod tray;

use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::{Child, ExitCode};
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{self, XdgPositioner},
    xdg_surface::{self, XdgSurface},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use crate::bar::Hit;
use crate::config::{Config, Position};
use crate::modules::{Action, Item, Module, Shared};
use crate::render::{Canvas, Painter};

const USAGE: &str = "\
usage:
  chaophraya-bar [-c CONFIG]     run the bars (default config: ~/.config/chaophraya-bar/config.toml)
  chaophraya-bar check-config [-c CONFIG]   parse the config and report errors
  chaophraya-bar notifications [--keep-days N]   print the notification history in full
  chaophraya-bar log-notification --session DUNST_PID [--keep-days N]
                                 log the notification in DUNST_* (from a dunst script)

signals: SIGUSR1 hides/shows the bars, SIGUSR2 reloads the config,
         SIGRTMIN+N re-runs custom modules with `signal = N`.
";

struct Output {
    global: u32,
    proxy: wl_output::WlOutput,
    name: Option<String>,
    scale: i32,
}

struct BarSurface {
    /// Index into config.bars.
    bar: usize,
    /// Global name of its output.
    output: u32,
    surface: wl_surface::WlSurface,
    layer: ZwlrLayerSurfaceV1,
    size: (i32, i32),
    configured: bool,
    scale: i32,
    hits: Vec<Hit>,
}

struct Seat {
    proxy: wl_seat::WlSeat,
    pointer: Option<wl_pointer::WlPointer>,
    shape: Option<WpCursorShapeDeviceV1>,
}

/// A tooltip popup.
struct Tip {
    surface: wl_surface::WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    /// Bar surface and item it belongs to.
    owner: ObjectId,
    hit: Hit,
    markup: String,
    size: (i32, i32),
    scale: i32,
}

/// One level of an open tray menu (a popup surface).
struct MenuLevel {
    level: menu::Level,
    surface: wl_surface::WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    scale: i32,
    /// Row whose submenu is open (the next level).
    child_row: Option<usize>,
}

struct OpenMenu {
    /// Bar surface the menu belongs to.
    owner: ObjectId,
    /// Module that owns the tray item, and the item's id.
    module: usize,
    item: String,
    levels: Vec<MenuLevel>,
    /// The pointer left the row of an open submenu on this level: switch
    /// submenus at this time, unless it reaches the submenu first (moving
    /// diagonally to the submenu crosses other rows).
    pending: Option<(usize, Instant)>,
}

struct App {
    qh: QueueHandle<App>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    wm_base: Option<XdgWmBase>,
    idle_mgr: Option<ZwpIdleInhibitManagerV1>,
    cursor_mgr: Option<WpCursorShapeManagerV1>,
    outputs: Vec<Output>,
    seats: Vec<Seat>,
    bars: Vec<BarSurface>,
    tip: Option<Tip>,
    /// Bar surface under the pointer and the position on it.
    pointer: Option<(ObjectId, f64, f64)>,
    /// Item under the pointer and since when.
    hover: Option<(ObjectId, Hit, Instant)>,
    scroll: f64,

    config: Config,
    config_path: Option<PathBuf>,
    painter: Painter,
    modules: Vec<(String, Box<dyn Module>)>,
    shared: Shared,
    sub: ipc::Subscription,
    inhibitor: Option<(ZwpIdleInhibitorV1, ObjectId)>,
    hidden: bool,
    /// A tray menu requested by a click: (bar surface, item, module, item id).
    menu_req: Option<(ObjectId, Hit, usize, String)>,
    menu: Option<OpenMenu>,
    /// The last closed menu: (module, item id, when). A click on its icon
    /// right after the compositor dismissed it closes rather than reopens.
    menu_closed: Option<(usize, String, Instant)>,
    /// Menu surface under the pointer and the position on it.
    menu_pointer: Option<(ObjectId, f64, f64)>,
    /// Serial of the last button press (menus grab the pointer with it).
    last_serial: u32,
    dirty: bool,
    outputs_dirty: bool,
    children: Vec<Child>,
}

impl App {
    fn new(qh: QueueHandle<App>, config: Config, config_path: Option<PathBuf>) -> App {
        let painter = Painter::new(&config.style.font, config.style.font_weight, &config.style.mono_font);
        let modules = modules::build(&config);
        App {
            qh,
            compositor: None,
            shm: None,
            layer_shell: None,
            wm_base: None,
            idle_mgr: None,
            cursor_mgr: None,
            outputs: Vec::new(),
            seats: Vec::new(),
            bars: Vec::new(),
            tip: None,
            pointer: None,
            hover: None,
            scroll: 0.0,
            config,
            config_path,
            painter,
            modules,
            shared: Shared::default(),
            sub: ipc::Subscription::new(),
            inhibitor: None,
            hidden: false,
            menu_req: None,
            menu: None,
            menu_closed: None,
            menu_pointer: None,
            last_serial: 0,
            dirty: true,
            outputs_dirty: true,
            children: Vec::new(),
        }
    }

    fn module_index(&self, name: &str) -> Option<usize> {
        self.modules.iter().position(|(n, _)| n == name)
    }

    /// Outputs that should get bars: those showing a chaophraya workspace
    /// (parked and mirrored outputs show none), or every output when
    /// chaophraya isn't there.
    fn active_outputs(&self) -> Option<Vec<String>> {
        match &self.shared.cp {
            Some(cp) => Some(cp.active_outputs()),
            // Connected (or was) but no state yet: keep what is there.
            None if self.sub.ever_connected => None,
            None => Some(self.outputs.iter().filter_map(|o| o.name.clone()).collect()),
        }
    }

    /// Create and destroy bar surfaces to match outputs and config.
    fn sync_bars(&mut self) {
        self.outputs_dirty = false;
        let Some(active) = self.active_outputs() else { return };
        let (Some(compositor), Some(layer_shell)) = (self.compositor.clone(), self.layer_shell.clone()) else { return };
        let mut want: Vec<(usize, u32)> = Vec::new();
        if !self.hidden {
            for (bi, b) in self.config.bars.iter().enumerate() {
                for o in &self.outputs {
                    let Some(name) = &o.name else { continue };
                    let ok = if b.outputs.is_empty() { active.contains(name) } else { b.outputs.contains(name) };
                    if ok {
                        want.push((bi, o.global));
                    }
                }
            }
        }
        // Remove bars that are no longer wanted.
        let mut i = 0;
        while i < self.bars.len() {
            if want.contains(&(self.bars[i].bar, self.bars[i].output)) {
                i += 1;
                continue;
            }
            let b = self.bars.remove(i);
            self.drop_surface_refs(&b.surface.id());
            b.layer.destroy();
            b.surface.destroy();
        }
        for (bi, og) in want {
            if self.bars.iter().any(|b| b.bar == bi && b.output == og) {
                continue;
            }
            let Some(o) = self.outputs.iter().find(|o| o.global == og) else { continue };
            let cfg = &self.config.bars[bi];
            let surface = compositor.create_surface(&self.qh, ());
            let layer =
                layer_shell.get_layer_surface(&surface, Some(&o.proxy), Layer::Top, "chaophraya-bar".into(), &self.qh, ());
            let edge = if cfg.position == Position::Top { Anchor::Top } else { Anchor::Bottom };
            layer.set_anchor(edge | Anchor::Left | Anchor::Right);
            layer.set_size(0, cfg.height as u32);
            if cfg.exclusive {
                layer.set_exclusive_zone(cfg.height);
            }
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            surface.commit();
            self.bars.push(BarSurface {
                bar: bi,
                output: og,
                surface,
                layer,
                size: (0, cfg.height),
                configured: false,
                scale: o.scale,
                hits: Vec::new(),
            });
        }
        // The idle inhibitor lives on a bar surface; keep it on one.
        if self.shared.idle_inhibited && self.inhibitor.is_none() {
            self.set_inhibitor(true);
        }
    }

    /// A bar surface is going away: drop what points at it.
    fn drop_surface_refs(&mut self, id: &ObjectId) {
        if self.inhibitor.as_ref().is_some_and(|(_, s)| s == id) {
            if let Some((i, _)) = self.inhibitor.take() {
                i.destroy();
            }
        }
        if self.tip.as_ref().is_some_and(|t| &t.owner == id) {
            self.hide_tip();
        }
        if self.menu.as_ref().is_some_and(|m| &m.owner == id) {
            self.close_menu();
        }
        if self.pointer.as_ref().is_some_and(|(s, _, _)| s == id) {
            self.pointer = None;
            self.hover = None;
        }
    }

    fn set_inhibitor(&mut self, on: bool) {
        if let Some((i, _)) = self.inhibitor.take() {
            i.destroy();
        }
        if on {
            if let (Some(mgr), Some(b)) = (&self.idle_mgr, self.bars.first()) {
                let i = mgr.create_inhibitor(&b.surface, &self.qh, ());
                self.inhibitor = Some((i, b.surface.id()));
                b.surface.commit();
            }
        }
    }

    fn all_items(&self) -> Vec<Vec<Item>> {
        self.modules.iter().map(|(_, m)| m.items(&self.shared)).collect()
    }

    /// Repaint every configured bar.
    fn draw_all(&mut self) {
        self.dirty = false;
        let items = self.all_items();
        for bi in 0..self.bars.len() {
            if !self.bars[bi].configured || self.bars[bi].size.0 <= 0 {
                continue;
            }
            let cfg = self.config.bars[self.bars[bi].bar].clone();
            let mk = |names: &Vec<String>| -> Vec<bar::Placed> {
                names
                    .iter()
                    .filter_map(|n| {
                        let mi = self.module_index(n)?;
                        let mc = self.config.modules.get(n);
                        Some(bar::Placed {
                            module: mi,
                            margin: mc.and_then(|m| m.margin).unwrap_or(self.config.style.margin),
                            spacing: mc.and_then(|m| m.spacing).unwrap_or(0),
                            items: &items[mi],
                        })
                    })
                    .collect()
            };
            let sections = [mk(&cfg.left), mk(&cfg.center), mk(&cfg.right)];
            let (w, h) = self.bars[bi].size;
            let scale = self.bars[bi].scale;
            let (canvas, hits) = bar::paint(&mut self.painter, &cfg, &self.config.style, sections, w, h, scale);
            if std::env::var_os("CHAOPHRAYA_BAR_DEBUG").is_some() {
                let list: Vec<String> =
                    hits.iter().map(|h| format!("{}[{}]@{}-{}", self.modules[h.module].0, h.item, h.x0, h.x1)).collect();
                let out = self.outputs.iter().find(|o| o.global == self.bars[bi].output).and_then(|o| o.name.clone());
                eprintln!("chaophraya-bar: bar '{}' on {} {w}x{h}: {}", cfg.name, out.unwrap_or_default(), list.join(" "));
            }
            self.bars[bi].hits = hits;
            let b = &self.bars[bi];
            if let Some(buf) = self.upload(&canvas) {
                b.surface.set_buffer_scale(scale);
                b.surface.attach(Some(&buf), 0, 0);
                b.surface.damage_buffer(0, 0, canvas.w as i32, canvas.h as i32);
                b.surface.commit();
            }
        }
        // Keep a shown tooltip in step with its item.
        if let Some(t) = &self.tip {
            let now = items.get(t.hit.module).and_then(|v| v.get(t.hit.item)).and_then(|i| i.tooltip.clone());
            if now.as_deref() != Some(t.markup.as_str()) {
                let (owner, hit) = (t.owner.clone(), t.hit);
                self.hide_tip();
                if now.is_some() {
                    self.show_tip(&owner, hit);
                }
            }
        }
    }

    fn upload(&self, canvas: &Canvas) -> Option<wl_buffer::WlBuffer> {
        let shm = self.shm.as_ref()?;
        let bytes = canvas.to_bytes();
        let fd = unsafe { libc::memfd_create(c"chaophraya-bar".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        std::io::Write::write_all(&mut file, &bytes).ok()?;
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, &self.qh, ());
        let (w, h) = (canvas.w as i32, canvas.h as i32);
        let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        Some(buf)
    }

    /// Run an item's action; `origin` is the bar surface and item it came from.
    fn run(&mut self, action: &Action, origin: Option<(ObjectId, Hit)>) {
        match action {
            Action::Tray(cmd) => {
                let Some((sid, hit)) = origin else { return };
                // A left click may open a menu too (items without Activate).
                if let tray::Cmd::OpenMenu(id) | tray::Cmd::Activate(id) = cmd {
                    // Clicking the icon of the open menu closes it. The
                    // compositor may already have dismissed the menu for this
                    // very click (it was outside the popup): then too.
                    let open_here = self.menu.as_ref().is_some_and(|m| m.module == hit.module && &m.item == id);
                    let just_closed = self.menu_closed.as_ref().is_some_and(|(mi, item, t)| {
                        *mi == hit.module && item == id && t.elapsed() < Duration::from_millis(300)
                    });
                    self.close_menu();
                    if open_here || just_closed {
                        self.menu_closed = None;
                        self.menu_req = None;
                        return;
                    }
                    self.menu_req = Some((sid, hit, hit.module, id.clone()));
                }
                if let Some((_, m)) = self.modules.get_mut(hit.module) {
                    m.command(cmd);
                }
            }
            Action::Shell(cmd) => match modules::shell(cmd).spawn() {
                Ok(c) => self.children.push(c),
                Err(e) => eprintln!("chaophraya-bar: {cmd}: {e}"),
            },
            Action::Ipc(cmd) => {
                if let Err(e) = ipc::send(cmd) {
                    eprintln!("chaophraya-bar: {cmd}: {e}");
                }
            }
            Action::ToggleIdle => {
                self.shared.idle_inhibited = !self.shared.idle_inhibited;
                let on = self.shared.idle_inhibited;
                self.set_inhibitor(on);
                self.dirty = true;
            }
        }
    }

    fn item_at(&self, surface: &ObjectId, x: f64) -> Option<(Hit, Item)> {
        let b = self.bars.iter().find(|b| &b.surface.id() == surface)?;
        let hit = bar::hit_at(&b.hits, x)?;
        let item = self.modules.get(hit.module)?.1.items(&self.shared).into_iter().nth(hit.item)?;
        Some((hit, item))
    }

    fn update_hover(&mut self) {
        let Some((sid, x, _)) = self.pointer.clone() else {
            self.hover = None;
            self.hide_tip();
            return;
        };
        let hit = self.bars.iter().find(|b| b.surface.id() == sid).and_then(|b| bar::hit_at(&b.hits, x));
        let same = matches!((&self.hover, hit), (Some((s, h, _)), Some(n)) if *s == sid && *h == n);
        if !same {
            self.hide_tip();
            self.hover = hit.map(|h| (sid, h, Instant::now()));
        }
    }

    fn tip_deadline(&self) -> Option<Instant> {
        if self.tip.is_some() {
            return None;
        }
        self.hover.as_ref().map(|(_, _, since)| *since + Duration::from_millis(self.config.style.tooltip_delay))
    }

    fn show_tip(&mut self, owner: &ObjectId, hit: Hit) {
        let (Some(wm_base), Some(compositor)) = (self.wm_base.clone(), self.compositor.clone()) else { return };
        let Some(b) = self.bars.iter().find(|b| &b.surface.id() == owner) else { return };
        let Some(item) = self.modules.get(hit.module).and_then(|m| m.1.items(&self.shared).into_iter().nth(hit.item)) else {
            return;
        };
        let Some(markup) = item.tooltip.filter(|t| !t.trim().is_empty()) else { return };
        let s = b.scale.max(1);
        let st = &self.config.style;
        let t = self.painter.layout(&markup::parse(&markup), s as f32, st.tooltip_foreground);
        let (pad_x, pad_y) = (8, 5);
        let w = (t.w + s - 1) / s + 2 * pad_x;
        let h = (t.h + s - 1) / s + 2 * pad_y;
        let top = self.config.bars[b.bar].position == Position::Top;
        let pos = wm_base.create_positioner(&self.qh, ());
        pos.set_size(w, h);
        pos.set_anchor_rect(hit.x0, 0, (hit.x1 - hit.x0).max(1), b.size.1);
        if top {
            pos.set_anchor(xdg_positioner::Anchor::Bottom);
            pos.set_gravity(xdg_positioner::Gravity::Bottom);
            pos.set_offset(0, 4);
        } else {
            pos.set_anchor(xdg_positioner::Anchor::Top);
            pos.set_gravity(xdg_positioner::Gravity::Top);
            pos.set_offset(0, -4);
        }
        pos.set_constraint_adjustment(
            xdg_positioner::ConstraintAdjustment::SlideX
                | xdg_positioner::ConstraintAdjustment::SlideY
                | xdg_positioner::ConstraintAdjustment::FlipY,
        );
        let surface = compositor.create_surface(&self.qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &self.qh, ());
        let popup = xdg.get_popup(None, &pos, &self.qh, ());
        b.layer.get_popup(&popup);
        pos.destroy();
        surface.commit();
        self.tip = Some(Tip { surface, xdg, popup, owner: owner.clone(), hit, markup, size: (w, h), scale: s });
    }

    fn draw_tip(&mut self) {
        let Some(tip) = &self.tip else { return };
        let st = self.config.style.clone();
        let s = tip.scale;
        let (w, h) = tip.size;
        let mut c = Canvas::new((w * s) as usize, (h * s) as usize, config::Color([0, 0, 0, 0]));
        c.fill_rounded(0, 0, w * s, h * s, 6 * s, st.tooltip_border);
        c.fill_rounded(s, s, (w - 2) * s, (h - 2) * s, 5 * s, st.tooltip_background);
        let t = self.painter.layout(&markup::parse(&tip.markup), s as f32, st.tooltip_foreground);
        self.painter.draw(&mut c, &t, 8 * s, 5 * s, (0, 0, w * s, h * s));
        if let Some(buf) = self.upload(&c) {
            let tip = self.tip.as_ref().unwrap();
            tip.surface.set_buffer_scale(s);
            tip.surface.attach(Some(&buf), 0, 0);
            tip.surface.damage_buffer(0, 0, c.w as i32, c.h as i32);
            tip.surface.commit();
        }
    }

    fn hide_tip(&mut self) {
        if let Some(t) = self.tip.take() {
            t.popup.destroy();
            t.xdg.destroy();
            t.surface.destroy();
        }
    }

    /// A menu arrived: open it if it is the one the last click asked for.
    fn check_menus(&mut self) {
        let Some((sid, hit, mi, id)) = self.menu_req.clone() else { return };
        let Some((mid, entries)) = self.modules.get_mut(mi).and_then(|m| m.1.take_menu()) else { return };
        self.menu_req = None;
        if mid != id {
            return;
        }
        self.hide_tip();
        self.close_menu();
        self.menu = Some(OpenMenu { owner: sid.clone(), module: mi, item: id, levels: Vec::new(), pending: None });
        self.open_level(entries, Some((sid, hit)), None);
    }

    /// Open a menu level: the root under a bar item (`root`), or a submenu
    /// next to row y0..y1 of level `parent`.
    fn open_level(&mut self, entries: Vec<tray::MenuEntry>, root: Option<(ObjectId, Hit)>, parent: Option<(usize, i32, i32)>) {
        let (Some(wm_base), Some(compositor)) = (self.wm_base.clone(), self.compositor.clone()) else { return };
        if self.menu.is_none() {
            return;
        }
        let level = menu::Level::new(&mut self.painter, entries, self.config.style.tooltip_foreground);
        let (w, h) = level.size;
        let pos = wm_base.create_positioner(&self.qh, ());
        pos.set_size(w, h);
        let surface = compositor.create_surface(&self.qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &self.qh, ());
        let (popup, scale) = if let Some((li, y0, y1)) = parent {
            let pl = &self.menu.as_ref().unwrap().levels[li];
            pos.set_anchor_rect(0, y0, pl.level.size.0, (y1 - y0).max(1));
            pos.set_anchor(xdg_positioner::Anchor::TopRight);
            pos.set_gravity(xdg_positioner::Gravity::BottomRight);
            pos.set_offset(-2, -4);
            pos.set_constraint_adjustment(
                xdg_positioner::ConstraintAdjustment::FlipX | xdg_positioner::ConstraintAdjustment::SlideY,
            );
            (xdg.get_popup(Some(&pl.xdg), &pos, &self.qh, ()), pl.scale)
        } else {
            let Some((sid, hit)) = root else { return };
            let Some(b) = self.bars.iter().find(|b| b.surface.id() == sid) else { return };
            pos.set_anchor_rect(hit.x0, 0, (hit.x1 - hit.x0).max(1), b.size.1);
            if self.config.bars[b.bar].position == Position::Top {
                pos.set_anchor(xdg_positioner::Anchor::BottomLeft);
                pos.set_gravity(xdg_positioner::Gravity::BottomRight);
            } else {
                pos.set_anchor(xdg_positioner::Anchor::TopLeft);
                pos.set_gravity(xdg_positioner::Gravity::TopRight);
            }
            pos.set_constraint_adjustment(
                xdg_positioner::ConstraintAdjustment::SlideX
                    | xdg_positioner::ConstraintAdjustment::SlideY
                    | xdg_positioner::ConstraintAdjustment::FlipY,
            );
            let popup = xdg.get_popup(None, &pos, &self.qh, ());
            b.layer.get_popup(&popup);
            (popup, b.scale)
        };
        pos.destroy();
        // Grab the pointer: a click elsewhere closes the menu (popup_done).
        if let Some(seat) = self.seats.first() {
            popup.grab(&seat.proxy, self.last_serial);
        }
        surface.commit();
        if std::env::var_os("CHAOPHRAYA_BAR_DEBUG").is_some() {
            for r in &level.rows {
                let e = &level.entries[r.entry];
                eprintln!("chaophraya-bar: menu row {}-{} id={} enabled={} {:?}", r.y0, r.y1, e.id, e.enabled, e.label);
            }
        }
        let m = self.menu.as_mut().unwrap();
        if let Some((li, _, _)) = parent {
            m.levels[li].child_row = m.levels[li].level.hover;
        }
        m.levels.push(MenuLevel { level, surface, xdg, popup, scale, child_row: None });
    }

    fn close_levels_after(&mut self, li: usize) {
        if let Some(m) = self.menu.as_mut() {
            if let Some(l) = m.levels.get_mut(li) {
                l.child_row = None;
            }
            while m.levels.len() > li + 1 {
                let l = m.levels.pop().unwrap();
                l.popup.destroy();
                l.xdg.destroy();
                l.surface.destroy();
            }
        }
    }

    fn close_menu(&mut self) {
        if let Some(mut m) = self.menu.take() {
            self.menu_closed = Some((m.module, m.item.clone(), Instant::now()));
            while let Some(l) = m.levels.pop() {
                l.popup.destroy();
                l.xdg.destroy();
                l.surface.destroy();
            }
        }
        self.menu_pointer = None;
    }

    fn menu_level_of(&self, surface: &ObjectId) -> Option<usize> {
        self.menu.as_ref()?.levels.iter().position(|l| &l.surface.id() == surface)
    }

    fn draw_menu_level(&mut self, li: usize) {
        let Some(m) = self.menu.as_ref() else { return };
        let Some(l) = m.levels.get(li) else { return };
        let canvas = l.level.paint(&mut self.painter, &self.config.style, l.scale);
        if let Some(buf) = self.upload(&canvas) {
            let l = &self.menu.as_ref().unwrap().levels[li];
            l.surface.set_buffer_scale(l.scale);
            l.surface.attach(Some(&buf), 0, 0);
            l.surface.damage_buffer(0, 0, canvas.w as i32, canvas.h as i32);
            l.surface.commit();
        }
    }

    /// The pointer moved on a menu: highlight the row, open its submenu.
    fn menu_motion(&mut self) {
        let Some((sid, _, y)) = self.menu_pointer.clone() else { return };
        let Some(li) = self.menu_level_of(&sid) else { return };
        let m = self.menu.as_mut().unwrap();
        // On its way into a submenu: the parent shows the submenu's row again.
        if li > 0 && m.pending.is_some_and(|(pl, _)| pl == li - 1) {
            m.pending = None;
            let p = &mut m.levels[li - 1];
            if p.level.hover != p.child_row {
                p.level.hover = p.child_row;
                self.draw_menu_level(li - 1);
            }
        }
        let m = self.menu.as_mut().unwrap();
        let row = m.levels[li].level.row_at(y);
        let child_open = m.levels.len() > li + 1;
        if child_open {
            // Switch submenus only once the pointer rests on another row:
            // every movement restarts the wait.
            if row.is_some() && row == m.levels[li].child_row {
                m.pending = None;
            } else {
                m.pending = Some((li, Instant::now() + Duration::from_millis(250)));
            }
            if row != m.levels[li].level.hover {
                m.levels[li].level.hover = row;
                self.draw_menu_level(li);
            }
            return;
        }
        if row == m.levels[li].level.hover {
            return;
        }
        m.levels[li].level.hover = row;
        self.draw_menu_level(li);
        self.open_submenu_of(li);
    }

    /// The pointer left a menu level: an open submenu stays (the pointer is
    /// on its way there), with its row highlighted again.
    fn menu_left(&mut self, surface: &ObjectId) {
        let Some(li) = self.menu_level_of(surface) else { return };
        let m = self.menu.as_mut().unwrap();
        if m.pending.is_some_and(|(pl, _)| pl == li) {
            m.pending = None;
        }
        let want = if m.levels.len() > li + 1 { m.levels[li].child_row } else { None };
        let l = &mut m.levels[li];
        if l.level.hover != want {
            l.level.hover = want;
            self.draw_menu_level(li);
        }
    }

    /// The delayed submenu switch is due.
    fn menu_tick(&mut self, now: Instant) {
        let Some(m) = self.menu.as_mut() else { return };
        let Some((li, t)) = m.pending else { return };
        if t <= now {
            m.pending = None;
            self.open_submenu_of(li);
        }
    }

    fn menu_deadline(&self) -> Option<Instant> {
        self.menu.as_ref()?.pending.map(|(_, t)| t)
    }

    /// Close the submenus of level `li` and open the hovered row's, if any.
    fn open_submenu_of(&mut self, li: usize) {
        self.close_levels_after(li);
        let Some(m) = self.menu.as_ref() else { return };
        let row = m.levels[li].level.hover;
        if let Some(r) = row {
            let l = &self.menu.as_ref().unwrap().levels[li].level;
            let (y0, y1) = (l.rows[r].y0, l.rows[r].y1);
            let children = l.entries[l.rows[r].entry].children.clone();
            if !children.is_empty() {
                self.open_level(children, None, Some((li, y0, y1)));
            }
        }
    }

    /// A click on a menu: run the entry (submenus open on hover).
    fn menu_press(&mut self) {
        let Some((sid, _, y)) = self.menu_pointer.clone() else { return };
        let Some(li) = self.menu_level_of(&sid) else { return };
        let m = self.menu.as_ref().unwrap();
        let l = &m.levels[li].level;
        let Some(r) = l.row_at(y) else { return };
        let e = &l.entries[l.rows[r].entry];
        if !e.children.is_empty() {
            return;
        }
        let (mi, cmd) = (m.module, tray::Cmd::MenuClick(m.item.clone(), e.id));
        self.close_menu();
        if let Some((_, module)) = self.modules.get_mut(mi) {
            module.command(&cmd);
        }
    }

    fn reload(&mut self) {
        match Config::load(self.config_path.as_ref()) {
            Ok(c) => {
                self.hide_tip();
                self.close_menu();
                self.menu_req = None;
                for b in self.bars.drain(..) {
                    b.layer.destroy();
                    b.surface.destroy();
                }
                self.inhibitor = None;
                self.pointer = None;
                self.hover = None;
                self.painter = Painter::new(&c.style.font, c.style.font_weight, &c.style.mono_font);
                self.modules = modules::build(&c);
                self.config = c;
                self.outputs_dirty = true;
                self.dirty = true;
            }
            Err(e) => {
                eprintln!("chaophraya-bar: {e}");
                let _ = modules::shell(&format!(
                    "notify-send -u critical chaophraya-bar {}",
                    shell_quote(&format!("Config not reloaded: {e}"))
                ))
                .spawn()
                .map(|c| self.children.push(c));
            }
        }
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ---- Wayland events -------------------------------------------------------

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(app: &mut Self, reg: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        match e {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_compositor" => app.compositor = Some(reg.bind(name, version.min(4), qh, ())),
                "wl_shm" => app.shm = Some(reg.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => app.layer_shell = Some(reg.bind(name, version.min(4), qh, ())),
                "xdg_wm_base" => app.wm_base = Some(reg.bind(name, version.min(2), qh, ())),
                "zwp_idle_inhibit_manager_v1" => app.idle_mgr = Some(reg.bind(name, 1, qh, ())),
                "wp_cursor_shape_manager_v1" => app.cursor_mgr = Some(reg.bind(name, 1, qh, ())),
                "wl_output" => {
                    let proxy = reg.bind(name, version.min(4), qh, name);
                    app.outputs.push(Output { global: name, proxy, name: None, scale: 1 });
                }
                "wl_seat" => {
                    let proxy = reg.bind(name, version.min(5), qh, ());
                    app.seats.push(Seat { proxy, pointer: None, shape: None });
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = app.outputs.iter().position(|o| o.global == name) {
                    let o = app.outputs.remove(i);
                    let gone: Vec<ObjectId> = app.bars.iter().filter(|b| b.output == name).map(|b| b.surface.id()).collect();
                    for id in gone {
                        app.drop_surface_refs(&id);
                    }
                    app.bars.retain(|b| {
                        let keep = b.output != name;
                        if !keep {
                            b.layer.destroy();
                            b.surface.destroy();
                        }
                        keep
                    });
                    if o.proxy.version() >= 3 {
                        o.proxy.release();
                    }
                    app.outputs_dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for App {
    fn event(app: &mut Self, _: &wl_output::WlOutput, e: wl_output::Event, global: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let Some(o) = app.outputs.iter_mut().find(|o| o.global == *global) else { return };
        match e {
            wl_output::Event::Name { name } => {
                o.name = Some(name);
                app.outputs_dirty = true;
            }
            wl_output::Event::Scale { factor } => {
                o.scale = factor.max(1);
                for b in app.bars.iter_mut().filter(|b| b.output == *global) {
                    b.scale = factor.max(1);
                }
                app.dirty = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(app: &mut Self, seat: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = e {
            let Some(s) = app.seats.iter_mut().find(|s| &s.proxy == seat) else { return };
            if caps.contains(wl_seat::Capability::Pointer) && s.pointer.is_none() {
                let p = seat.get_pointer(qh, ());
                s.shape = app.cursor_mgr.as_ref().map(|m| m.get_pointer(&p, qh, ()));
                s.pointer = Some(p);
            }
        }
    }
}

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(app: &mut Self, ptr: &wl_pointer::WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                if let Some(shape) = app.seats.iter().find(|s| s.pointer.as_ref() == Some(ptr)).and_then(|s| s.shape.as_ref()) {
                    shape.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                if app.menu_level_of(&surface.id()).is_some() {
                    app.menu_pointer = Some((surface.id(), surface_x, surface_y));
                    app.menu_motion();
                } else if app.bars.iter().any(|b| b.surface == surface) {
                    app.pointer = Some((surface.id(), surface_x, surface_y));
                    app.update_hover();
                }
            }
            wl_pointer::Event::Leave { surface, .. } => {
                if app.menu_pointer.as_ref().is_some_and(|(s, _, _)| *s == surface.id()) {
                    app.menu_pointer = None;
                    app.menu_left(&surface.id());
                } else {
                    app.pointer = None;
                    app.update_hover();
                }
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                if let Some(p) = app.menu_pointer.as_mut() {
                    p.1 = surface_x;
                    p.2 = surface_y;
                    app.menu_motion();
                } else if let Some(p) = app.pointer.as_mut() {
                    p.1 = surface_x;
                    p.2 = surface_y;
                    app.update_hover();
                }
            }
            wl_pointer::Event::Button { button, serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } => {
                app.last_serial = serial;
                if app.menu_pointer.is_some() {
                    app.menu_press();
                    return;
                }
                let Some((sid, x, _)) = app.pointer.clone() else { return };
                app.hide_tip();
                app.hover = None;
                if let Some((hit, item)) = app.item_at(&sid, x) {
                    let a = match button {
                        BTN_LEFT => item.actions.left,
                        BTN_RIGHT => item.actions.right,
                        BTN_MIDDLE => item.actions.middle,
                        _ => None,
                    };
                    if let Some(a) = a {
                        app.run(&a, Some((sid.clone(), hit)));
                    }
                }
            }
            wl_pointer::Event::Axis { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value, .. } => {
                let Some((sid, x, _)) = app.pointer.clone() else { return };
                app.scroll += value;
                // One wheel notch is 10-15; touchpads send smaller steps.
                while app.scroll.abs() >= 10.0 {
                    let up = app.scroll < 0.0;
                    app.scroll -= if up { -10.0 } else { 10.0 };
                    if let Some((hit, item)) = app.item_at(&sid, x) {
                        if let Some(a) = if up { item.actions.up } else { item.actions.down } {
                            app.run(&a, Some((sid.clone(), hit)));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(app: &mut Self, layer: &ZwlrLayerSurfaceV1, e: zwlr_layer_surface_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                if let Some(b) = app.bars.iter_mut().find(|b| &b.layer == layer) {
                    b.size = (width as i32, if height > 0 { height as i32 } else { b.size.1 });
                    b.configured = true;
                    app.dirty = true;
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(i) = app.bars.iter().position(|b| &b.layer == layer) {
                    let b = app.bars.remove(i);
                    app.drop_surface_refs(&b.surface.id());
                    b.layer.destroy();
                    b.surface.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for App {
    fn event(_: &mut Self, base: &XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for App {
    fn event(app: &mut Self, xdg: &XdgSurface, e: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = e {
            xdg.ack_configure(serial);
            if app.tip.as_ref().is_some_and(|t| &t.xdg == xdg) {
                app.draw_tip();
            } else if let Some(li) = app.menu.as_ref().and_then(|m| m.levels.iter().position(|l| &l.xdg == xdg)) {
                app.draw_menu_level(li);
            }
        }
    }
}

impl Dispatch<XdgPopup, ()> for App {
    fn event(app: &mut Self, popup: &XdgPopup, e: xdg_popup::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_popup::Event::Configure { x, y, width, height } = e {
            if std::env::var_os("CHAOPHRAYA_BAR_DEBUG").is_some() {
                eprintln!("chaophraya-bar: popup at {x},{y} {width}x{height} (relative to its parent)");
            }
        }
        if let xdg_popup::Event::PopupDone = e {
            if app.tip.as_ref().is_some_and(|t| &t.popup == popup) {
                app.hide_tip();
            } else if app.menu.as_ref().is_some_and(|m| m.levels.iter().any(|l| &l.popup == popup)) {
                app.close_menu();
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(_: &mut Self, buf: &wl_buffer::WlBuffer, e: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = e {
            buf.destroy();
        }
    }
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_callback::WlCallback);
delegate_noop!(App: ignore ZwlrLayerShellV1);
delegate_noop!(App: ignore XdgPositioner);
delegate_noop!(App: ignore ZwpIdleInhibitManagerV1);
delegate_noop!(App: ignore ZwpIdleInhibitorV1);
delegate_noop!(App: ignore WpCursorShapeManagerV1);
delegate_noop!(App: ignore WpCursorShapeDeviceV1);

// ---- signals --------------------------------------------------------------

/// Block SIGUSR1, SIGUSR2 and the real-time signals and read them from a
/// signalfd instead.
fn signal_fd() -> Option<OwnedFd> {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        libc::sigaddset(&mut set, libc::SIGUSR2);
        for s in libc::SIGRTMIN()..=libc::SIGRTMAX() {
            libc::sigaddset(&mut set, s);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &set, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
    }
}

fn read_signals(fd: RawFd) -> Vec<i32> {
    let mut out = Vec::new();
    loop {
        let mut info: libc::signalfd_siginfo = unsafe { std::mem::zeroed() };
        let n = unsafe {
            libc::read(fd, &mut info as *mut _ as *mut libc::c_void, std::mem::size_of::<libc::signalfd_siginfo>())
        };
        if n != std::mem::size_of::<libc::signalfd_siginfo>() as isize {
            break;
        }
        out.push(info.ssi_signo as i32);
    }
    out
}

// ---- main loop ------------------------------------------------------------

fn run(config: Config, config_path: Option<PathBuf>, config_error: Option<String>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("cannot connect to Wayland: {e}"))?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let sig = signal_fd();
    let mut app = App::new(qh, config, config_path);
    if let Some(e) = config_error {
        // A few seconds later: at login the notification daemon may not run
        // yet (D-Bus starts it on demand by then).
        let msg = format!("Config error, using the built-in default config:\n{e}");
        match std::process::Command::new("sh")
            .args(["-c", "sleep 3; exec notify-send -u critical -a chaophraya-bar chaophraya-bar \"$0\"", &msg])
            .spawn()
        {
            Ok(c) => app.children.push(c),
            Err(e) => eprintln!("chaophraya-bar: notify-send: {e}"),
        }
    }
    queue.roundtrip(&mut app).map_err(|e| e.to_string())?;
    if app.layer_shell.is_none() {
        return Err("the compositor has no wlr-layer-shell".into());
    }
    queue.roundtrip(&mut app).map_err(|e| e.to_string())?;

    loop {
        queue.dispatch_pending(&mut app).map_err(|e| e.to_string())?;
        let now = Instant::now();
        app.sub.tick(now);
        for (_, m) in app.modules.iter_mut() {
            if m.deadline().is_some_and(|d| d <= now) && m.tick(now) {
                app.dirty = true;
            }
        }
        if app.tip_deadline().is_some_and(|d| d <= now) {
            if let Some((sid, hit, _)) = app.hover.clone() {
                app.show_tip(&sid, hit);
                if app.tip.is_none() {
                    // No tooltip for this item: don't retry until the pointer moves on.
                    app.hover = Some((sid, hit, now + Duration::from_secs(3600)));
                }
            }
        }
        app.menu_tick(now);
        app.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        if app.outputs_dirty {
            app.sync_bars();
        }
        if app.dirty {
            app.draw_all();
        }
        conn.flush().map_err(|e| e.to_string())?;

        let Some(guard) = queue.prepare_read() else { continue };
        let mut fds = vec![guard.connection_fd().as_raw_fd()];
        let sub_fd = app.sub.fd();
        fds.extend(sub_fd);
        let sig_fd = sig.as_ref().map(|s| s.as_raw_fd());
        fds.extend(sig_fd);
        let mut module_fds: HashMap<RawFd, usize> = HashMap::new();
        for (i, (_, m)) in app.modules.iter().enumerate() {
            for fd in m.fds() {
                module_fds.insert(fd, i);
                fds.push(fd);
            }
        }
        let deadline = app
            .modules
            .iter()
            .filter_map(|(_, m)| m.deadline())
            .chain(app.sub.deadline())
            .chain(app.tip_deadline())
            .chain(app.menu_deadline())
            .min();
        let timeout = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32,
            None => 60_000,
        };
        let mut pfds: Vec<libc::pollfd> = fds.iter().map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 }).collect();
        let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(format!("poll: {err}"));
            }
        }
        if pfds[0].revents != 0 {
            if let Err(e) = guard.read() {
                if !matches!(&e, wayland_client::backend::WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock) {
                    return Err(format!("Wayland connection lost: {e}"));
                }
            }
        } else {
            drop(guard);
        }
        for p in &pfds[1..] {
            if p.revents == 0 {
                continue;
            }
            if Some(p.fd) == sub_fd {
                match app.sub.read() {
                    Ok(Some(snap)) => {
                        let outputs_changed = app.shared.cp.as_ref().map(|c| c.active_outputs()) != Some(snap.active_outputs());
                        app.shared.cp = Some(snap);
                        app.outputs_dirty |= outputs_changed;
                        app.dirty = true;
                    }
                    Ok(None) => {}
                    Err(()) => {
                        // chaophraya went away; keep the bars until it's back.
                        app.shared.cp = None;
                        app.dirty = true;
                    }
                }
            } else if Some(p.fd) == sig_fd {
                for s in read_signals(p.fd) {
                    if s == libc::SIGUSR1 {
                        app.hidden = !app.hidden;
                        app.outputs_dirty = true;
                    } else if s == libc::SIGUSR2 {
                        app.reload();
                    } else {
                        let n = s - libc::SIGRTMIN();
                        for (_, m) in app.modules.iter_mut() {
                            if m.signals().contains(&n) && m.signal(n) {
                                app.dirty = true;
                            }
                        }
                    }
                }
            } else if let Some(i) = module_fds.get(&p.fd) {
                if app.modules[*i].1.readable(p.fd) {
                    app.dirty = true;
                }
            }
        }
        app.check_menus();
    }
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config_path = None;
    if let Some(i) = args.iter().position(|a| a == "-c" || a == "--config") {
        if i + 1 >= args.len() {
            eprint!("{USAGE}");
            return ExitCode::FAILURE;
        }
        config_path = Some(PathBuf::from(args.remove(i + 1)));
        args.remove(i);
    }
    let result = match args.first().map(String::as_str) {
        // A broken config still gives a bar: the built-in default, with a
        // notification about the error.
        None => match Config::load(config_path.as_ref()) {
            Ok(c) => run(c, config_path, None),
            Err(e) => {
                eprintln!("chaophraya-bar: {e}");
                eprintln!("chaophraya-bar: starting with the built-in default config");
                Config::parse(config::DEFAULT_CONFIG).and_then(|c| run(c, config_path, Some(e)))
            }
        },
        Some("log-notification") => modules::notifications::log_notification(&args[1..]),
        Some("notifications") => {
            // Ignore a closed pipe (the pager quit early).
            let _ = std::io::Write::write_all(&mut std::io::stdout(), modules::notifications::print_history(&args[1..]).as_bytes());
            Ok(())
        }
        Some("check-config") => Config::load(config_path.as_ref()).map(|c| {
            let p = config_path.clone().unwrap_or_else(Config::path);
            let shown = if p.exists() { p.display().to_string() } else { "built-in default config".into() };
            println!("{shown}: ok ({} bars, {} modules configured)", c.bars.len(), c.modules.len());
        }),
        Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown argument '{other}'\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chaophraya-bar: {e}");
            ExitCode::FAILURE
        }
    }
}
