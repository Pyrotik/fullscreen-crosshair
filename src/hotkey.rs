//! Global hotkey via XGrabKey on the root window (a passive key grab: no keyboard
//! hook, no evdev, no polling). Grabs every NumLock/CapsLock/ScrollLock variant.
use crate::xctx::{R, X};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;

const NAMED: &[(&str, u32)] = &[
    ("Space", 0x20), ("Tab", 0xff09), ("Return", 0xff0d), ("BackSpace", 0xff08),
    ("Insert", 0xff63), ("Delete", 0xffff), ("Home", 0xff50), ("End", 0xff57),
    ("PageUp", 0xff55), ("PageDown", 0xff56), ("Pause", 0xff13), ("Print", 0xff61),
    ("ScrollLock", 0xff14), ("Left", 0xff51), ("Up", 0xff52), ("Right", 0xff53), ("Down", 0xff54),
    ("Grave", 0x60), ("Minus", 0x2d), ("Equal", 0x3d), ("BracketLeft", 0x5b), ("BracketRight", 0x5d),
    ("Backslash", 0x5c), ("Semicolon", 0x3b), ("Apostrophe", 0x27), ("Comma", 0x2c), ("Period", 0x2e), ("Slash", 0x2f),
];

pub const MOD_MASKS: u16 = 0x0001 | 0x0004 | 0x0008 | 0x0040; // Shift Ctrl Alt(Mod1) Super(Mod4)

pub fn keysym_name(ks: u32) -> Option<String> {
    if (0x61..=0x7a).contains(&ks) {
        return Some(((ks as u8 - 32) as char).to_string());
    }
    if (0x30..=0x39).contains(&ks) {
        return Some((ks as u8 as char).to_string());
    }
    if (0xffbe..=0xffd5).contains(&ks) {
        return Some(format!("F{}", ks - 0xffbe + 1));
    }
    NAMED.iter().find(|(_, k)| *k == ks).map(|(n, _)| n.to_string())
}

fn name_keysym(n: &str) -> Option<u32> {
    let l = n.to_ascii_lowercase();
    if l.len() == 1 {
        let c = l.as_bytes()[0];
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(num) = l.strip_prefix('f').and_then(|s| s.parse::<u32>().ok()) {
        if (1..=24).contains(&num) {
            return Some(0xffbe + num - 1);
        }
    }
    NAMED.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| *v)
}

pub fn parse_spec(s: &str) -> Option<(u16, u32)> {
    let mut mods = 0u16;
    let mut key = None;
    for part in s.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= 0x4,
            "alt" => mods |= 0x8,
            "shift" => mods |= 0x1,
            "super" | "win" | "meta" => mods |= 0x40,
            _ => key = Some(name_keysym(part)?),
        }
    }
    key.map(|k| (mods, k))
}

pub fn format_spec(mods: u16, ks: u32) -> Option<String> {
    let mut v = Vec::new();
    if mods & 0x4 != 0 { v.push("Ctrl".to_string()); }
    if mods & 0x8 != 0 { v.push("Alt".to_string()); }
    if mods & 0x1 != 0 { v.push("Shift".to_string()); }
    if mods & 0x40 != 0 { v.push("Super".to_string()); }
    v.push(keysym_name(ks)?);
    Some(v.join("+"))
}

pub struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
}
impl Keymap {
    pub fn load(x: &X) -> R<Keymap> {
        let s = x.conn.setup();
        let (min, max) = (s.min_keycode, s.max_keycode);
        let r = x.conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        Ok(Keymap { min, per: r.keysyms_per_keycode as usize, syms: r.keysyms })
    }
    /// Unshifted keysym (column 0) of a keycode.
    pub fn sym(&self, kc: u8) -> u32 {
        let i = (kc.saturating_sub(self.min)) as usize * self.per;
        let mut s = *self.syms.get(i).unwrap_or(&0);
        if (0x41..=0x5a).contains(&s) {
            s += 32;
        }
        s
    }
    pub fn code(&self, ks: u32) -> Option<u8> {
        let n = self.syms.len() / self.per.max(1);
        (0..n).find(|&i| (0..self.per.min(2)).any(|c| {
            let s = self.syms[i * self.per + c];
            s == ks || (0x41..=0x5a).contains(&s) && s + 32 == ks
        })).map(|i| i as u8 + self.min)
    }
    fn codes(&self, ks: u32) -> Vec<u8> {
        let n = self.syms.len() / self.per.max(1);
        (0..n).filter(|&i| self.syms[i * self.per..(i + 1) * self.per].contains(&ks)).map(|i| i as u8 + self.min).collect()
    }
}

pub struct Hotkey {
    pub keymap: Keymap,
    keycode: u8,
    mods: u16,
    lock_variants: Vec<u16>,
    ignore: u16,
    grabbed: bool,
    pub error: Option<String>,
    // auto-repeat suppression
    pub held: bool,
}

impl Hotkey {
    pub fn new(x: &X) -> R<Hotkey> {
        let km = Keymap::load(x)?;
        let mut h = Hotkey { keymap: km, keycode: 0, mods: 0, lock_variants: vec![0], ignore: 2, grabbed: false, error: None, held: false };
        h.refresh_lock_masks(x)?;
        Ok(h)
    }

    fn refresh_lock_masks(&mut self, x: &X) -> R<()> {
        let mm = x.conn.get_modifier_mapping()?.reply()?;
        let per = mm.keycodes_per_modifier() as usize;
        let find = |ks: u32| -> u16 {
            let codes = self.keymap.codes(ks);
            for m in 0..8 {
                if mm.keycodes[m * per..(m + 1) * per].iter().any(|k| *k != 0 && codes.contains(k)) {
                    return 1 << m;
                }
            }
            0
        };
        let (num, scroll) = (find(0xff7f), find(0xff14));
        let mut v = Vec::new();
        for l in [0u16, 0x2] {
            for n in [0u16, num] {
                for s in [0u16, scroll] {
                    let m = l | n | s;
                    if !v.contains(&m) {
                        v.push(m);
                    }
                }
            }
        }
        self.lock_variants = v;
        self.ignore = 0x2 | num | scroll;
        Ok(())
    }

    pub fn ungrab(&mut self, x: &X) {
        if self.grabbed {
            let _ = x.conn.ungrab_key(self.keycode, x.root, ModMask::ANY);
            self.grabbed = false;
        }
    }

    /// (Re)register the grab for `spec`. Sets `self.error` if the key is unknown or already taken.
    pub fn set(&mut self, x: &X, spec: &str) -> R<()> {
        self.ungrab(x);
        self.error = None;
        self.keymap = Keymap::load(x)?;
        self.refresh_lock_masks(x)?;
        let Some((mods, ks)) = parse_spec(spec) else {
            self.error = Some(format!("Invalid hotkey '{spec}'"));
            return Ok(());
        };
        let Some(kc) = self.keymap.code(ks) else {
            self.error = Some(format!("Key '{spec}' not on this keyboard layout"));
            return Ok(());
        };
        self.keycode = kc;
        self.mods = mods;
        let cookies: Vec<_> = self.lock_variants.iter()
            .map(|v| x.conn.grab_key(false, x.root, ModMask::from(mods | v), kc, GrabMode::ASYNC, GrabMode::ASYNC))
            .collect::<Result<_, _>>()?;
        let mut failed = false;
        for c in cookies {
            if c.check().is_err() {
                failed = true;
            }
        }
        if failed {
            let _ = x.conn.ungrab_key(kc, x.root, ModMask::ANY);
            self.error = Some(format!("Hotkey {spec} is already used by another program"));
        } else {
            self.grabbed = true;
        }
        Ok(())
    }

    /// Does this KeyPress/KeyRelease match our hotkey (ignoring Num/Caps/Scroll lock)?
    pub fn matches(&self, keycode: u8, state: u16) -> bool {
        self.grabbed && keycode == self.keycode && (state & !self.ignore & 0xff) == self.mods
    }
    pub fn keycode(&self) -> u8 { self.keycode }
}
