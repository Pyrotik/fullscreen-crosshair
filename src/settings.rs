//! Settings window (a normal, WM-managed X11 window drawn with ui.rs).
use crate::config::{Config, STYLES};
use crate::render;
use crate::ui::{Input, Ui, DARK, LIGHT};
use crate::xctx::{Mon, R, X};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

pub const W: i32 = 440;
pub const H: i32 = 712;
/// y of the first footer line (below the 18 setting rows of 30px starting at y=106)
const FOOT: i32 = 106 + 18 * 30;

#[derive(Default)]
pub struct Outcome {
    pub changed: bool,
    pub toggle_capture: bool,
    pub reset: bool,
    pub close: bool,
    pub tray_changed: bool,
}

pub struct Settings {
    pub win: u32,
    gc: u32,
    pub ui: Ui,
    pub capturing: bool,
    pub status: String,
    /// last pixels sent to the server: only the rows that differ are uploaded again
    prev: Vec<u32>,
    /// rendered crosshair preview, rebuilt only when the config actually changed
    preview: Option<(Config, i32, Vec<u32>)>,
}

pub fn ui_scale(x: &X) -> f32 {
    if let Some(v) = std::env::var("CROSSHAIR_UI_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
        return v.clamp(0.75, 4.0);
    }
    // Xft.dpi from the X resource database
    if let Ok(r) = x.conn.get_property(false, x.root, x.at.resource_manager, AtomEnum::STRING, 0, 65536).map(|c| c.reply()) {
        if let Ok(r) = r {
            let t = String::from_utf8_lossy(&r.value).to_string();
            for l in t.lines() {
                if let Some(v) = l.strip_prefix("Xft.dpi:") {
                    if let Ok(d) = v.trim().parse::<f32>() {
                        return ((d / 96.0) * 4.0).round().max(3.0).min(16.0) / 4.0;
                    }
                }
            }
        }
    }
    1.0
}

impl Settings {
    pub fn open(x: &X, cfg: &Config) -> R<Settings> {
        let c = &x.conn;
        let ui = Ui::new(ui_scale(x), if cfg.dark_mode { DARK } else { LIGHT });
        let (pw, ph) = (ui.px(W) as u16, ui.px(H) as u16);
        let win = c.generate_id()?;
        let gc = c.generate_id()?;
        let (mx, my, mw, mh) = x.monitors()[0];
        let aux = CreateWindowAux::new().background_pixel(x.black).event_mask(
            EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION
                | EventMask::BUTTON_MOTION | EventMask::KEY_PRESS | EventMask::STRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE,
        );
        c.create_window(x.root_depth, win, x.root, (mx + (mw as i32 - pw as i32) / 2) as i16, (my + (mh as i32 - ph as i32) / 2) as i16, pw, ph, 0, WindowClass::INPUT_OUTPUT, x.root_visual, &aux)?;
        c.create_gc(gc, win, &CreateGCAux::new())?;
        x.set_title(win, "Crosshair Settings")?;
        x.set_icon(win, cfg.tray_color)?;
        c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"crosshair-rs-v2\0Crosshair-rs-v2\0")?;
        c.change_property32(PropMode::REPLACE, win, x.at.wm_protocols, AtomEnum::ATOM, &[x.at.wm_delete_window])?;
        let (w, h) = (pw as u32, ph as u32);
        // WM_NORMAL_HINTS: PMinSize|PMaxSize => fixed size
        c.change_property32(PropMode::REPLACE, win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS,
            &[48, 0, 0, 0, 0, w, h, w, h, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        c.map_window(win)?;
        c.flush()?;
        Ok(Settings { win, gc, ui, capturing: false, status: String::new(), prev: Vec::new(), preview: None })
    }

    pub fn close(&self, x: &X) {
        let _ = x.conn.destroy_window(self.win);
        let _ = x.conn.free_gc(self.gc);
    }

    /// The server lost our pixels (Expose): the next present must upload everything.
    pub fn invalidate(&mut self) {
        self.prev.clear();
    }

    /// Upload only the band of rows that changed since the last upload (a hover highlight is a few
    /// rows, not the whole 440x712 window).
    pub fn present(&mut self, x: &X) -> R<()> {
        let (w, h) = (self.ui.cv.w as usize, self.ui.cv.h as usize);
        let buf = &self.ui.cv.buf;
        let (y0, y1) = if self.prev.len() == buf.len() {
            let row = |y: usize| y * w..(y + 1) * w;
            let first = (0..h).find(|&y| buf[row(y)] != self.prev[row(y)]);
            match first {
                None => return Ok(()), // nothing changed at all
                Some(f) => {
                    let last = (f..h).rev().find(|&y| buf[row(y)] != self.prev[row(y)]).unwrap_or(f);
                    (f, last + 1)
                }
            }
        } else {
            self.prev = vec![0; buf.len()];
            (0, h)
        };
        x.put_rows(self.win, self.gc, x.root_depth, w as u32, y0, y1, buf)?;
        self.prev[y0 * w..y1 * w].copy_from_slice(&buf[y0 * w..y1 * w]);
        x.conn.flush()?;
        Ok(())
    }

    /// Run one immediate-mode frame with the given input and upload it.
    pub fn frame(&mut self, x: &X, cfg: &mut Config, inp: Input, mons: &[Mon]) -> R<Outcome> {
        let mut out = self.layout(cfg, inp, mons);
        if out.changed || out.toggle_capture || out.reset {
            // redraw once more so the picture reflects the new state
            let mut idle = inp;
            idle.pressed = false;
            idle.released = false;
            idle.wheel = 0;
            let o2 = self.layout(cfg, idle, mons);
            out.changed |= o2.changed;
            out.tray_changed |= o2.tray_changed;
        }
        self.ui.keys.clear();
        self.present(x)?;
        Ok(out)
    }

    fn layout(&mut self, cfg: &mut Config, inp: Input, mons: &[Mon]) -> Outcome {
        let ui = &mut self.ui;
        ui.th = if cfg.dark_mode { DARK } else { LIGHT };
        ui.inp = inp;
        ui.begin(W, H);
        let mut o = Outcome::default();

        // preview (real pixels, centred)
        let th = ui.th;
        ui.frame(12, 10, 416, 84, 0x505860, th.border);
        if self.preview.as_ref().map_or(true, |(c, _, _)| c != cfg) {
            let (n, px) = render::render(cfg);
            self.preview = Some((cfg.clone(), n, px));
        }
        let (_, n, px) = self.preview.as_ref().unwrap();
        let n = *n;
        let (bx0, by0) = (ui.px(13), ui.px(11));
        let (bw, bh) = (ui.px(414), ui.px(82));
        let (ox, oy) = (bx0 + (bw - n) / 2, by0 + (bh - n) / 2);
        for yy in 0..n {
            let dy = oy + yy;
            if dy < by0 || dy >= by0 + bh {
                continue;
            }
            for xx in 0..n {
                let dx = ox + xx;
                if dx < bx0 || dx >= bx0 + bw {
                    continue;
                }
                let p = px[(yy * n + xx) as usize];
                let a = p >> 24;
                if a == 0 {
                    continue;
                }
                let d = ui.cv.buf[(dy * ui.cv.w + dx) as usize];
                let m = |s: u32| (((p >> s) & 255) + ((d >> s) & 255) * (255 - a) / 255).min(255);
                ui.cv.buf[(dy * ui.cv.w + dx) as usize] = (m(16) << 16) | (m(8) << 8) | m(0);
            }
        }

        let mut row = 0;
        let mut cy = || {
            let v = 106 + row * 30 + 15;
            row += 1;
            v
        };
        let mut ch = false;

        let y = cy();
        ui.label(12, y, "Style");
        let bw = 74;
        for (i, s) in STYLES.iter().enumerate() {
            if ui.button(124 + i as i32 * (bw + 2), y - 11, bw, 22, s, cfg.style == *s) {
                cfg.style = s.to_string();
                ch = true;
            }
        }
        let y = cy();
        ch |= ui.color_row(y, "Color", &mut cfg.color);
        let y = cy();
        ch |= ui.stepper(y, "Size", &mut cfg.size, 1, 150);
        let y = cy();
        ch |= ui.stepper(y, "Thickness", &mut cfg.thickness, 1, 30);
        let y = cy();
        ch |= ui.stepper(y, "Gap", &mut cfg.gap, 0, 100);
        let y = cy();
        ch |= ui.checkbox(12, y, "Center dot", &mut cfg.center_dot);
        let y = cy();
        ch |= ui.stepper(y, "Dot size", &mut cfg.dot_size, 1, 30);
        let y = cy();
        ch |= ui.checkbox(12, y, "Outline", &mut cfg.outline);
        let y = cy();
        ch |= ui.color_row(y, "Outline color", &mut cfg.outline_color);
        let y = cy();
        ch |= ui.stepper(y, "Outline width", &mut cfg.outline_thickness, 1, 10);
        let y = cy();
        ch |= ui.stepper(y, "Opacity", &mut cfg.opacity, 10, 100);

        let y = cy();
        ui.label(12, y, "Monitor");
        let idx = (cfg.screen.max(0) as usize).min(mons.len() - 1);
        let t = format!("Screen {}  ({}x{})  \u{2022} click to switch", idx + 1, mons[idx].2, mons[idx].3);
        if ui.button(124, y - 11, 302, 22, &t, false) {
            cfg.screen = ((idx + 1) % mons.len()) as i32;
            ch = true;
        }
        let y = cy();
        ch |= ui.stepper(y, "Offset X", &mut cfg.offset_x, -1000, 1000);
        let y = cy();
        ch |= ui.stepper(y, "Offset Y", &mut cfg.offset_y, -1000, 1000);
        let y = cy();
        ch |= ui.checkbox(12, y, "Dark mode", &mut cfg.dark_mode);

        let y = cy();
        let before = cfg.tray_color;
        ch |= ui.color_row(y, "Tray icon color", &mut cfg.tray_color);
        o.tray_changed = cfg.tray_color != before;

        let y = cy();
        ch |= ui.checkbox(12, y, "Hide while mouse held", &mut cfg.hide_on_click);
        let which = ["Left button", "Right button", "Any button"][cfg.hide_button.clamp(0, 2) as usize];
        if ui.button(250, y - 11, 176, 22, which, false) {
            cfg.hide_button = (cfg.hide_button + 1) % 3;
            ch = true;
        }

        let y = cy();
        ui.label(12, y, "Hotkey");
        let t = if self.capturing { "Press a key combo\u{2026} (Esc = cancel)".to_string() } else { cfg.hotkey.clone() };
        if ui.button(124, y - 11, 302, 22, &t, self.capturing) {
            o.toggle_capture = true;
        }
        let dis = ui.th.disabled;
        let msg = if self.status.is_empty() { "Global hotkey toggles show/hide  \u{2022} click the field to change it".to_string() } else { self.status.clone() };
        ui.text(12, FOOT + 12, &msg, dis);

        if ui.button(12, FOOT + 28, 130, 26, "Reset to defaults", false) {
            o.reset = true;
        }
        if ui.button(298, FOOT + 28, 130, 26, "Close", false) {
            o.close = true;
        }
        o.changed = ch;
        o
    }
}
