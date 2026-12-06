//! A very small immediate-mode software UI toolkit (no GUI framework): a pixel
//! canvas, a fontdue text renderer with a 10 KB embedded font subset, and the few
//! widgets the settings window needs. Coordinates are in logical px; `sc` scales.
use fontdue::{Font, FontSettings, Metrics};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub base: u32,
    pub text: u32,
    pub button: u32,
    pub hover: u32,
    pub border: u32,
    pub accent: u32,
    pub disabled: u32,
}
pub const LIGHT: Theme = Theme { bg: 0xefefef, base: 0xffffff, text: 0x1e1e1e, button: 0xe1e1e1, hover: 0xd2e3f7, border: 0x9a9a9a, accent: 0x3c78c8, disabled: 0x808080 };
pub const DARK: Theme = Theme { bg: 0x2d2d30, base: 0x1e1e20, text: 0xe6e6e6, button: 0x3c3c40, hover: 0x4a5a70, border: 0x666666, accent: 0x3c78c8, disabled: 0x787878 };

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub buf: Vec<u32>,
}
impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, buf: vec![0; (w * h) as usize] }
    }
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
        let (xa, xb) = (x0.max(0), x1.min(self.w));
        if xa >= xb {
            return;
        }
        for y in y0.max(0)..y1.min(self.h) {
            let row = (y * self.w) as usize;
            self.buf[row + xa as usize..row + xb as usize].fill(c);
        }
    }
    pub fn blend(&mut self, x: i32, y: i32, c: u32, a: u32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a == 0 {
            return;
        }
        let d = &mut self.buf[(y * self.w + x) as usize];
        let mix = |s: u32, t: u32| (s * a + t * (255 - a) + 127) / 255;
        let r = mix((c >> 16) & 255, (*d >> 16) & 255);
        let g = mix((c >> 8) & 255, (*d >> 8) & 255);
        let b = mix(c & 255, *d & 255);
        *d = (r << 16) | (g << 8) | b;
    }
}

#[derive(Default, Clone, Copy)]
pub struct Input {
    pub mx: i32,
    pub my: i32,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub wheel: i32,
}

/// Keyboard input understood by the text fields.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Escape,
}

/// State of the hex colour field that currently has keyboard focus.
struct Edit {
    id: u32,
    buf: String,
    /// freshly focused: the whole text is "selected", the first key replaces it
    fresh: bool,
}

pub struct Ui {
    pub cv: Canvas,
    pub th: Theme,
    pub sc: f32,
    pub inp: Input,
    pub active: Option<u32>,
    pub keys: Vec<Key>,
    edit: Option<Edit>,
    id: u32,
    font: Font,
    cache: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

fn mixc(a: u32, b: u32, t: f32) -> u32 {
    let m = |s: u32| (((a >> s) & 255) as f32 * (1.0 - t) + ((b >> s) & 255) as f32 * t) as u32;
    (m(16) << 16) | (m(8) << 8) | m(0)
}

impl Ui {
    pub fn new(sc: f32, th: Theme) -> Ui {
        let font = Font::from_bytes(&include_bytes!("../assets/ui-font.ttf")[..], FontSettings::default()).expect("font");
        Ui { cv: Canvas::new(1, 1), th, sc, inp: Input::default(), active: None, keys: Vec::new(), edit: None, id: 0, font, cache: HashMap::new() }
    }
    pub fn px(&self, v: i32) -> i32 {
        (v as f32 * self.sc).round() as i32
    }
    pub fn begin(&mut self, w: i32, h: i32) {
        let (pw, ph) = (self.px(w), self.px(h));
        if self.cv.w != pw || self.cv.h != ph {
            self.cv = Canvas::new(pw, ph);
        }
        self.id = 0;
        let bg = self.th.bg;
        let (w, h) = (self.cv.w, self.cv.h);
        self.cv.fill(0, 0, w, h, bg);
    }
    fn nid(&mut self) -> u32 {
        self.id += 1;
        self.id
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let (a, b, cc, d) = (self.px(x), self.px(y), self.px(x + w), self.px(y + h));
        self.cv.fill(a, b, cc, d, c);
    }
    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, fill: u32, border: u32) {
        self.rect(x, y, w, h, border);
        let one = (1.0 / self.sc).max(1.0).ceil() as i32; // 1 device px in logical units, at least 1 logical px? keep thin
        let _ = one;
        let (a, b, c, d) = (self.px(x) + 1, self.px(y) + 1, self.px(x + w) - 1, self.px(y + h) - 1);
        self.cv.fill(a, b, c, d, fill);
    }
    pub fn hit(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        let (a, b, c, d) = (self.px(x), self.px(y), self.px(x + w), self.px(y + h));
        self.inp.mx >= a && self.inp.mx < c && self.inp.my >= b && self.inp.my < d
    }

    fn glyph(&mut self, ch: char, px: u32) -> &(Metrics, Vec<u8>) {
        let font = &self.font;
        self.cache.entry((ch, px)).or_insert_with(|| font.rasterize(ch, px as f32))
    }
    pub fn text_w(&mut self, s: &str) -> i32 {
        let px = (13.0 * self.sc).round() as u32;
        let mut w = 0.0;
        for ch in s.chars() {
            w += self.glyph(ch, px).0.advance_width;
        }
        (w / self.sc).ceil() as i32
    }
    /// Draw text with its vertical centre at logical `cy`.
    pub fn text(&mut self, x: i32, cy: i32, s: &str, col: u32) {
        let px = (13.0 * self.sc).round() as u32;
        let lm = self.font.horizontal_line_metrics(px as f32).unwrap();
        let base = self.px(cy) as f32 + (lm.ascent + lm.descent) / 2.0;
        let mut pen = self.px(x) as f32;
        for ch in s.chars() {
            self.glyph(ch, px); // make sure it is cached
            let (m, bm) = &self.cache[&(ch, px)]; // borrow only `cache`, so `cv` stays free below
            let gx = pen.round() as i32 + m.xmin;
            let gy = base.round() as i32 - m.height as i32 - m.ymin;
            for yy in 0..m.height {
                for xx in 0..m.width {
                    let a = bm[yy * m.width + xx] as u32;
                    if a > 0 {
                        self.cv.blend(gx + xx as i32, gy + yy as i32, col, a);
                    }
                }
            }
            pen += m.advance_width;
        }
    }
    pub fn text_centered(&mut self, x: i32, y: i32, w: i32, h: i32, s: &str, col: u32) {
        let tw = self.text_w(s);
        self.text(x + (w - tw) / 2, y + h / 2, s, col);
    }
    pub fn label(&mut self, x: i32, cy: i32, s: &str) {
        let c = self.th.text;
        self.text(x, cy, s, c);
    }

    // ---- widgets ----------------------------------------------------------
    pub fn button(&mut self, x: i32, y: i32, w: i32, h: i32, s: &str, selected: bool) -> bool {
        let id = self.nid();
        let hov = self.hit(x, y, w, h);
        if hov && self.inp.pressed {
            self.active = Some(id);
        }
        let mut clicked = false;
        if self.active == Some(id) && self.inp.released {
            clicked = hov;
            self.active = None;
        }
        let th = self.th;
        let fill = if selected { th.accent } else if hov { th.hover } else { th.button };
        let bd = if selected { th.accent } else { th.border };
        self.frame(x, y, w, h, fill, bd);
        let tc = if selected { 0xffffff } else { th.text };
        self.text_centered(x, y, w, h, s, tc);
        clicked
    }
    pub fn checkbox(&mut self, x: i32, cy: i32, s: &str, v: &mut bool) -> bool {
        let id = self.nid();
        let tw = self.text_w(s);
        let (bx, by) = (x, cy - 8);
        let hov = self.hit(bx, by, 26 + tw, 16);
        if hov && self.inp.pressed {
            self.active = Some(id);
        }
        let mut ch = false;
        if self.active == Some(id) && self.inp.released {
            if hov {
                *v = !*v;
                ch = true;
            }
            self.active = None;
        }
        let th = self.th;
        self.frame(bx, by, 16, 16, th.base, if hov { th.accent } else { th.border });
        if *v {
            self.rect(bx + 4, by + 4, 8, 8, th.accent);
        }
        self.text(x + 24, cy, s, th.text);
        ch
    }
    /// Integer slider; returns true if the value changed.
    pub fn slider(&mut self, x: i32, cy: i32, w: i32, v: &mut i32, lo: i32, hi: i32, tint: Option<u32>) -> bool {
        let id = self.nid();
        let (ty, th_h) = (cy - 10, 20);
        let hov = self.hit(x, ty, w, th_h);
        if hov && self.inp.pressed {
            self.active = Some(id);
        }
        let mut changed = false;
        if self.active == Some(id) {
            if self.inp.down || self.inp.pressed {
                let (a, b) = (self.px(x + 5) as f32, self.px(x + w - 5) as f32);
                let t = ((self.inp.mx as f32 - a) / (b - a)).clamp(0.0, 1.0);
                let nv = lo + (t * (hi - lo) as f32).round() as i32;
                if nv != *v {
                    *v = nv;
                    changed = true;
                }
            }
            if self.inp.released {
                self.active = None;
            }
        } else if hov && self.inp.wheel != 0 {
            let nv = (*v + self.inp.wheel).clamp(lo, hi);
            if nv != *v {
                *v = nv;
                changed = true;
            }
        }
        let th = self.th;
        let t = if hi > lo { (*v - lo) as f32 / (hi - lo) as f32 } else { 0.0 };
        let kx = x + 5 + ((w - 10) as f32 * t).round() as i32;
        self.frame(x, cy - 3, w, 6, th.base, th.border);
        self.rect(x + 1, cy - 2, (kx - x - 1).max(0), 4, tint.unwrap_or(th.accent));
        let kc = if self.active == Some(id) || hov { th.hover } else { th.button };
        self.frame(kx - 5, cy - 9, 10, 18, kc, th.border);
        changed
    }
    /// "Label  [-] slider [+] value" row.
    pub fn stepper(&mut self, cy: i32, label: &str, v: &mut i32, lo: i32, hi: i32) -> bool {
        self.label(12, cy, label);
        let mut ch = false;
        if self.button(124, cy - 11, 22, 22, "\u{2212}", false) && *v > lo {
            *v -= 1;
            ch = true;
        }
        ch |= self.slider(150, cy, 190, v, lo, hi, None);
        if self.button(344, cy - 11, 22, 22, "+", false) && *v < hi {
            *v += 1;
            ch = true;
        }
        let s = v.to_string();
        let th = self.th.text;
        self.text(374, cy, &s, th);
        ch
    }
    /// Editable "#rrggbb" field. Click to focus (text is selected: typing replaces it), type hex digits
    /// (applied live once 6 are entered), Enter accepts (3-digit shorthand allowed), Esc cancels.
    pub fn hex_field(&mut self, x: i32, cy: i32, w: i32, c: &mut u32) -> bool {
        let id = self.nid();
        let (y, h) = (cy - 11, 22);
        let hov = self.hit(x, y, w, h);
        let mut changed = false;
        let focused = self.edit.as_ref().map_or(false, |e| e.id == id);

        if self.inp.pressed {
            if hov && !focused {
                self.edit = Some(Edit { id, buf: format!("{:06x}", *c & 0xffffff), fresh: true });
            } else if !hov && focused {
                if let Some(v) = self.edit.take().and_then(|e| parse_hex_digits(&e.buf)) {
                    if v != *c & 0xffffff {
                        *c = v;
                        changed = true;
                    }
                }
            }
        }
        if self.edit.as_ref().map_or(false, |e| e.id == id) {
            let keys = std::mem::take(&mut self.keys);
            let mut done = false;
            for k in keys {
                let Some(e) = self.edit.as_mut() else { break };
                match k {
                    Key::Char(ch) => {
                        if e.fresh {
                            e.buf.clear();
                            e.fresh = false;
                        }
                        if e.buf.len() < 6 {
                            e.buf.push(ch);
                        }
                        if e.buf.len() == 6 {
                            if let Some(v) = parse_hex_digits(&e.buf) {
                                if v != *c & 0xffffff {
                                    *c = v;
                                    changed = true;
                                }
                            }
                        }
                    }
                    Key::Backspace => {
                        if e.fresh {
                            e.buf.clear();
                            e.fresh = false;
                        } else {
                            e.buf.pop();
                        }
                    }
                    Key::Enter => {
                        if let Some(v) = parse_hex_digits(&e.buf) {
                            if v != *c & 0xffffff {
                                *c = v;
                                changed = true;
                            }
                        }
                        done = true;
                    }
                    Key::Escape => done = true,
                }
                if done {
                    break;
                }
            }
            if done {
                self.edit = None;
            }
        }

        let th = self.th;
        let editing = self.edit.as_ref().map_or(false, |e| e.id == id);
        self.frame(x, y, w, h, th.base, if editing { th.accent } else if hov { th.hover } else { th.border });
        if editing {
            let (buf, fresh) = self.edit.as_ref().map(|e| (e.buf.clone(), e.fresh)).unwrap();
            let t = format!("#{buf}");
            if fresh {
                let tw = self.text_w(&t);
                self.rect(x + 5, y + 4, tw + 2, h - 8, th.accent);
                self.text(x + 6, cy, &t, 0xffffff);
            } else {
                self.text(x + 6, cy, &t, th.text);
                let tw = self.text_w(&t);
                self.rect(x + 7 + tw, y + 4, 1, h - 8, th.text); // caret
            }
        } else {
            let t = format!("#{:06x}", *c & 0xffffff);
            self.text(x + 6, cy, &t, th.text);
        }
        changed
    }

    pub fn color_row(&mut self, cy: i32, label: &str, c: &mut u32) -> bool {
        self.label(12, cy, label);
        let th = self.th;
        self.frame(124, cy - 11, 22, 22, *c, th.border);
        let mut ch = self.hex_field(150, cy, 64, c);
        for (i, (shift, tint)) in [(16u32, 0xd04040u32), (8, 0x40b040), (0, 0x4070e0)].into_iter().enumerate() {
            let mut v = ((*c >> shift) & 255) as i32;
            if self.slider(218 + i as i32 * 70, cy, 64, &mut v, 0, 255, Some(mixc(tint, th.text, 0.0))) {
                *c = (*c & !(255 << shift)) | ((v as u32) << shift);
                ch = true;
            }
        }
        ch
    }
}

/// "abc" -> 0xaabbcc, "1a2b3c" -> 0x1a2b3c, anything else -> None.
fn parse_hex_digits(s: &str) -> Option<u32> {
    match s.len() {
        6 => u32::from_str_radix(s, 16).ok(),
        3 => {
            let v = u32::from_str_radix(s, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 15, (v >> 4) & 15, v & 15);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}
