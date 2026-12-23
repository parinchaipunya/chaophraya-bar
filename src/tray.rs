//! System tray: the StatusNotifierItem protocol over D-Bus.
//!
//! A background thread owns the D-Bus connection. It is the
//! `org.kde.StatusNotifierWatcher` when no other program is (otherwise it
//! registers as a host with the existing watcher), tracks the items, loads
//! their icons and runs clicks and menu calls. The bar's thread receives
//! `Event`s through a channel and is woken through a pipe.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use zbus::blocking::{Connection, MessageIterator};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Type as MsgType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::MatchRule;

use crate::icons::{self, Icon, Loader};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";

#[derive(Clone, Debug, PartialEq)]
pub struct TrayItem {
    pub id: String,
    pub title: String,
    /// "Active", "Passive" (hidden) or "NeedsAttention".
    pub status: String,
    pub icon: Option<Arc<Icon>>,
    pub tooltip: String,
    pub has_menu: bool,
    /// The item only has a menu: a left click opens it too.
    pub item_is_menu: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// (radio, checked)
    pub toggle: Option<(bool, bool)>,
    pub children: Vec<MenuEntry>,
    /// Dim text at the right end of the row (e.g. a time).
    pub detail: String,
}

pub enum Event {
    Item(TrayItem),
    Remove(String),
    Menu(String, Vec<MenuEntry>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Activate(String),
    Secondary(String),
    /// Wheel steps, positive downwards.
    Scroll(String, i32),
    OpenMenu(String),
    MenuClick(String, i32),
}

enum Internal {
    /// An item registered (id "bus/path").
    Add(String),
    Remove(String),
    /// A signal from an item (sender, path): re-read it.
    Refresh(String, String),
    /// A bus name went away.
    Gone(String),
    Cmd(Cmd),
}

pub struct Tray {
    events: Receiver<Event>,
    tx: Sender<Internal>,
    wake: OwnedFd,
}

impl Tray {
    pub fn start(icon_size: u32) -> Option<Tray> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            return None;
        }
        let (wake_r, wake_w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (ev_tx, ev_rx) = channel();
        let (tx, rx) = channel();
        let tx2 = tx.clone();
        std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                if let Err(e) = run(icon_size, tx2, rx, ev_tx, wake_w) {
                    eprintln!("chaophraya-bar: tray: {e}");
                }
            })
            .ok()?;
        Some(Tray { events: ev_rx, tx, wake: wake_r })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn drain(&self) -> Vec<Event> {
        let mut b = [0u8; 256];
        while unsafe { libc::read(self.wake.as_raw_fd(), b.as_mut_ptr() as *mut _, b.len()) } > 0 {}
        self.events.try_iter().collect()
    }

    pub fn send(&self, c: Cmd) {
        self.tx.send(Internal::Cmd(c)).ok();
    }
}

/// The watcher service, when this bar provides it.
struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
    tx: Mutex<Sender<Internal>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, service: &str, #[zbus(header)] hdr: zbus::message::Header<'_>) {
        let sender = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        // Items register a bus name (path /StatusNotifierItem) or, like
        // libappindicator, an object path on their own connection.
        let id = if service.starts_with('/') { format!("{sender}{service}") } else { format!("{service}/StatusNotifierItem") };
        self.tx.lock().unwrap().send(Internal::Add(id)).ok();
    }

    fn register_status_notifier_host(&self, _service: &str) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().unwrap().clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

struct Addr {
    bus: String,
    path: String,
    /// Unique name of the connection behind `bus` (signals come from it).
    unique: String,
    menu: Option<String>,
}

fn split_id(id: &str) -> (String, String) {
    match id.find('/') {
        Some(i) => (id[..i].to_owned(), id[i..].to_owned()),
        None => (id.to_owned(), "/StatusNotifierItem".to_owned()),
    }
}

fn listen(conn: &Connection, rule: MatchRule<'static>, tx: Sender<Internal>, f: fn(&zbus::Message) -> Option<Internal>) {
    let Ok(iter) = MessageIterator::for_match_rule(rule, conn, Some(256)) else { return };
    std::thread::spawn(move || {
        for m in iter.flatten() {
            if let Some(i) = f(&m) {
                if tx.send(i).is_err() {
                    break;
                }
            }
        }
    });
}

fn run(
    icon_size: u32,
    tx: Sender<Internal>,
    rx: Receiver<Internal>,
    events: Sender<Event>,
    wake: OwnedFd,
) -> zbus::Result<()> {
    let conn = Connection::session()?;
    let watched: Arc<Mutex<Vec<String>>> = Arc::default();
    conn.object_server().at(WATCHER_PATH, Watcher { items: watched.clone(), tx: Mutex::new(tx.clone()) })?;
    let own_watcher =
        conn.request_name_with_flags(WATCHER, RequestNameFlags::DoNotQueue.into()).ok() == Some(RequestNameReply::PrimaryOwner);
    let host = format!("org.kde.StatusNotifierHost-{}-1", std::process::id());
    conn.request_name(host.as_str()).ok();

    // Signals from items (NewIcon, NewStatus, ...) and vanished bus names.
    listen(
        &conn,
        MatchRule::builder().msg_type(MsgType::Signal).interface(ITEM_IFACE)?.build().to_owned(),
        tx.clone(),
        |m| {
            let h = m.header();
            Some(Internal::Refresh(h.sender()?.to_string(), h.path()?.to_string()))
        },
    );
    listen(
        &conn,
        MatchRule::builder()
            .msg_type(MsgType::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .build()
            .to_owned(),
        tx.clone(),
        |m| {
            let (name, _old, new): (String, String, String) = m.body().deserialize().ok()?;
            new.is_empty().then_some(Internal::Gone(name))
        },
    );
    if own_watcher {
        conn.emit_signal(None::<&str>, WATCHER_PATH, WATCHER, "StatusNotifierHostRegistered", &())?;
    } else {
        // Another program is the watcher: be a host of it.
        listen(
            &conn,
            MatchRule::builder().msg_type(MsgType::Signal).interface(WATCHER)?.build().to_owned(),
            tx.clone(),
            |m| {
                let id: String = m.body().deserialize().ok()?;
                match m.header().member()?.as_str() {
                    "StatusNotifierItemRegistered" => Some(Internal::Add(id)),
                    "StatusNotifierItemUnregistered" => Some(Internal::Remove(id)),
                    _ => None,
                }
            },
        );
        conn.call_method(Some(WATCHER), WATCHER_PATH, Some(WATCHER), "RegisterStatusNotifierHost", &(host.as_str(),)).ok();
        if let Ok(reply) = conn.call_method(
            Some(WATCHER),
            WATCHER_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(WATCHER, "RegisteredStatusNotifierItems"),
        ) {
            if let Ok(v) = reply.body().deserialize::<OwnedValue>() {
                if let Ok(list) = <Vec<String>>::try_from(v) {
                    for id in list {
                        tx.send(Internal::Add(id)).ok();
                    }
                }
            }
        }
    }

    let mut loader = Loader::new();
    let mut items: HashMap<String, Addr> = HashMap::new();
    // The menu last shown per item, to find clicked entries again.
    let mut shown: HashMap<String, Vec<MenuEntry>> = HashMap::new();
    let emit = |e: Event| {
        events.send(e).is_ok() && unsafe { libc::write(wake.as_raw_fd(), b"x".as_ptr() as *const _, 1) } >= 0
    };
    let notify = |member: &str, id: &str| {
        if own_watcher {
            conn.emit_signal(None::<&str>, WATCHER_PATH, WATCHER, member, &(id,)).ok();
        }
    };
    let remove = |items: &mut HashMap<String, Addr>, id: &str| {
        if items.remove(id).is_some() {
            watched.lock().unwrap().retain(|i| i != id);
            notify("StatusNotifierItemUnregistered", id);
            emit(Event::Remove(id.to_owned()));
        }
    };

    for msg in rx {
        match msg {
            Internal::Add(id) => {
                if items.contains_key(&id) {
                    continue;
                }
                let (bus, path) = split_id(&id);
                let unique = if bus.starts_with(':') {
                    bus.clone()
                } else {
                    match conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetNameOwner", &(bus.as_str(),)) {
                        Ok(r) => r.body().deserialize::<String>().unwrap_or_default(),
                        Err(_) => continue, // already gone
                    }
                };
                items.insert(id.clone(), Addr { bus, path, unique, menu: None });
                {
                    let mut w = watched.lock().unwrap();
                    if !w.contains(&id) {
                        w.push(id.clone());
                    }
                }
                notify("StatusNotifierItemRegistered", &id);
                refresh(&conn, &mut loader, icon_size, &id, &mut items, &emit);
            }
            Internal::Remove(id) => remove(&mut items, &id),
            Internal::Gone(name) => {
                let gone: Vec<String> = items.iter().filter(|(_, a)| a.unique == name || a.bus == name).map(|(k, _)| k.clone()).collect();
                for id in gone {
                    remove(&mut items, &id);
                }
            }
            Internal::Refresh(sender, path) => {
                let ids: Vec<String> =
                    items.iter().filter(|(_, a)| a.unique == sender && a.path == path).map(|(k, _)| k.clone()).collect();
                for id in ids {
                    refresh(&conn, &mut loader, icon_size, &id, &mut items, &emit);
                }
            }
            Internal::Cmd(c) => command(&conn, &items, &mut shown, c, &emit),
        }
    }
    Ok(())
}

fn prop<T: TryFrom<OwnedValue>>(p: &HashMap<String, OwnedValue>, k: &str) -> Option<T> {
    p.get(k).and_then(|v| v.try_clone().ok()).and_then(|v| T::try_from(v).ok())
}

type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

/// The pixmap closest to `size` (the smallest at least that big).
fn best_pixmap(p: &Pixmaps, size: u32) -> Option<Icon> {
    let mut v: Vec<&(i32, i32, Vec<u8>)> = p.iter().filter(|(w, h, _)| *w > 0 && *h > 0).collect();
    v.sort_by_key(|(w, _, _)| (*w < size as i32, (*w - size as i32).abs()));
    let (w, h, d) = v.first()?;
    icons::from_argb(*w, *h, d).map(|i| i.fit(size as usize))
}

fn refresh(
    conn: &Connection,
    loader: &mut Loader,
    size: u32,
    id: &str,
    items: &mut HashMap<String, Addr>,
    emit: &impl Fn(Event) -> bool,
) {
    let Some(a) = items.get_mut(id) else { return };
    let reply = conn.call_method(
        Some(a.bus.as_str()),
        a.path.as_str(),
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &(ITEM_IFACE,),
    );
    let Ok(props) = reply.and_then(|r| r.body().deserialize::<HashMap<String, OwnedValue>>()) else { return };
    let s = |k: &str| prop::<String>(&props, k).unwrap_or_default();
    let status = s("Status");
    let attention = status == "NeedsAttention";
    let (name, pix) = if attention && !s("AttentionIconName").is_empty() {
        (s("AttentionIconName"), prop::<Pixmaps>(&props, "AttentionIconPixmap"))
    } else {
        (s("IconName"), prop::<Pixmaps>(&props, "IconPixmap"))
    };
    let theme_path = s("IconThemePath");
    let icon = (!name.is_empty())
        .then(|| loader.find(&name, size, &theme_path))
        .flatten()
        .and_then(|p| icons::load_file(&p, size as usize))
        .or_else(|| pix.as_ref().and_then(|p| best_pixmap(p, size)));
    let tooltip = prop::<(String, Pixmaps, String, String)>(&props, "ToolTip")
        .map(|(_, _, title, body)| if body.is_empty() { title } else { format!("{title}\n{body}") })
        .unwrap_or_default();
    a.menu = prop::<OwnedObjectPath>(&props, "Menu").map(|p| p.to_string()).filter(|p| p != "/");
    emit(Event::Item(TrayItem {
        id: id.to_owned(),
        title: s("Title"),
        status,
        icon: icon.map(Arc::new),
        tooltip,
        has_menu: a.menu.is_some(),
        item_is_menu: prop::<bool>(&props, "ItemIsMenu").unwrap_or(false),
    }));
}

/// An item's whole menu: AboutToShow, then GetLayout of the root.
fn fetch_menu(conn: &Connection, bus: &str, menu: &str) -> zbus::Result<Vec<MenuEntry>> {
    conn.call_method(Some(bus), menu, Some("com.canonical.dbusmenu"), "AboutToShow", &(0i32,)).ok();
    let reply =
        conn.call_method(Some(bus), menu, Some("com.canonical.dbusmenu"), "GetLayout", &(0i32, -1i32, Vec::<&str>::new()))?;
    type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
    let (_, (_, _, children)) = reply.body().deserialize::<(u32, Node)>()?;
    Ok(children.iter().filter_map(|c| parse_entry(c)).collect())
}

/// Where entry `id` sits: per level, its label and which of the same-label
/// siblings it is.
fn label_path(entries: &[MenuEntry], id: i32) -> Option<Vec<(String, usize)>> {
    for (i, e) in entries.iter().enumerate() {
        let step = || (e.label.clone(), entries[..i].iter().filter(|s| s.label == e.label).count());
        if e.id == id {
            return Some(vec![step()]);
        }
        if let Some(mut rest) = label_path(&e.children, id) {
            rest.insert(0, step());
            return Some(rest);
        }
    }
    None
}

/// The id of the entry at `path` (see `label_path`).
fn resolve_path(entries: &[MenuEntry], path: &[(String, usize)]) -> Option<i32> {
    let ((label, nth), rest) = path.split_first()?;
    let e = entries.iter().filter(|e| &e.label == label).nth(*nth)?;
    if rest.is_empty() { Some(e.id) } else { resolve_path(&e.children, rest) }
}

fn command(
    conn: &Connection,
    items: &HashMap<String, Addr>,
    shown: &mut HashMap<String, Vec<MenuEntry>>,
    c: Cmd,
    emit: &impl Fn(Event) -> bool,
) {
    let id = match &c {
        Cmd::Activate(i) | Cmd::Secondary(i) | Cmd::Scroll(i, _) | Cmd::OpenMenu(i) | Cmd::MenuClick(i, _) => i,
    };
    let Some(a) = items.get(id) else { return };
    let item = |method: &str| {
        conn.call_method(Some(a.bus.as_str()), a.path.as_str(), Some(ITEM_IFACE), method, &(0i32, 0i32)).is_ok()
    };
    match c {
        // Items without Activate (libayatana-appindicator ones like
        // nm-applet) only have a menu: show it, as waybar does.
        Cmd::Activate(id) => {
            if !item("Activate") && a.menu.is_some() {
                command(conn, items, shown, Cmd::OpenMenu(id), emit);
            }
        }
        Cmd::Secondary(_) => {
            item("SecondaryActivate");
        }
        Cmd::Scroll(_, d) => {
            conn.call_method(Some(a.bus.as_str()), a.path.as_str(), Some(ITEM_IFACE), "Scroll", &(d, "vertical")).ok();
        }
        Cmd::OpenMenu(id) => {
            let Some(menu) = &a.menu else { return };
            let entries = match fetch_menu(conn, &a.bus, menu) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("chaophraya-bar: tray menu of {id}: {e}");
                    Vec::new()
                }
            };
            if !entries.is_empty() {
                shown.insert(id.clone(), entries.clone());
                emit(Event::Menu(id, entries));
            }
        }
        Cmd::MenuClick(id, item_id) => {
            if let Some(menu) = &a.menu {
                // Some items (nm-applet) rebuild their whole menu every few
                // seconds with fresh ids, so the id shown may be dead by the
                // time it's clicked: find the same entry (by its label path)
                // in the current menu and click that one.
                let item_id = shown
                    .remove(&id)
                    .and_then(|old| label_path(&old, item_id))
                    .and_then(|path| fetch_menu(conn, &a.bus, menu).ok().and_then(|now| resolve_path(&now, &path)))
                    .unwrap_or(item_id);
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
                let r = conn.call_method(
                    Some(a.bus.as_str()),
                    menu.as_str(),
                    Some("com.canonical.dbusmenu"),
                    "Event",
                    &(item_id, "clicked", Value::I32(0), now),
                );
                eprintln!("chaophraya-bar: menu entry {item_id} clicked on {}: {:?}", a.bus, r.map(|_| ()));
            }
        }
    }
}

/// A dbusmenu node: (id, properties, children), children wrapped in variants.
fn parse_entry(v: &Value) -> Option<MenuEntry> {
    let v = match v {
        Value::Value(inner) => inner.as_ref(),
        other => other,
    };
    let Value::Structure(s) = v else { return None };
    let f = s.fields();
    let Value::I32(id) = f.first()? else { return None };
    let mut props: HashMap<String, &Value> = HashMap::new();
    if let Some(Value::Dict(d)) = f.get(1) {
        for (k, v) in d.iter() {
            if let Value::Str(k) = k {
                let v = match v {
                    Value::Value(inner) => inner.as_ref(),
                    other => other,
                };
                props.insert(k.to_string(), v);
            }
        }
    }
    let str_of = |k: &str| match props.get(k) {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    };
    let bool_of = |k: &str, d: bool| match props.get(k) {
        Some(Value::Bool(b)) => *b,
        _ => d,
    };
    if !bool_of("visible", true) {
        return None;
    }
    let children = match f.get(2) {
        Some(Value::Array(a)) => a.inner().iter().filter_map(parse_entry).collect(),
        _ => Vec::new(),
    };
    let toggle = match str_of("toggle-type").as_deref() {
        Some(t @ ("checkmark" | "radio")) => {
            let on = matches!(props.get("toggle-state"), Some(Value::I32(1)));
            Some((t == "radio", on))
        }
        _ => None,
    };
    Some(MenuEntry {
        id: *id,
        label: mnemonic(&str_of("label").unwrap_or_default()),
        enabled: bool_of("enabled", true),
        separator: str_of("type").as_deref() == Some("separator"),
        toggle,
        children,
        detail: String::new(),
    })
}

/// Drop GTK mnemonic underscores: "_Quit" -> "Quit", "a__b" -> "a_b".
fn mnemonic(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                chars.next();
                out.push('_');
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_labels() {
        assert_eq!(split_id(":1.5/org/ayatana/NotificationItem/nm"), (":1.5".into(), "/org/ayatana/NotificationItem/nm".into()));
        assert_eq!(split_id("org.kde.StatusNotifierItem-1-1"), ("org.kde.StatusNotifierItem-1-1".into(), "/StatusNotifierItem".into()));
        assert_eq!(mnemonic("_Quit a__b"), "Quit a_b");
    }

    #[test]
    fn menu_entry_parsing() {
        use zbus::zvariant::{Dict, Signature, StructureBuilder};
        let mut props = Dict::new(&Signature::Str, &Signature::Variant);
        props.append(Value::from("label"), Value::Value(Box::new(Value::from("_Off")))).unwrap();
        props.append(Value::from("enabled"), Value::Value(Box::new(Value::Bool(false)))).unwrap();
        let children: Vec<Value> = Vec::new();
        let node = StructureBuilder::new().add_field(7i32).append_field(Value::Dict(props)).add_field(children).build().unwrap();
        let e = parse_entry(&Value::Structure(node)).unwrap();
        assert_eq!((e.id, e.label.as_str(), e.enabled), (7, "Off", false));
    }

    #[test]
    fn pixmap_choice() {
        let px = |s: i32| (s, s, vec![255u8; (s * s * 4) as usize]);
        let i = best_pixmap(&vec![px(16), px(32), px(64)], 22).unwrap();
        assert_eq!(i.w, 22);
    }

    #[test]
    fn stale_ids_resolve_by_label_path() {
        let e = |id: i32, label: &str, children: Vec<MenuEntry>| MenuEntry {
            id, label: label.into(), enabled: true, separator: false, toggle: None, children, detail: String::new(),
        };
        let old = vec![e(1, "Wi-Fi", vec![]), e(2, "Available", vec![e(3, "home", vec![]), e(4, "cafe", vec![]), e(5, "cafe", vec![])])];
        let new = vec![e(10, "Wi-Fi", vec![]), e(20, "Available", vec![e(29, "new", vec![]), e(30, "home", vec![]), e(40, "cafe", vec![]), e(50, "cafe", vec![])])];
        let p = label_path(&old, 5).unwrap();
        assert_eq!(resolve_path(&new, &p), Some(50));
        assert_eq!(resolve_path(&new, &label_path(&old, 3).unwrap()), Some(30));
        assert_eq!(label_path(&old, 99), None);
    }
}
