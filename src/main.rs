//! crosshair-rs-v2: click-through, always-on-top crosshair overlay for X11.
mod config;
mod hotkey;
mod overlay;
mod render;
mod settings;
mod tray;
mod ui;
mod xctx;

use config::Config;
use hotkey::{Hotkey, MOD_MASKS};
use overlay::Overlay;
use settings::Settings;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::{Duration, Instant};
use tray::{Menu, MenuAct, Tray};
use ui::{Input, Key};
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use xctx::{Mon, R, X};

const RAISE_MS: u64 = 1500; // same as the Python QTimer interval
const HIDE_POLL_MS: u64 = 50; // see poll_buttons()
const FRAME_MS: u64 = 12; // settings window redraw limit while the mouse moves (~80 fps max)
const HELP: &str = "crosshair-rs-v2 0.2.0 - click-through always-on-top crosshair overlay (X11)\n\nUSAGE: crosshair-rs-v2 [--toggle | --settings | --quit | --help]\n  (no args)   start the overlay (tray icon + global hotkey)\n  --toggle    ask the running instance to show/hide the crosshair\n  --settings  ask the running instance to open the settings window\n  --quit      ask the running instance to exit\nConfig: ~/.config/fullscreen-crosshair-v2/config.json\n";

struct App {
    x: X,
    cfg: Config,
    overlay: Overlay,
    hk: Hotkey,
    tray: Tray,
    menu: Option<Menu>,
    settings: Option<Settings>,
    ctrl: u32,
    scale: f32,
    sin: Input,
    dirty: Option<Instant>,
    release_at: Option<Instant>,
    next_raise: Instant,
    mons: Vec<Mon>,
    comp: bool,        // cached: ARGB visual available AND a compositor is running
    quit: bool,
    frame_pending: bool,
    next_frame: Instant,
    held: u32,         // bit n set = mouse button n currently down (from XInput2 raw events)
    icon_dirty: bool,  // tray colour changed: refresh _NET_WM_ICON once things settle
    poll_at: Option<Instant>, // while hidden: when to double-check the real button state
    xi_ok: bool,              // XInput2 present
    xi_on: bool,              // currently subscribed to raw button events
}

fn main() {
    if let Err(e) = run() {
        eprintln!("crosshair-rs-v2: {e}");
        std::process::exit(1);
    }
}

fn run() -> R<()> {
    let arg = std::env::args().nth(1);
    if matches!(arg.as_deref(), Some("--help" | "-h")) {
        print!("{HELP}");
        return Ok(());
    }
    let x = X::connect()?;
    let owner = x.conn.get_selection_owner(x.at.instance_sel)?.reply()?.owner;
    let cmd = match arg.as_deref() {
        Some("--toggle") => Some(x.at.cmd_toggle),
        Some("--settings") => Some(x.at.cmd_settings),
        Some("--quit") => Some(x.at.net_wm_state), // reused atom id as "quit" marker (see handler)
        Some(o) => return Err(format!("unknown option {o}\n{HELP}").into()),
        None => None,
    };
    if let Some(c) = cmd {
        if owner == 0 {
            return Err("no running instance found".into());
        }
        x.conn.send_event(false, owner, EventMask::NO_EVENT, ClientMessageEvent::new(32, owner, c, [0; 5]))?;
        x.conn.get_input_focus()?.reply()?; // round trip: make sure the server handled it before we exit
        return Ok(());
    }
    if owner != 0 {
        return Err("already running (use --settings / --toggle to control it)".into());
    }

    let ctrl = x.conn.generate_id()?;
    x.conn.create_window(0, ctrl, x.root, -10, -10, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new())?;
    x.conn.set_selection_owner(ctrl, x.at.instance_sel, 0u32)?;
    // MANAGER announcements (a tray appearing later) arrive as root ClientMessages.
    x.conn.change_window_attributes(x.root, &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY))?;

    let cfg = Config::load();
    let cfg_hide = cfg.hide_on_click;
    let mons = x.monitors();
    let comp = x.argb_visual.is_some() && x.compositor_running();
    let overlay = Overlay::new(&x, &cfg, &mons, comp)?;
    let xi_ok = xi_available(&x);
    if xi_ok && cfg.hide_on_click {
        xi_select_buttons(&x, true); // global mouse-button state for "hide while mouse held" (no grab, no polling)
    }
    let mut hk = Hotkey::new(&x)?;
    hk.set(&x, &cfg.hotkey)?;
    if let Some(e) = &hk.error {
        eprintln!("crosshair-rs-v2: {e}");
    }
    let mut tray = Tray::new(&x, cfg.tray_color)?;
    let have_tray = tray.dock(&x)?;
    let scale = settings::ui_scale(&x);
    let mut app = App { x, cfg, overlay, hk, tray, menu: None, settings: None, ctrl, scale, sin: Input::default(), dirty: None, release_at: None,
        next_raise: Instant::now() + Duration::from_millis(RAISE_MS), mons, comp, quit: false,
        frame_pending: false, next_frame: Instant::now(), held: 0, icon_dirty: false, poll_at: None, xi_ok, xi_on: xi_ok && cfg_hide };
    if !have_tray {
        eprintln!("crosshair-rs-v2: no system tray found - opening settings (use the hotkey, or `crosshair-rs-v2 --toggle`)");
        app.open_settings()?;
    }
    app.x.conn.flush()?;
    app.main_loop()
}

/// Is XInput2 (>= 2.0) available?
fn xi_available(x: &X) -> bool {
    let ok = x.conn.xinput_xi_query_version(2, 0).ok().and_then(|c| c.reply().ok()).map_or(false, |r| r.major_version >= 2);
    if !ok {
        eprintln!("crosshair-rs-v2: XInput2 not available - 'hide while mouse held' disabled");
    }
    ok
}

/// Subscribe to / unsubscribe from XInput2 *raw* button press/release on the root window. Raw events
/// are delivered regardless of which window has focus or whether a game grabbed the pointer, cost
/// nothing while idle, and never block or alter input. We only subscribe while the option is on.
fn xi_select_buttons(x: &X, on: bool) {
    let mask = if on { vec![xinput::XIEventMask::RAW_BUTTON_PRESS | xinput::XIEventMask::RAW_BUTTON_RELEASE] } else { vec![] };
    let _ = x.conn.xinput_xi_select_events(x.root, &[xinput::EventMask { deviceid: 1, mask }]); // 1 = XIAllMasterDevices
}

/// Which raw button numbers count for the configured mode (scroll wheel = 4..7 never counts).
fn button_mask(mode: i32) -> u32 {
    match mode {
        0 => 1 << 1,
        1 => 1 << 3,
        _ => !0u32 & !1 & !(0xf << 4),
    }
}

impl App {
    fn main_loop(&mut self) -> R<()> {
        while !self.quit {
            self.x.conn.flush()?;
            while let Some(ev) = self.x.conn.poll_for_event()? {
                self.handle(ev)?;
                if self.quit {
                    break;
                }
            }
            self.x.conn.flush()?;
            let now = Instant::now();
            // Mouse motion over the settings window only marks a redraw as pending; we then draw ONCE per
            // batch of events (and at most every FRAME_MS). Before, every single motion event ran a full
            // layout + upload, so a busy game starved us and the UI replayed each hovered button late.
            if self.frame_pending && now >= self.next_frame {
                self.settings_frame(false)?;
                self.x.conn.flush()?;
            }
            if self.poll_at.map_or(false, |t| now >= t) {
                self.poll_buttons()?;
            }
            if now >= self.next_raise {
                self.next_raise = now + Duration::from_millis(RAISE_MS);
                self.tick()?;
            }
            if let Some(t) = self.release_at {
                if now >= t {
                    self.release_at = None;
                    self.hk.held = false;
                }
            }
            if let Some(t) = self.dirty {
                if now >= t {
                    self.dirty = None;
                    self.cfg.save();
                    if self.icon_dirty {
                        self.icon_dirty = false;
                        self.refresh_icons()?;
                    }
                }
            }
            // Requests with replies made above (tick, save, ...) may have queued events inside
            // x11rb; poll(2) on the socket would not wake for those, so drain before sleeping.
            if let Some(ev) = self.x.conn.poll_for_event()? {
                self.handle(ev)?;
                continue;
            }
            let mut next = self.next_raise;
            for t in [self.release_at, self.dirty].into_iter().flatten() {
                next = next.min(t);
            }
            if self.frame_pending {
                next = next.min(self.next_frame);
            }
            if let Some(t) = self.poll_at {
                next = next.min(t);
            }
            let ms = next.saturating_duration_since(Instant::now()).as_millis().min(i32::MAX as u128) as i32;
            // SAFETY: the fd belongs to the live connection owned by `self.x`.
            let fd = unsafe { BorrowedFd::borrow_raw(self.x.conn.stream().as_raw_fd()) };
            let mut fds = [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN)];
            let _ = rustix::event::poll(&mut fds, ms.max(1));
        }
        if self.dirty.is_some() {
            self.cfg.save();
        }
        Ok(())
    }

    /// The Python QTimer(1500): raise_() while visible (plus follow compositor/monitor changes).
    /// This is also the only place monitors / compositor state are queried (cached for everything else).
    fn tick(&mut self) -> R<()> {
        let mons = self.x.monitors();
        let comp = self.x.argb_visual.is_some() && self.x.compositor_running();
        let changed = mons != self.mons || comp != self.comp;
        self.mons = mons;
        self.comp = comp;
        if !self.cfg.visible {
            return Ok(());
        }
        if changed {
            self.overlay.apply(&self.x, &self.cfg, &self.mons, self.comp)?;
        } else {
            self.overlay.raise(&self.x)?;
        }
        Ok(())
    }

    /// Hide the crosshair while the configured mouse button(s) are down.
    fn sync_hide(&mut self) -> R<()> {
        // (un)subscribe to raw button events together with the setting
        let need = self.xi_ok && self.cfg.hide_on_click;
        if need != self.xi_on {
            xi_select_buttons(&self.x, need);
            self.xi_on = need;
            self.held = 0;
        }
        let want = self.cfg.hide_on_click && self.held & button_mask(self.cfg.hide_button) != 0;
        self.overlay.set_hidden(&self.x, want)?;
        if self.overlay.hidden {
            if self.poll_at.is_none() {
                self.poll_at = Some(Instant::now() + Duration::from_millis(HIDE_POLL_MS));
            }
        } else {
            self.poll_at = None;
        }
        Ok(())
    }

    /// Safety net, only while the crosshair is hidden: if another program holds a pointer grab (some
    /// games, menus) the raw "button released" event can be delayed, so ask the server for the real
    /// button state every HIDE_POLL_MS and never leave the crosshair stuck hidden.
    fn poll_buttons(&mut self) -> R<()> {
        self.poll_at = None;
        if !self.overlay.hidden {
            return Ok(());
        }
        let m = u16::from(self.x.conn.query_pointer(self.x.root)?.reply()?.mask);
        let real = ((m >> 8) & 1) as u32 * (1 << 1) | ((m >> 9) & 1) as u32 * (1 << 2) | ((m >> 10) & 1) as u32 * (1 << 3);
        if real & 0xe == 0 {
            self.held = 0;
        }
        self.sync_hide() // re-arms poll_at while still hidden
    }

    fn refresh_icons(&mut self) -> R<()> {
        if let Some(w) = self.tray.win {
            self.x.set_icon(w, self.cfg.tray_color)?;
        }
        if let Some(s) = &self.settings {
            self.x.set_icon(s.win, self.cfg.tray_color)?;
        }
        Ok(())
    }

    fn mark_dirty(&mut self) {
        self.dirty = Some(Instant::now() + Duration::from_millis(300));
    }

    fn apply(&mut self) -> R<()> {
        self.overlay.apply(&self.x, &self.cfg, &self.mons, self.comp)?;
        self.sync_hide()?;
        self.mark_dirty();
        Ok(())
    }

    fn toggle(&mut self) -> R<()> {
        self.cfg.visible = !self.cfg.visible;
        self.overlay.apply(&self.x, &self.cfg, &self.mons, self.comp)?;
        self.cfg.save();
        self.dirty = None;
        Ok(())
    }

    fn open_settings(&mut self) -> R<()> {
        if let Some(s) = &self.settings {
            self.x.conn.configure_window(s.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
            self.x.conn.set_input_focus(InputFocus::POINTER_ROOT, s.win, 0u32)?;
            return Ok(());
        }
        let s = Settings::open(&self.x, &self.cfg)?;
        self.settings = Some(s);
        self.settings_frame(false)?;
        Ok(())
    }

    fn close_settings(&mut self) -> R<()> {
        if let Some(s) = self.settings.take() {
            if s.capturing {
                self.hk.set(&self.x, &self.cfg.hotkey.clone())?;
            }
            s.close(&self.x);
        }
        Ok(())
    }

    fn settings_frame(&mut self, _force: bool) -> R<()> {
        let Some(mut s) = self.settings.take() else { return Ok(()) };
        self.frame_pending = false;
        self.next_frame = Instant::now() + Duration::from_millis(FRAME_MS);
        let out = s.frame(&self.x, &mut self.cfg, self.sin, &self.mons)?;
        self.sin.pressed = false;
        self.sin.released = false;
        self.sin.wheel = 0;
        if out.reset {
            let keep = (self.cfg.visible, self.cfg.dark_mode, self.cfg.hotkey.clone());
            self.cfg = Config { visible: keep.0, dark_mode: keep.1, hotkey: keep.2, ..Config::default() };
            self.apply()?;
            s.frame(&self.x, &mut self.cfg, self.sin, &self.mons)?;
        } else if out.changed {
            self.apply()?;
        }
        if self.tray.color != self.cfg.tray_color {
            self.tray.set_color(&self.x, self.cfg.tray_color)?; // instant; window icons follow when idle
            self.icon_dirty = true;
            self.mark_dirty();
        }
        if out.toggle_capture {
            if s.capturing {
                s.capturing = false;
                self.hk.set(&self.x, &self.cfg.hotkey.clone())?;
            } else {
                s.capturing = true;
                s.status = "Hold modifiers and press the key you want".into();
                self.hk.ungrab(&self.x); // so the current combo can be re-entered
            }
            s.frame(&self.x, &mut self.cfg, self.sin, &self.mons)?;
        }
        if out.close {
            if s.capturing {
                self.hk.set(&self.x, &self.cfg.hotkey.clone())?;
            }
            s.close(&self.x);
            return Ok(());
        }
        self.settings = Some(s);
        Ok(())
    }

    fn capture_key(&mut self, keycode: u8, state: u16) -> R<()> {
        let ks = self.hk.keymap.sym(keycode);
        if (0xffe1..=0xffee).contains(&ks) || (0xfe01..=0xfe13).contains(&ks) || ks == 0 {
            return Ok(()); // modifier alone
        }
        let Some(s) = self.settings.as_mut() else { return Ok(()) };
        s.capturing = false;
        if ks == 0xff1b {
            s.status = "Hotkey unchanged".into();
        } else if let Some(spec) = hotkey::format_spec(state & MOD_MASKS, ks) {
            self.cfg.hotkey = spec.clone();
            self.cfg.save();
            s.status = format!("Hotkey set to {spec}");
        } else {
            s.status = "That key isn't supported as a hotkey".into();
        }
        let spec = self.cfg.hotkey.clone();
        self.hk.set(&self.x, &spec)?;
        if let Some(e) = self.hk.error.clone() {
            self.settings.as_mut().unwrap().status = e;
        }
        self.settings_frame(true)
    }

    fn handle(&mut self, ev: Event) -> R<()> {
        let sw = self.settings.as_ref().map(|s| s.win);
        let tw = self.tray.win;
        let mw = self.menu.as_ref().map(|m| m.win);
        match ev {
            Event::Expose(e) if e.window == self.overlay.win => self.overlay.paint(&self.x)?,
            Event::Expose(e) if Some(e.window) == sw => {
                if e.count == 0 {
                    if let Some(s) = self.settings.as_mut() {
                        s.invalidate(); // the server dropped our pixels: upload the full window again
                    }
                    self.settings_frame(true)?
                }
            }
            Event::Expose(e) if Some(e.window) == tw => self.tray.draw(&self.x)?,
            Event::Expose(e) if Some(e.window) == mw && e.count == 0 => self.menu.as_mut().unwrap().draw(&self.x)?,

            // ---- global hotkey (XGrabKey events are delivered relative to the root) ----
            Event::KeyPress(e) if e.event == self.x.root => {
                if self.hk.matches(e.detail, e.state.into()) {
                    self.release_at = None;
                    if !self.hk.held {
                        self.hk.held = true;
                        self.toggle()?;
                    }
                }
            }
            Event::KeyRelease(e) if e.event == self.x.root => {
                if e.detail == self.hk.keycode() {
                    self.release_at = Some(Instant::now() + Duration::from_millis(20));
                }
            }
            Event::MappingNotify(_) => {
                let spec = self.cfg.hotkey.clone();
                if self.settings.as_ref().map_or(true, |s| !s.capturing) {
                    self.hk.set(&self.x, &spec)?;
                }
            }

            // ---- settings window ----
            Event::KeyPress(e) if Some(e.event) == sw => {
                if self.settings.as_ref().map_or(false, |s| s.capturing) {
                    self.capture_key(e.detail, e.state.into())?;
                } else {
                    // keys for the hex colour fields
                    let ks = self.hk.keymap.sym(e.detail);
                    let st = u16::from(e.state);
                    let (shift, other) = (st & 0x1 != 0, st & (0x4 | 0x8 | 0x40) != 0);
                    let key = match ks {
                        0xff08 => Some(Key::Backspace),
                        0xff0d | 0xff8d => Some(Key::Enter),
                        0xff1b => Some(Key::Escape),
                        0x61..=0x66 if !other => Some(Key::Char(ks as u8 as char)), // a-f
                        0x30..=0x39 if !other && !shift => Some(Key::Char(ks as u8 as char)), // 0-9 (shift+3 is '#', ignored)
                        _ => None,
                    };
                    if let (Some(k), Some(s)) = (key, self.settings.as_mut()) {
                        s.ui.keys.push(k);
                        self.settings_frame(false)?;
                    }
                }
            }
            Event::ButtonPress(e) if Some(e.event) == sw => {
                self.sin.mx = e.event_x as i32;
                self.sin.my = e.event_y as i32;
                match e.detail {
                    1 => {
                        self.sin.down = true;
                        self.sin.pressed = true;
                    }
                    4 => self.sin.wheel = 1,
                    5 => self.sin.wheel = -1,
                    _ => {}
                }
                self.settings_frame(false)?;
            }
            Event::ButtonRelease(e) if Some(e.event) == sw => {
                self.sin.mx = e.event_x as i32;
                self.sin.my = e.event_y as i32;
                if e.detail == 1 {
                    self.sin.down = false;
                    self.sin.released = true;
                    self.settings_frame(false)?;
                }
            }
            Event::MotionNotify(e) if Some(e.event) == sw => {
                // only remember the latest position; the main loop draws once per batch (see FRAME_MS)
                self.sin.mx = e.event_x as i32;
                self.sin.my = e.event_y as i32;
                self.frame_pending = true;
            }

            // ---- global mouse buttons (XInput2 raw events) -> hide-while-held ----
            Event::XinputRawButtonPress(e) => {
                if e.detail < 32 {
                    self.held |= 1 << e.detail;
                    self.sync_hide()?;
                }
            }
            Event::XinputRawButtonRelease(e) => {
                if e.detail < 32 {
                    self.held &= !(1 << e.detail);
                    self.sync_hide()?;
                }
            }
            Event::ClientMessage(e) if Some(e.window) == sw && e.type_ == self.x.at.wm_protocols => {
                self.close_settings()?;
            }

            // ---- tray icon ----
            Event::ButtonPress(e) if Some(e.event) == tw => match e.detail {
                1 => self.toggle()?,
                3 => {
                    self.close_menu();
                    self.menu = Menu::open(&self.x, self.cfg.dark_mode, self.scale, e.root_x as i32, e.root_y as i32, self.cfg.visible)?;
                }
                _ => {}
            },
            Event::ConfigureNotify(e) if Some(e.window) == tw => {
                self.tray.size = (e.width.max(1), e.height.max(1));
                self.tray.draw(&self.x)?;
            }
            Event::DestroyNotify(e) if Some(e.window) == tw => self.tray.win = None,

            // ---- tray menu ----
            Event::MotionNotify(e) if Some(e.event) == mw => self.menu.as_mut().unwrap().motion(&self.x, e.event_x as i32, e.event_y as i32)?,
            Event::ButtonPress(e) | Event::ButtonRelease(e) if Some(e.event) == mw => {
                let release = e.response_type & 0x7f == 5;
                let r = self.menu.as_ref().unwrap().click(e.event_x as i32, e.event_y as i32, release);
                if let Some(act) = r {
                    self.close_menu();
                    match act {
                        Some(MenuAct::Toggle) => self.toggle()?,
                        Some(MenuAct::Settings) => self.open_settings()?,
                        Some(MenuAct::Quit) => self.quit = true,
                        None => {}
                    }
                }
            }
            Event::KeyPress(e) if Some(e.event) == mw => {
                self.close_menu(); // any key (Esc included) dismisses the menu
            }

            // ---- control window / MANAGER ----
            Event::ClientMessage(e) if e.window == self.ctrl => {
                if e.type_ == self.x.at.cmd_toggle {
                    self.toggle()?;
                } else if e.type_ == self.x.at.cmd_settings {
                    self.open_settings()?;
                } else if e.type_ == self.x.at.net_wm_state {
                    self.quit = true;
                }
            }
            Event::ClientMessage(e) if e.window == self.x.root && e.type_ == self.x.at.manager => {
                if e.data.as_data32()[1] == self.x.tray_atom {
                    self.tray.dock(&self.x)?;
                }
            }
            Event::SelectionClear(e) if e.owner == self.ctrl => self.quit = true,
            Event::Error(e) => eprintln!("X error ignored: {e:?}"),
            _ => {}
        }
        Ok(())
    }

    fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            m.close(&self.x);
        }
    }
}
