//! Settings: same keys / defaults as the Python app, stored as flat JSON in
//! ~/.config/fullscreen-crosshair-v2/config.json (XDG_CONFIG_HOME honoured).
//! On first run the v1 file (~/.config/fullscreen-crosshair/config.json, then the old Python
//! ~/.crosshair_overlay.json) is imported; v1's own file is never written to.
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub const STYLES: [&str; 4] = ["Cross", "T-Shape", "Dot", "Circle"];
pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+C";

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub style: String,
    pub color: u32,
    pub size: i32,
    pub thickness: i32,
    pub gap: i32,
    pub center_dot: bool,
    pub dot_size: i32,
    pub outline: bool,
    pub outline_color: u32,
    pub outline_thickness: i32,
    pub opacity: i32,
    pub screen: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub visible: bool,
    pub dark_mode: bool,
    pub hotkey: String,
    pub tray_color: u32,
    pub hide_on_click: bool,
    /// 0 = left button, 1 = right button, 2 = any button
    pub hide_button: i32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            style: "Cross".into(),
            color: 0x00ff00,
            size: 12,
            thickness: 2,
            gap: 4,
            center_dot: false,
            dot_size: 2,
            outline: true,
            outline_color: 0x000000,
            outline_thickness: 1,
            opacity: 100,
            screen: 0,
            offset_x: 0,
            offset_y: 0,
            visible: true,
            dark_mode: false,
            hotkey: DEFAULT_HOTKEY.into(),
            tray_color: 0x00ff00,
            hide_on_click: false,
            hide_button: 0,
        }
    }
}

#[derive(Debug, Clone)]
enum Val {
    S(String),
    I(i64),
    B(bool),
    Other,
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("fullscreen-crosshair-v2").join("config.json")
}

fn v1_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("fullscreen-crosshair").join("config.json"))
}

fn legacy_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".crosshair_overlay.json"))
}

// ---- tiny flat-JSON parser (objects of string/int/bool values) -------------
struct P<'a> {
    s: &'a [u8],
    i: usize,
}
impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() && (self.s[self.i] as char).is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> Option<()> {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }
    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = Vec::new();
        loop {
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.s.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'u' => {
                            let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                            self.i += 4;
                            let ch = char::from_u32(u32::from_str_radix(h, 16).ok()?)?;
                            let mut b = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                        }
                        o => out.push(o),
                    }
                }
                o => out.push(o),
            }
        }
        String::from_utf8(out).ok()
    }
    fn value(&mut self) -> Option<Val> {
        self.ws();
        match *self.s.get(self.i)? {
            b'"' => Some(Val::S(self.string()?)),
            b't' if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(Val::B(true))
            }
            b'f' if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(Val::B(false))
            }
            b'n' if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(Val::Other)
            }
            c if c == b'-' || c.is_ascii_digit() => {
                let st = self.i;
                while self.i < self.s.len()
                    && matches!(self.s[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    self.i += 1;
                }
                let t = std::str::from_utf8(&self.s[st..self.i]).ok()?;
                Some(t.parse::<i64>().map(Val::I).unwrap_or(Val::Other))
            }
            _ => None, // nested objects/arrays are not used by this app
        }
    }
    fn object(&mut self) -> Option<HashMap<String, Val>> {
        let mut m = HashMap::new();
        self.eat(b'{')?;
        self.ws();
        if self.eat(b'}').is_some() {
            return Some(m);
        }
        loop {
            let k = self.string()?;
            self.eat(b':')?;
            let v = self.value()?;
            m.insert(k, v);
            self.ws();
            if self.eat(b',').is_some() {
                continue;
            }
            self.eat(b'}')?;
            return Some(m);
        }
    }
}

fn parse_hex(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#')?;
    if h.len() == 6 {
        u32::from_str_radix(h, 16).ok()
    } else {
        None
    }
}
pub fn hex(c: u32) -> String {
    format!("#{:06x}", c & 0xffffff)
}

impl Config {
    fn from_map(mut m: HashMap<String, Val>) -> Config {
        // Legacy British-spelled keys never override explicit new-style keys.
        for (old, new) in [("colour", "color"), ("outline_colour", "outline_color"), ("centre_dot", "center_dot")] {
            if let Some(v) = m.remove(old) {
                m.entry(new.to_string()).or_insert(v);
            }
        }
        let mut c = Config::default();
        let int = |m: &HashMap<String, Val>, k: &str, lo: i32, hi: i32, d: i32| match m.get(k) {
            Some(Val::I(v)) => (*v).clamp(lo as i64, hi as i64) as i32,
            _ => d,
        };
        let boolean = |m: &HashMap<String, Val>, k: &str, d: bool| match m.get(k) {
            Some(Val::B(b)) => *b,
            _ => d,
        };
        let color = |m: &HashMap<String, Val>, k: &str, d: u32| match m.get(k) {
            Some(Val::S(s)) => parse_hex(s).unwrap_or(d),
            _ => d,
        };
        if let Some(Val::S(s)) = m.get("style") {
            if STYLES.contains(&s.as_str()) {
                c.style = s.clone();
            }
        }
        c.color = color(&m, "color", c.color);
        c.size = int(&m, "size", 1, 150, c.size);
        c.thickness = int(&m, "thickness", 1, 30, c.thickness);
        c.gap = int(&m, "gap", 0, 100, c.gap);
        c.center_dot = boolean(&m, "center_dot", c.center_dot);
        c.dot_size = int(&m, "dot_size", 1, 30, c.dot_size);
        c.outline = boolean(&m, "outline", c.outline);
        c.outline_color = color(&m, "outline_color", c.outline_color);
        c.outline_thickness = int(&m, "outline_thickness", 1, 10, c.outline_thickness);
        c.opacity = int(&m, "opacity", 10, 100, c.opacity);
        c.screen = int(&m, "screen", 0, 63, c.screen);
        c.offset_x = int(&m, "offset_x", -1000, 1000, c.offset_x);
        c.offset_y = int(&m, "offset_y", -1000, 1000, c.offset_y);
        c.visible = boolean(&m, "visible", c.visible);
        c.dark_mode = boolean(&m, "dark_mode", c.dark_mode);
        if let Some(Val::S(s)) = m.get("hotkey") {
            c.hotkey = s.clone();
        }
        c.tray_color = color(&m, "tray_color", c.tray_color);
        c.hide_on_click = boolean(&m, "hide_on_click", c.hide_on_click);
        c.hide_button = int(&m, "hide_button", 0, 2, c.hide_button);
        c
    }

    pub fn load() -> Config {
        for p in [Some(config_path()), v1_path(), legacy_path()].into_iter().flatten() {
            if let Ok(t) = fs::read_to_string(&p) {
                if let Some(m) = (P { s: t.as_bytes(), i: 0 }).object() {
                    return Config::from_map(m);
                }
            }
        }
        Config::default()
    }

    pub fn to_json(&self) -> String {
        let b = |v: bool| if v { "true" } else { "false" };
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            "{{\n  \"style\": \"{}\",\n  \"color\": \"{}\",\n  \"size\": {},\n  \"thickness\": {},\n  \"gap\": {},\n  \"center_dot\": {},\n  \"dot_size\": {},\n  \"outline\": {},\n  \"outline_color\": \"{}\",\n  \"outline_thickness\": {},\n  \"opacity\": {},\n  \"screen\": {},\n  \"offset_x\": {},\n  \"offset_y\": {},\n  \"visible\": {},\n  \"dark_mode\": {},\n  \"hotkey\": \"{}\",\n  \"tray_color\": \"{}\",\n  \"hide_on_click\": {},\n  \"hide_button\": {}\n}}\n",
            esc(&self.style), hex(self.color), self.size, self.thickness, self.gap, b(self.center_dot),
            self.dot_size, b(self.outline), hex(self.outline_color), self.outline_thickness, self.opacity,
            self.screen, self.offset_x, self.offset_y, b(self.visible), b(self.dark_mode), esc(&self.hotkey),
            hex(self.tray_color), b(self.hide_on_click), self.hide_button
        )
    }

    /// Atomic save (write temp file, then rename).
    pub fn save(&self) {
        let p = config_path();
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        let tmp = p.with_extension("json.tmp");
        if fs::write(&tmp, self.to_json()).and_then(|_| fs::rename(&tmp, &p)).is_err() {
            eprintln!("Could not save config to {}", p.display());
        }
    }
}
