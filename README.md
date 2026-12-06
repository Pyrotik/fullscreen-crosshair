# crosshair-rs-v2

> **v2 (0.2.0)** installs side by side with the original `crosshair-rs` package (own binary, desktop file,
> icon, X11 atoms and config dir), so you can keep both. First run imports your v1 settings.
>
> What's new
> * **Much less UI lag while a game is running.** Mouse motion over the settings window is now coalesced
>   (one redraw per batch of events, max ~80/s), only changed rows are re-uploaded to the X server, the
>   preview is cached, and monitor/compositor info is cached instead of being queried (two blocking X
>   round-trips) on every slider tick. Text drawing no longer clones glyph bitmaps.
> * **Hex colour fields** (`#rrggbb`, 3-digit shorthand ok) next to every colour swatch, plus a new
>   **Tray icon color** setting (also recolours the settings window / taskbar icon).
> * **Hide while mouse held** toggle (left / right / any button). Implemented with XInput2 raw button
>   events, subscribed only while the toggle is on; hiding just empties the window's shape (instant, no remap).
> * Config: `~/.config/fullscreen-crosshair-v2/config.json` (v1's file is never modified).


Rust port of [fullscreen-crosshair](https://github.com/Pyrotik/fullscreen-crosshair): a click-through,
always-on-top crosshair overlay for **Linux/X11**, plus a small settings window, a tray icon and a
global show/hide hotkey. No Qt, no GTK, no GL, no Python.

* binary: ~0.70 MB (release, `opt-level=z`, LTO, stripped, `panic=abort`)
* runtime libs: only `libc`, `libm`, `libgcc_s` (i.e. `glibc` + `gcc-libs`, always present on CachyOS/Arch)
* config: `~/.config/fullscreen-crosshair-v2/config.json` (imports v1's `~/.config/fullscreen-crosshair/config.json` or the old `~/.crosshair_overlay.json` once)

## Usage

    crosshair-rs-v2              # start overlay + tray + hotkey (single instance)
    crosshair-rs-v2 --settings   # open settings in the running instance
    crosshair-rs-v2 --toggle     # show/hide (handy as a DE/WM keybinding on Wayland-less setups too)
    crosshair-rs-v2 --quit

Default hotkey: `Ctrl+Alt+C`. Change it in the settings window (click the field, press the combo).
Styles: Cross, T-Shape, Dot, Circle. Settings: color (slider or hex), size, thickness, gap, center dot (+size), outline
(+color, +width), opacity, monitor, X/Y offset, dark mode (settings window theme), tray icon color, hide-while-mouse-held, hotkey.
`UI scale` follows `Xft.dpi`, override with `CROSSHAIR_UI_SCALE=1.5`.

## How the overlay stays visible over fullscreen games (Qt flag -> raw X11)

Nothing about Python makes the old version work in fullscreen. It is the Qt window flags, which Qt/xcb
turns into plain X11 requests. This port makes the same requests directly:

| Python / Qt | what Qt does on X11 | crosshair-rs |
|---|---|---|
| `Qt.X11BypassWindowManagerHint` | `override_redirect=1` -> the WM never manages/reparents/fullscreens the window, so a WM-managed fullscreen game cannot "cover" it by policy | `CreateWindow(override_redirect=1)` (`overlay.rs`) |
| `Qt.WindowStaysOnTop` | `_NET_WM_STATE_ABOVE` (only honoured for managed windows) | sets `_NET_WM_STATE` = ABOVE + SKIP_TASKBAR + SKIP_PAGER + STICKY and `_NET_WM_WINDOW_TYPE_UTILITY` too (harmless for override-redirect) |
| `Qt.Tool`, `Qt.FramelessWindowHint` | no decorations, no taskbar entry | no decorations by construction; skip hints above |
| `Qt.WindowTransparentForInput` | empty XShape *input* region -> clicks fall through | `XShapeCombineRectangles(ShapeInput, [])` |
| `Qt.WindowDoesNotAcceptFocus` | `WM_HINTS.input=False` | same |
| `WA_TranslucentBackground` | 32-bit ARGB visual + colormap (needs a compositor) | same; **without a compositor** it falls back to a 24-bit window with an XShape *bounding* region cut to the painted pixels (fully opaque but still visible; opacity cannot be shown) |
| `QTimer(1500) -> raise_()` | `ConfigureWindow(stack_mode=Above)` | same, every 1500 ms while visible. The tick also re-checks compositor (`_NET_WM_CM_Sn` owner) and monitor layout and rebuilds the window if they changed |
| `QApplication.screens()[i]` + offsets | geometry of screen i | RandR `GetMonitors` (primary first) + offsets |

Honest limits (same for the Python version, since both use the same X11 mechanism):

* **True exclusive fullscreen with compositor unredirection** (e.g. KWin "allow apps to block compositing",
  picom `unredir-if-possible`) can hide ARGB overlay windows. The shaped fallback this port switches to when
  the compositor disappears is *more* robust than a Qt translucent window, but this is **untested with real
  games** - I could only test under Xvfb (+openbox, +picom). If the Python version works for you in a game,
  this one should too; please report if it does not.
* **Wayland**: X11 overlay only works for XWayland clients; a Wayland session needs a layer-shell overlay
  (not implemented). Games running under XWayland may or may not show it depending on the compositor.
* Windows is out of scope.

## Global hotkey

Implemented with `XGrabKey` on the root window only (a passive key grab owned by this process, the same
mechanism window managers use for their shortcuts). It is not a keyboard hook: no `/dev/input`, no evdev,
no `XRecord`, no synthetic input, and it only ever sees its own key combo. (The optional *hide while mouse held* toggle is separate: while it is ON it subscribes to XInput2 raw *button* press/release events, which carry only button numbers, no keys or coordinates; while it is OFF nothing is subscribed.) Every
NumLock/CapsLock/ScrollLock combination is grabbed so the hotkey works regardless of lock state. Key
auto-repeat is suppressed. If another program already owns the combo, the settings window shows the error.
(Whether any specific anti-cheat objects to anything is not something I can verify; this is the same
class of mechanism CrosshairX-style tools use for toggle keys.)

## Tray

XEmbed system tray icon (`_NET_SYSTEM_TRAY_Sn`): left click toggles, right click = menu
(Hide/Show, Settings, Quit). Works with KDE Plasma (its XEmbed proxy), XFCE, LXQt, Cinnamon, MATE, i3bar/
polybar/stalonetray. **No StatusNotifierItem**: GNOME needs an appindicator/XEmbed extension. If no tray is
found, the settings window opens at startup and `--toggle`/hotkey still work.

## Build

    cargo build --release          # rustc >= 1.74-ish; tested with 1.85
    # or: makepkg -si              # PKGBUILD in this directory; needs fullscreen-crosshair-rs-v2.tar.gz next to it

Deps: `x11rb` (x11rb protocol only, no libxcb), `rustix`, `fontdue` (UI text; an embedded 10 KB
subset of DejaVu Sans, see `assets/DejaVu-LICENSE.txt`). The settings UI is a tiny custom software-rendered
X11 widget set: an egui/eframe UI would have cost several MB plus libGL/xkbcommon at runtime.

## Tested (Xvfb :77, 1280x720; no GPU, no real game)

window creation + properties, empty input shape, shaped (no compositor) rendering, live switch to 32-bit ARGB
when picom starts and back when it stops, opacity under picom, 1500 ms raise above another window, overlay above a
`_NET_WM_STATE_FULLSCREEN` window under openbox, XEmbed docking, tray left/right click + menu, settings window
(light/dark, sliders, steppers, checkboxes, style buttons, reset, close), hotkey capture, hotkey toggle incl.
NumLock+CapsLock variants (via xdotool), `--toggle/--settings/--quit`, single instance, config persistence.
Not tested: real fullscreen games, Wayland/XWayland, KDE/GNOME trays, real key auto-repeat, multi-monitor.
