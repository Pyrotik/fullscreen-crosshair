//! System tray: XEmbed (_NET_SYSTEM_TRAY) icon + a small popup menu.
//! Left click = toggle show/hide, right click = menu (Show / Hide, Settings..., Quit).
use crate::ui::{Ui, DARK, LIGHT};
use crate::xctx::{R, X};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

pub struct Tray {
    pub win: Option<u32>,
    gc: u32,
    cmap: Option<u32>,
    argb: bool,
    pub size: (u16, u16),
    pub color: u32,
}

impl Tray {
    pub fn new(x: &X, color: u32) -> R<Tray> {
        Ok(Tray { win: None, gc: x.conn.generate_id()?, cmap: None, argb: false, size: (24, 24), color })
    }

    /// Change the glyph colour and repaint (cheap: one tiny image / a few rectangles).
    pub fn set_color(&mut self, x: &X, color: u32) -> R<()> {
        self.color = color & 0xffffff;
        if self.win.is_some() {
            if !self.argb {
                x.conn.change_gc(self.gc, &ChangeGCAux::new().foreground(self.color))?;
            }
            self.draw(x)?;
        }
        Ok(())
    }

    /// Ask the tray manager to dock a fresh icon window. Returns false when no tray exists.
    pub fn dock(&mut self, x: &X) -> R<bool> {
        let mgr = x.conn.get_selection_owner(x.tray_atom)?.reply()?.owner;
        if mgr == 0 {
            return Ok(false);
        }
        if let Some(w) = self.win.take() {
            let _ = x.conn.destroy_window(w);
            let _ = x.conn.free_gc(self.gc);
            self.gc = x.conn.generate_id()?;
        }
        if let Some(cm) = self.cmap.take() {
            let _ = x.conn.free_colormap(cm);
        }
        let w = x.conn.generate_id()?;
        // _NET_SYSTEM_TRAY_VISUAL (XEmbed tray spec): with a compositor, XFCE/KDE/etc. publish a 32-bit
        // ARGB visual and expect icons to use it so they blend with the panel; otherwise use the
        // root visual with a parent-relative background (the tray's own background shows through).
        let tv = x.conn.get_property(false, mgr, x.at.tray_visual, AtomEnum::VISUALID, 0, 1)?.reply().ok()
            .and_then(|r| r.value32().and_then(|mut it| it.next()))
            .filter(|v| *v != 0);
        let argb_vis = tv.filter(|v| x.visual_depth(*v) == Some(32));
        self.argb = argb_vis.is_some();
        let (depth, visual, aux) = if let Some(v) = argb_vis {
            let cm = x.conn.generate_id()?;
            x.conn.create_colormap(ColormapAlloc::NONE, cm, x.root, v)?;
            self.cmap = Some(cm);
            (32u8, v, CreateWindowAux::new().background_pixel(0).border_pixel(0).colormap(cm)
                .event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::STRUCTURE_NOTIFY))
        } else {
            (x.root_depth, x.root_visual, CreateWindowAux::new().background_pixmap(BackPixmap::PARENT_RELATIVE)
                .event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::STRUCTURE_NOTIFY))
        };
        x.conn.create_window(depth, w, x.root, 0, 0, 24, 24, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?;
        let fg = if self.argb { 0xff000000 | self.color } else { self.color };
        x.conn.create_gc(self.gc, w, &CreateGCAux::new().foreground(fg))?;
        x.set_title(w, "Crosshair Overlay")?;
        x.set_min_size(w, 24, 24)?; // XFCE hides icons that don't request a size (looks 1x1 = "invisible")
        x.conn.change_property8(PropMode::REPLACE, w, AtomEnum::WM_CLASS, AtomEnum::STRING, b"crosshair-rs-v2\0Crosshair-rs-v2\0")?;
        x.set_icon(w, self.color)?;
        x.conn.change_property32(PropMode::REPLACE, w, x.at.xembed_info, x.at.xembed_info, &[0, 1])?;
        let ev = ClientMessageEvent::new(32, mgr, x.at.tray_opcode, [0, 0, w, 0, 0]);
        x.conn.send_event(false, mgr, EventMask::STRUCTURE_NOTIFY, ev)?;
        self.win = Some(w);
        self.size = (24, 24);
        x.conn.flush()?;
        Ok(true)
    }

    pub fn draw(&self, x: &X) -> R<()> {
        let Some(w) = self.win else { return Ok(()) };
        let (tw, th) = (self.size.0 as i32, self.size.1 as i32);
        let s = tw.min(th);
        let (ox, oy) = ((tw - s) / 2, (th - s) / 2);
        if self.argb {
            // Smooth (anti-aliased) glyph on a transparent 32-bit window, like the original.
            let g = crate::xctx::glyph_aa(s, true, self.color);
            let mut buf = vec![0u32; (tw * th) as usize];
            for yy in 0..s {
                for xx in 0..s {
                    buf[((oy + yy) * tw + ox + xx) as usize] = g[(yy * s + xx) as usize];
                }
            }
            x.put_pixels(w, self.gc, 32, tw as u32, th as u32, &buf)?;
        } else {
            x.conn.clear_area(false, w, 0, 0, 0, 0)?;
            let rects: Vec<Rectangle> = crate::xctx::glyph_rects(s).iter()
                .map(|&(x0, y0, w, h)| Rectangle { x: (ox + x0) as i16, y: (oy + y0) as i16, width: w as u16, height: h as u16 })
                .collect();
            x.conn.poly_fill_rectangle(w, self.gc, &rects)?;
        }
        x.conn.flush()?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum MenuAct {
    Toggle,
    Settings,
    Quit,
}

pub struct Menu {
    pub win: u32,
    gc: u32,
    ui: Ui,
    items: Vec<(String, MenuAct)>,
    hover: Option<usize>,
    w: i32,
}

const ITEM_H: i32 = 26;

impl Menu {
    pub fn open(x: &X, dark: bool, scale: f32, px: i32, py: i32, visible: bool) -> R<Option<Menu>> {
        let items = vec![
            (if visible { "Hide crosshair" } else { "Show crosshair" }.to_string(), MenuAct::Toggle),
            ("Settings\u{2026}".to_string(), MenuAct::Settings),
            ("Quit".to_string(), MenuAct::Quit),
        ];
        let ui = Ui::new(scale, if dark { DARK } else { LIGHT });
        let (w, h) = (180, ITEM_H * items.len() as i32 + 8);
        let (pw, ph) = (ui.px(w), ui.px(h));
        let mut mx = px.min(x.root_w as i32 - pw).max(0);
        let mut my = if py > x.root_h as i32 / 2 { py - ph } else { py };
        my = my.clamp(0, (x.root_h as i32 - ph).max(0));
        mx = mx.max(0);
        let win = x.conn.generate_id()?;
        let gc = x.conn.generate_id()?;
        let mask = EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::KEY_PRESS;
        x.conn.create_window(x.root_depth, win, x.root, mx as i16, my as i16, pw as u16, ph as u16, 0, WindowClass::INPUT_OUTPUT, x.root_visual,
            &CreateWindowAux::new().override_redirect(1).background_pixel(x.black).event_mask(mask))?;
        x.conn.create_gc(gc, win, &CreateGCAux::new())?;
        x.set_title(win, "Crosshair menu")?;
        x.conn.map_window(win)?;
        let g = x.conn.grab_pointer(true, win, EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION, GrabMode::ASYNC, GrabMode::ASYNC, 0u32, 0u32, 0u32)?.reply()?;
        if g.status != GrabStatus::SUCCESS {
            x.conn.destroy_window(win)?;
            x.conn.flush()?;
            return Ok(None);
        }
        let _ = x.conn.grab_keyboard(true, win, 0u32, GrabMode::ASYNC, GrabMode::ASYNC)?.reply();
        let mut m = Menu { win, gc, ui, items, hover: None, w };
        m.draw(x)?;
        Ok(Some(m))
    }

    pub fn draw(&mut self, x: &X) -> R<()> {
        let th = self.ui.th;
        self.ui.begin(self.w, ITEM_H * self.items.len() as i32 + 8);
        let (w, h) = (self.w, ITEM_H * self.items.len() as i32 + 8);
        self.ui.frame(0, 0, w, h, th.bg, th.border);
        for (i, (s, _)) in self.items.clone().iter().enumerate() {
            let y = 4 + i as i32 * ITEM_H;
            if self.hover == Some(i) {
                self.ui.rect(2, y, w - 4, ITEM_H, th.accent);
                self.ui.text(14, y + ITEM_H / 2, s, 0xffffff);
            } else {
                self.ui.text(14, y + ITEM_H / 2, s, th.text);
            }
        }
        x.put_pixels(self.win, self.gc, x.root_depth, self.ui.cv.w as u32, self.ui.cv.h as u32, &self.ui.cv.buf)?;
        x.conn.flush()?;
        Ok(())
    }

    fn item_at(&self, ex: i32, ey: i32) -> Option<usize> {
        let (a, b) = (self.ui.px(4), self.ui.px(ITEM_H));
        if ex < 0 || ex >= self.ui.cv.w || ey < a {
            return None;
        }
        let i = ((ey - a) / b) as usize;
        if i < self.items.len() { Some(i) } else { None }
    }

    pub fn motion(&mut self, x: &X, ex: i32, ey: i32) -> R<()> {
        let h = self.item_at(ex, ey);
        if h != self.hover {
            self.hover = h;
            self.draw(x)?;
        }
        Ok(())
    }

    /// Button release / press: Some(Some(act)) = activate, Some(None) = dismiss, None = keep open.
    pub fn click(&self, ex: i32, ey: i32, release: bool) -> Option<Option<MenuAct>> {
        let inside = ex >= 0 && ey >= 0 && ex < self.ui.cv.w && ey < self.ui.cv.h;
        if !inside {
            return if release { None } else { Some(None) };
        }
        if release { self.item_at(ex, ey).map(|i| Some(self.items[i].1)) } else { None }
    }

    pub fn close(&self, x: &X) {
        let _ = x.conn.ungrab_pointer(0u32);
        let _ = x.conn.ungrab_keyboard(0u32);
        let _ = x.conn.destroy_window(self.win);
        let _ = x.conn.free_gc(self.gc);
        let _ = x.conn.flush();
    }
}

