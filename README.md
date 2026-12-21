# chaophraya-bar

Status bars for the [chaophraya](https://github.com/parinchaipunya/chaophraya-wm-river)
window manager on river 0.5: wlr-layer-shell surfaces drawn in software (no
GTK, no toolkit), configured with one TOML file. It does what a waybar setup
for chaophraya does, without waybar:

- **chaophraya modules** fed by one IPC subscription: workspaces (focused,
  visible, urgent, occupied), window title, keyboard layout, binding mode.
  Click a workspace to switch to it.
- **System modules**: clock with a calendar tooltip, CPU, memory, temperature,
  backlight, battery, PipeWire/PulseAudio volume, idle inhibitor.
- **custom modules** that show a command's output, like waybar's
  (`exec`, `interval`, `signal`, JSON output).
- **Notifications**: one button for dunst: silent mode (do not disturb) and
  past notifications in a small list; choose one to show it again.
- **System tray** (StatusNotifierItem) with icons from your icon theme and
  right-click menus. The bar is the tray watcher itself, or joins an existing
  one.
- Tooltips, click/scroll actions, Pango-style markup (`<span color=...>`,
  `<b>`, `<big>`, `<small>`, `<tt>`, `<u>`).
- Bars only on outputs that show a workspace: parked or mirrored monitors
  (see chaophraya's `park_outputs_except`) get none. If chaophraya restarts,
  the bar keeps running and reconnects.

## Build and install

```sh
cargo build --release
cargo test
cargo install --locked --path . --root ~/.local     # ~/.local/bin/chaophraya-bar
```

Run it from chaophraya's config:

```toml
[autostart]
exec_always = ["pkill -x chaophraya-bar; exec chaophraya-bar"]
```

Without a config file the built-in default (`default-config.toml`) is used;
so is it, with a notification about the error, when the config file doesn't
load at startup.

```sh
chaophraya-bar                      # run (config: ~/.config/chaophraya-bar/config.toml)
chaophraya-bar -c FILE              # another config
chaophraya-bar check-config         # report config errors
chaophraya-bar notifications        # print the notification history in full
chaophraya-bar log-notification     # log the notification in DUNST_* (from a dunst script)
pkill -USR1 -x chaophraya-bar       # hide / show the bars
pkill -USR2 -x chaophraya-bar       # reload the config
pkill -RTMIN+N -x chaophraya-bar    # re-run custom modules with `signal = N`
```

## Configuration

`~/.config/chaophraya-bar/config.toml`. Unknown keys are errors, so typos
don't pass silently. See `default-config.toml` for a complete example.

### `[style]`

| Key | Default | Meaning |
|---|---|---|
| `font` | `"monospace 10"` | Family and size in points |
| `font_weight` | `400` | 100–900 |
| `mono_font` | `"monospace"` | Family for `<tt>` (e.g. the calendar) |
| `background` | `"#00000080"` | Bar background, `#rrggbb` or `#rrggbbaa` |
| `foreground` | `"#d8d8d8"` | Default text colour |
| `padding` | `6` | Space inside each module, left and right |
| `margin` | `2` | Space around each module |
| `min_width` | `0` | Minimum module width |
| `tooltip_background`, `tooltip_foreground`, `tooltip_border` | dark grey, light grey, grey | Tooltips and tray menus |
| `tooltip_delay` | `500` | Milliseconds before a tooltip shows |

### `[[bar]]` (one per bar)

| Key | Default | Meaning |
|---|---|---|
| `name` | `""` | For messages |
| `position` | `"top"` | `"top"` or `"bottom"` |
| `height` | `20` | Pixels |
| `radius_top`, `radius_bottom` | `0` | Rounded corners on that edge |
| `background` | style's | This bar's background |
| `exclusive` | `true` | Keep windows off the bar |
| `outputs` | all with a workspace | Output names to show the bar on |
| `left`, `center`, `right` | `[]` | Module names |

### `[module.NAME]`

A name is a module type, optionally with `#suffix` to use one type twice
(`"clock#utc"`); custom modules are `"custom/anything"`. Every module takes:

| Key | Meaning |
|---|---|
| `format` | Markup with `{placeholders}` (per module, below) |
| `formats` | Format per state, e.g. `formats = { muted = "muted" }` |
| `color`, `colors` | Text colour, and per state: `colors = { critical = "#ff6b00" }` |
| `tooltip` | `false`, or a format for the tooltip |
| `interval` | Seconds between updates |
| `padding`, `margin`, `min_width` | Override the style's spacing |
| `offset_y` | Move the text down (pixels) |
| `max_length` | Cut the text after this many characters, with "…" |
| `spacing` | Space between a module's items (workspaces, tray icons) |
| `on_click`, `on_click_right`, `on_click_middle`, `on_scroll_up`, `on_scroll_down` | Shell commands |

| Module | Placeholders | States | Notes |
|---|---|---|---|
| `chaophraya/workspaces` | `{}` number, `{windows}` | `focused`, `urgent`, `visible`, `occupied` | Click switches; tooltip `{windows}`, `{output}` |
| `chaophraya/title` | `{}` title, `{app_id}`, `{layout}` | `sticky`, `normal` | Tooltip: the app_id |
| `chaophraya/keyboard` | `{}` layout code | the code, lower case | Click: next layout |
| `chaophraya/mode` | `{}` mode name | the mode | Hidden in the default mode; click: back to default |
| `clock` | `{:strftime}`, `{calendar}` | | `first_weekday = "monday"`, `today_format = "<b><u>{}</u></b>"` |
| `cpu` | `{usage}` | | Default interval 10 |
| `memory` | `{}`/`{percentage}`, `{used:0.1f}`, `{total}`, `{avail}` (GiB) | | Default interval 30 |
| `temperature` | `{temperatureC}`, `{temperatureF}`, `{temperatureK}` | `critical` | `critical_threshold`, `thermal_zone`, `hwmon_path` |
| `backlight` | `{percent}` | | `device`; scroll changes brightness through logind (`scroll_step`, default 1) |
| `battery` | `{capacity}`, `{icon}`, `{time}`, `{timeTo}`, `{power}`, `{cycles}`, `{health}`, `{status}` | `charging`, `discharging`, `full`, `plugged`, plus `states` levels | `states = { warning = 20, critical = 10 }`, `icons = { default = [...], charging = [...] }`, `formats.time = "{H} h {M} min"` |
| `pulseaudio` | `{volume}`, `{desc}` | `muted`, `bluetooth`, `normal` | Needs `pactl`; scroll changes the volume up to 100% (`scroll_step`) |
| `idle_inhibitor` | `{icon}`, `{status}` | `activated`, `deactivated` | `icons = { activated = [...], deactivated = [...] }`; click toggles |
| `custom/NAME` | `{}`/`{text}`, `{alt}`, `{percentage}` | the output's class | `exec`, `return_type = "json"`, `signal`, `interval`, `restart_interval` |
| `tray` | | | `icon_size` (default 16), `spacing`; left click activates (or opens the menu of menu-only items), right click opens the menu |
| `notifications` | `{count}` | `silent` (dunst paused), `empty`, `some` | dunst in one button: click for a menu with a **Silent mode** toggle, this session's notifications (dunst's history, `history_length` > 0 in dunstrc; choose one to show it again), **Earlier** ones from previous sessions, "Show all…" for every message in full, and "Clear all". The menu lists the newest `max_items` (default 10); the rest are counted next to "Show all…". dunst forgets its history on restart, so have a dunst script (`always_run_script = true`) run `chaophraya-bar log-notification` for each notification; it logs them to `$XDG_STATE_HOME/chaophraya-bar/notifications.jsonl` (mode 600) for `keep_days` days (default 3). Also `silent_toggle` (default `dunstctl set-paused toggle`), `viewer`, `signal` |

A custom module's command that keeps running updates the module with each
line; one that exits gives its result (text, or `text\ntooltip\nclass`, or
JSON `{"text", "tooltip", "class", "alt", "percentage"}`) and runs again every
`interval`, on its `signal`, or after `restart_interval`.

## Coming from waybar

The format strings, `format-STATE`, `on-click`, `signal`, `return-type`
and markup work the same; the spelling is TOML (`formats = { muted = "…" }`
for `format-muted`, `on_click` for `on-click`). CSS styling becomes `[style]`
and per-module `color`/`colors`/`padding`/`margin`. Scripts that signal waybar
(`pkill -RTMIN+10 waybar`) should signal `chaophraya-bar` as well.

## Development

`CHAOPHRAYA_BAR_DEBUG=1` logs where every item is drawn and where popups go.
Test in a headless river (see chaophraya's README) inside `dbus-run-session`,
so the tray doesn't touch your real session bus.

## License

MIT, see [LICENSE](LICENSE).
