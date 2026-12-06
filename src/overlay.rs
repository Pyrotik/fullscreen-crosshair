//! The crosshair overlay window. See README for the Qt-flag -> X11 mapping.
use crate::config::Config;
use crate::render;
use crate::xctx::{Mon, R, X};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

pub struct Overlay {
    pub win: u32,
    gc: u32,
    cmap: Option<u32>,
    pub argb: bool,
    side: i32,
    pix: Vec<u32>,
    pub mapped: bool,
    /// Bounding-shape rectangles used in the non-compositor (shaped) mode.
    rects: Vec<Rectangle>,
    /// Temporarily invisible (hide-while-mouse-held). Done by emptying the bounding shape, which is
    /// one tiny request and keeps the window mapped and painted, so showing it again is instant.
    pub hidden: bool,
}

impl Overlay {
    pub fn new(x: &X, cfg: &Config, mons: &[Mon], comp: bool) -> R<Overlay> {
        let mut o = Overlay::create(x, comp, render::side(cfg))?;
        o.apply(x, cfg, mons, comp)?;
        Ok(o)
    }

    fn create(x: &X, argb: bool, side: i32) -> R<Overlay> {
        let c = &x.conn;
        let win = c.generate_id()?;
        let gc = c.generate_id()?;
        let mut cmap = None;
        // override_redirect == Qt::X11BypassWindowManagerHint
        let mut aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixmap(x11rb::NONE)
            .border_pixel(0)
            .event_mask(EventMask::EXPOSURE);
        let (depth, visual) = if argb {
            // 32-bit TrueColor visual == Qt::WA_TranslucentBackground
            let cm = c.generate_id()?;
            let v = x.argb_visual.unwrap();
            c.create_colormap(ColormapAlloc::NONE, cm, x.root, v)?;
            cmap = Some(cm);
            aux = aux.colormap(cm);
            (32u8, v)
        } else {
            (x.root_depth, x.root_visual)
        };
        c.create_window(depth, win, x.root, 0, 0, side as u16, side as u16, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?;
        c.create_gc(gc, win, &CreateGCAux::new())?;

        // Qt::WindowTransparentForInput == empty ShapeInput region: every click falls through.
        c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])?;

        // Properties Qt sets for WindowStaysOnTop | Tool | WindowDoesNotAcceptFocus.
        c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"crosshair-rs-v2\0Crosshair-rs-v2\0")?;
        x.set_title(win, "Crosshair Overlay")?;
        c.change_property32(PropMode::REPLACE, win, x.at.net_wm_state, AtomEnum::ATOM,
            &[x.at.net_wm_state_above, x.at.net_wm_state_skip_taskbar, x.at.net_wm_state_skip_pager, x.at.net_wm_state_sticky])?;
        c.change_property32(PropMode::REPLACE, win, x.at.net_wm_window_type, AtomEnum::ATOM, &[x.at.net_wm_window_type_utility])?;
        c.change_property32(PropMode::REPLACE, win, x.at.net_wm_pid, AtomEnum::CARDINAL, &[std::process::id()])?;
        // WM_HINTS: input = False (never takes focus). flags=InputHint(1), input=0.
        c.change_property32(PropMode::REPLACE, win, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &[1, 0, 0, 0, 0, 0, 0, 0, 0])?;
        Ok(Overlay { win, gc, cmap, argb, side, pix: Vec::new(), mapped: false, rects: Vec::new(), hidden: false })
    }

    fn destroy(&mut self, x: &X) {
        let _ = x.conn.destroy_window(self.win);
        let _ = x.conn.free_gc(self.gc);
        if let Some(cm) = self.cmap {
            let _ = x.conn.free_colormap(cm);
        }
    }

    /// Re-size, re-position, repaint from the current config (Overlay.apply in the Python app).
    /// `mons` / `comp` are the caller's cached monitor layout and compositor state, so dragging a
    /// slider never costs a synchronous X round-trip here.
    pub fn apply(&mut self, x: &X, cfg: &Config, mons: &[Mon], comp: bool) -> R<()> {
        let want_argb = x.argb_visual.is_some() && comp;
        if want_argb != self.argb {
            let hidden = self.hidden;
            self.destroy(x);
            *self = Overlay::create(x, want_argb, render::side(cfg))?;
            self.hidden = hidden;
        }
        let (side, premul) = render::render(cfg);
        let idx = (cfg.screen.max(0) as usize).min(mons.len() - 1);
        let (mx, my, mw, mh) = mons[idx];
        let px = mx + mw as i32 / 2 - side / 2 + cfg.offset_x;
        let py = my + mh as i32 / 2 - side / 2 + cfg.offset_y;
        x.conn.configure_window(self.win, &ConfigureWindowAux::new().x(px).y(py).width(side as u32).height(side as u32))?;
        self.side = side;

        if self.argb {
            self.pix = premul;
        } else {
            // No compositor: ARGB would render as opaque garbage, so use a shaped window instead
            // (bounding shape = painted pixels) with un-premultiplied colours. Opacity can't be shown.
            let mut rects = Vec::new();
            let mut pix = vec![0u32; premul.len()];
            for yy in 0..side {
                let mut run: Option<i32> = None;
                for xx in 0..=side {
                    let p = if xx < side { premul[(yy * side + xx) as usize] } else { 0 };
                    let a = p >> 24;
                    if a >= 64 {
                        let f = 255.0 / a as f32;
                        let ch = |s: u32| (((p >> s) & 255) as f32 * f).min(255.0) as u32;
                        pix[(yy * side + xx) as usize] = (ch(16) << 16) | (ch(8) << 8) | ch(0);
                        if run.is_none() {
                            run = Some(xx);
                        }
                    } else if let Some(s) = run.take() {
                        rects.push(Rectangle { x: s as i16, y: yy as i16, width: (xx - s) as u16, height: 1 });
                    }
                }
            }
            self.rects = rects;
            self.pix = pix;
        }
        if !self.argb || self.hidden {
            self.reshape(x)?;
        }

        if cfg.visible {
            if !self.mapped {
                x.conn.map_window(self.win)?;
                self.mapped = true;
            }
            self.raise(x)?;
            self.paint(x)?;
        } else if self.mapped {
            x.conn.unmap_window(self.win)?;
            self.mapped = false;
        }
        x.conn.flush()?;
        Ok(())
    }

    /// Apply the bounding shape that matches the current mode / hidden state.
    fn reshape(&self, x: &X) -> R<()> {
        use shape::{SK, SO};
        if self.hidden {
            x.conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, self.win, 0, 0, &[])?;
        } else if self.argb {
            // no source bitmap == restore the default (full rectangle) bounding shape
            x.conn.shape_mask(SO::SET, SK::BOUNDING, self.win, 0, 0, x11rb::NONE)?;
        } else {
            x.conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, self.win, 0, 0, &self.rects)?;
        }
        Ok(())
    }

    /// Hide / show without unmapping or repainting.
    pub fn set_hidden(&mut self, x: &X, hide: bool) -> R<()> {
        if self.hidden != hide {
            self.hidden = hide;
            self.reshape(x)?;
            x.conn.flush()?;
        }
        Ok(())
    }

    pub fn paint(&self, x: &X) -> R<()> {
        if self.mapped && !self.pix.is_empty() {
            x.put_pixels(self.win, self.gc, if self.argb { 32 } else { x.root_depth }, self.side as u32, self.side as u32, &self.pix)?;
        }
        Ok(())
    }

    /// QWidget.raise_() on an override-redirect window == XRaiseWindow (stack mode Above).
    pub fn raise(&self, x: &X) -> R<()> {
        x.conn.configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        Ok(())
    }
}
