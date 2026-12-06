//! Shared X11 context: connection, atoms, visuals, helpers.
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

pub type R<T> = Result<T, Box<dyn std::error::Error>>;

macro_rules! atoms {
    ($($f:ident = $n:expr),* $(,)?) => {
        pub struct Atoms { $(pub $f: u32,)* }
        impl Atoms {
            fn new(c: &RustConnection) -> R<Atoms> {
                $(let $f = c.intern_atom(false, $n)?;)*
                Ok(Atoms { $($f: $f.reply()?.atom,)* })
            }
        }
    };
}
atoms! {
    net_wm_state = b"_NET_WM_STATE",
    net_wm_state_above = b"_NET_WM_STATE_ABOVE",
    net_wm_state_skip_taskbar = b"_NET_WM_STATE_SKIP_TASKBAR",
    net_wm_state_skip_pager = b"_NET_WM_STATE_SKIP_PAGER",
    net_wm_state_sticky = b"_NET_WM_STATE_STICKY",
    net_wm_window_type = b"_NET_WM_WINDOW_TYPE",
    net_wm_window_type_utility = b"_NET_WM_WINDOW_TYPE_UTILITY",
    net_wm_pid = b"_NET_WM_PID",
    net_wm_icon = b"_NET_WM_ICON",
    net_wm_name = b"_NET_WM_NAME",
    utf8_string = b"UTF8_STRING",
    wm_protocols = b"WM_PROTOCOLS",
    wm_delete_window = b"WM_DELETE_WINDOW",
    tray_opcode = b"_NET_SYSTEM_TRAY_OPCODE",
    xembed_info = b"_XEMBED_INFO",
    manager = b"MANAGER",
    instance_sel = b"_CROSSHAIR_RS_V2_INSTANCE",
    cmd_toggle = b"_CROSSHAIR_RS_V2_TOGGLE",
    cmd_settings = b"_CROSSHAIR_RS_V2_SETTINGS",
    resource_manager = b"RESOURCE_MANAGER",
    tray_visual = b"_NET_SYSTEM_TRAY_VISUAL",
}

pub struct X {
    pub conn: RustConnection,
    pub root: u32,
    pub root_depth: u8,
    pub root_visual: u32,
    pub root_w: u16,
    pub root_h: u16,
    pub black: u32,
    pub msb_first: bool,
    pub argb_visual: Option<u32>,
    pub visuals: Vec<(u32, u8)>, // (visual id, depth) of every visual on the screen
    pub at: Atoms,
    pub cm_atom: u32,    // _NET_WM_CM_Sn
    pub tray_atom: u32,  // _NET_SYSTEM_TRAY_Sn
}

/// (x, y, w, h) per monitor, primary first (same ordering idea as QApplication.screens()).
pub type Mon = (i32, i32, u32, u32);

impl X {
    pub fn connect() -> R<X> {
        let (conn, screen_num) = RustConnection::connect(None)?;
        let at = Atoms::new(&conn)?;
        let cm = conn.intern_atom(false, format!("_NET_WM_CM_S{screen_num}").as_bytes())?;
        let tray = conn.intern_atom(false, format!("_NET_SYSTEM_TRAY_S{screen_num}").as_bytes())?;
        let (cm_atom, tray_atom) = (cm.reply()?.atom, tray.reply()?.atom);
        let setup = conn.setup();
        let scr = &setup.roots[screen_num];
        let mut argb_visual = None;
        let mut visuals: Vec<(u32, u8)> = Vec::new();
        for d in &scr.allowed_depths {
            for v in &d.visuals {
                visuals.push((v.visual_id, d.depth));
            }
            if d.depth == 32 {
                for v in &d.visuals {
                    if v.class == VisualClass::TRUE_COLOR && v.red_mask == 0xff0000 && v.green_mask == 0xff00 && v.blue_mask == 0xff {
                        argb_visual = Some(v.visual_id);
                    }
                }
            }
        }
        Ok(X {
            root: scr.root,
            root_depth: scr.root_depth,
            root_visual: scr.root_visual,
            root_w: scr.width_in_pixels,
            root_h: scr.height_in_pixels,
            black: scr.black_pixel,
            msb_first: setup.image_byte_order == ImageOrder::MSB_FIRST,
            argb_visual,
            visuals,
            at,
            cm_atom,
            tray_atom,
            conn,
        })
    }

    pub fn visual_depth(&self, id: u32) -> Option<u8> {
        self.visuals.iter().find(|(v, _)| *v == id).map(|(_, d)| *d)
    }

    pub fn compositor_running(&self) -> bool {
        self.conn
            .get_selection_owner(self.cm_atom)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner != 0)
            .unwrap_or(false)
    }

    pub fn monitors(&self) -> Vec<Mon> {
        let mut v: Vec<(bool, Mon)> = Vec::new();
        if let Some(Ok(r)) = self.conn.randr_get_monitors(self.root, true).ok().map(|c| c.reply()) {
            for m in r.monitors {
                v.push((m.primary, (m.x as i32, m.y as i32, m.width as u32, m.height as u32)));
            }
        }
        v.sort_by_key(|(p, _)| !*p); // stable: primary first
        let mut out: Vec<Mon> = v.into_iter().map(|(_, m)| m).collect();
        if out.is_empty() {
            out.push((0, 0, self.root_w as u32, self.root_h as u32));
        }
        out
    }

    pub fn set_title(&self, win: u32, title: &str) -> R<()> {
        use x11rb::wrapper::ConnectionExt as _;
        self.conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes())?;
        self.conn.change_property8(PropMode::REPLACE, win, self.at.net_wm_name, self.at.utf8_string, title.as_bytes())?;
        Ok(())
    }

    /// Upload a 0xAARRGGBB (or 0x00RRGGBB) buffer in row chunks (keeps every request small).
    pub fn put_pixels(&self, win: u32, gc: u32, depth: u8, w: u32, h: u32, px: &[u32]) -> R<()> {
        self.put_rows(win, gc, depth, w, 0, h as usize, px)
    }

    /// Upload only rows `y0..y1` of a w-wide buffer (`px` is the WHOLE buffer, indexed from row 0).
    pub fn put_rows(&self, win: u32, gc: u32, depth: u8, w: u32, y0: usize, y1: usize, px: &[u32]) -> R<()> {
        let w = w as usize;
        let rows_per = ((64 * 1024) / (w * 4)).max(1);
        let mut y = y0;
        let mut data: Vec<u8> = Vec::with_capacity(rows_per.min(y1 - y0).max(1) * w * 4);
        while y < y1 {
            let rows = rows_per.min(y1 - y);
            data.clear();
            for p in &px[y * w..(y + rows) * w] {
                data.extend_from_slice(&if self.msb_first { p.to_be_bytes() } else { p.to_le_bytes() });
            }
            self.conn.put_image(ImageFormat::Z_PIXMAP, win, gc, w as u16, rows as u16, 0, y as i16, 0, depth, &data)?;
            y += rows;
        }
        Ok(())
    }

    /// WM_NORMAL_HINTS with a program-specified minimum size. XFCE's panel (GtkSocket) takes the size
    /// of a docked tray icon from this property; without it the icon is seen as 1x1, which the panel
    /// treats as "invisible icon" and parks off-screen at (-9999,-9999).
    pub fn set_min_size(&self, win: u32, w: u32, h: u32) -> R<()> {
        use x11rb::wrapper::ConnectionExt as _;
        const P_MIN_SIZE: u32 = 1 << 4;
        const P_BASE_SIZE: u32 = 1 << 8;
        let mut v = [0u32; 18];
        v[0] = P_MIN_SIZE | P_BASE_SIZE;
        v[5] = w; // min_width
        v[6] = h; // min_height
        v[15] = w; // base_width
        v[16] = h; // base_height
        self.conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &v)?;
        Ok(())
    }

    /// _NET_WM_ICON: the crosshair glyph in `color` at several sizes (taskbar buttons, alt-tab, tray).
    pub fn set_icon(&self, win: u32, color: u32) -> R<()> {
        use x11rb::wrapper::ConnectionExt as _;
        let mut data: Vec<u32> = Vec::new();
        for n in [16u32, 24, 32, 48, 64, 128] {
            data.push(n);
            data.push(n);
            data.extend(icon_argb(n as i32, color));
        }
        self.conn.change_property32(PropMode::REPLACE, win, self.at.net_wm_icon, AtomEnum::CARDINAL, &data)?;
        Ok(())
    }
}

/// The ORIGINAL app's tray glyph (now recolourable), in its own 32x32 space: QPen(#00ff00, 3) lines (16,3)-(16,12),
/// (16,20)-(16,29), (3,16)-(12,16), (20,16)-(29,16) with Qt's default SquareCap, which extends each
/// line by half the pen width at both ends => 3-wide, 12-long arms with a ~5 unit gap.
const ARMS_32: [(f32, f32, f32, f32); 4] = [
    (14.5, 1.5, 3.0, 12.0),
    (14.5, 18.5, 3.0, 12.0),
    (1.5, 14.5, 12.0, 3.0),
    (18.5, 14.5, 12.0, 3.0),
];

/// Anti-aliased rendering of the glyph at n x n via exact area coverage (smooth like the original,
/// which Qt drew at 32px and the panel scaled down). 0xAARRGGBB; `premul` = premultiplied alpha
/// (what an ARGB X window needs); otherwise straight alpha (what _NET_WM_ICON needs).
pub fn glyph_aa(n: i32, premul: bool, color: u32) -> Vec<u32> {
    let (cr, cg, cb) = ((color >> 16) & 255, (color >> 8) & 255, color & 255);
    let sc = 32.0 / n as f32; // units per output pixel
    let mut px = vec![0u32; (n * n) as usize];
    for y in 0..n {
        for x in 0..n {
            let (x0, x1) = (x as f32 * sc, (x + 1) as f32 * sc);
            let (y0, y1) = (y as f32 * sc, (y + 1) as f32 * sc);
            let mut cov = 0.0f32;
            for &(rx, ry, rw, rh) in &ARMS_32 {
                let ox = (x1.min(rx + rw) - x0.max(rx)).max(0.0);
                let oy = (y1.min(ry + rh) - y0.max(ry)).max(0.0);
                cov += ox * oy;
            }
            let a = ((cov / (sc * sc)).min(1.0) * 255.0).round() as u32;
            let a = if a < 20 { 0 } else if a > 235 { 255 } else { a }; // drop the faint scaling halo
            if a > 0 {
                px[(y * n + x) as usize] = if premul {
                    (a << 24) | ((cr * a / 255) << 16) | ((cg * a / 255) << 8) | (cb * a / 255)
                } else {
                    (a << 24) | (color & 0xffffff)
                };
            }
        }
    }
    px
}

/// Hard-edged fallback (no compositor / no ARGB tray): same proportions, pixel-symmetric about the
/// centre because the thickness always has the same parity as n.
pub fn glyph_rects(n: i32) -> [(i32, i32, i32, i32); 4] {
    let mut t = ((3 * n + 16) / 32).max(1);
    if (n - t) % 2 != 0 {
        t += 1;
    }
    let l = ((12 * n + 16) / 32).max(3); // arm length
    let m = ((3 * n + 32) / 64).max(0); // outer margin (1.5 units)
    let x0 = (n - t) / 2;
    [
        (x0, m, t, l),
        (x0, n - m - l, t, l),
        (m, x0, l, t),
        (n - m - l, x0, l, t),
    ]
}

/// Straight-alpha pixels for _NET_WM_ICON.
pub fn icon_argb(n: i32, color: u32) -> Vec<u32> {
    glyph_aa(n, false, color)
}
