//! Software rasteriser that reproduces the Qt paintEvent of the Python app.
//! Output is premultiplied ARGB32 (what a compositor expects for a 32-bit visual).
use crate::config::Config;

pub fn side(c: &Config) -> i32 {
    let mut reach = c.gap + c.size + c.thickness + c.outline_thickness;
    reach = reach.max(c.dot_size + c.outline_thickness);
    (2 * (reach + 6)).max(32)
}

struct Buf {
    n: usize,
    px: Vec<[f32; 4]>, // premultiplied r,g,b,a
}
impl Buf {
    fn blend(&mut self, x: i32, y: i32, rgb: u32, a: f32) {
        if x < 0 || y < 0 || x >= self.n as i32 || y >= self.n as i32 || a <= 0.0 {
            return;
        }
        let p = &mut self.px[y as usize * self.n + x as usize];
        let (r, g, b) = (((rgb >> 16) & 255) as f32 / 255.0, ((rgb >> 8) & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0);
        let k = 1.0 - a;
        p[0] = r * a + p[0] * k;
        p[1] = g * a + p[1] * k;
        p[2] = b * a + p[2] * k;
        p[3] = a + p[3] * k;
    }
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32, op: f32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.blend(xx, yy, rgb, op);
            }
        }
    }
    /// Anti-aliased ring centred on (cx,cy) with stroke centred at radius r.
    fn ring(&mut self, cx: i32, cy: i32, r: f32, width: f32, rgb: u32, op: f32) {
        let (r_in, r_out) = (r - width / 2.0, r + width / 2.0);
        let ext = (r_out + 2.0) as i32;
        for y in cy - ext..=cy + ext {
            for x in cx - ext..=cx + ext {
                let dx = x as f32 + 0.5 - cx as f32;
                let dy = y as f32 + 0.5 - cy as f32;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = (d - r_in + 0.5).min(r_out - d + 0.5).clamp(0.0, 1.0);
                self.blend(x, y, rgb, cov * op);
            }
        }
    }
}

/// Returns (side, premultiplied ARGB pixels, row-major side*side).
pub fn render(c: &Config) -> (i32, Vec<u32>) {
    let n = side(c);
    let mut b = Buf { n: n as usize, px: vec![[0.0; 4]; (n * n) as usize] };
    let op = c.opacity as f32 / 100.0;
    let (cx, cy) = (n / 2, n / 2);
    let (t, g, s) = (c.thickness, c.gap, c.size);
    let o = if c.outline { c.outline_thickness } else { 0 };
    let style = c.style.as_str();

    let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
    if style == "Cross" || style == "T-Shape" {
        let half = t / 2;
        rects.push((cx - g - s, cy - half, s, t)); // left
        rects.push((cx + g, cy - half, s, t)); // right
        rects.push((cx - half, cy + g, t, s)); // bottom
        if style == "Cross" {
            rects.push((cx - half, cy - g - s, t, s)); // top
        }
    }
    if c.center_dot || style == "Dot" {
        let d = if style != "Dot" { c.dot_size } else { c.dot_size.max(t) };
        rects.push((cx - d / 2, cy - d / 2, d, d));
    }
    if o > 0 {
        for &(x, y, w, h) in &rects {
            b.rect(x - o, y - o, w + 2 * o, h + 2 * o, c.outline_color, op);
        }
    }
    for &(x, y, w, h) in &rects {
        b.rect(x, y, w, h, c.color, op);
    }
    if style == "Circle" {
        if o > 0 {
            b.ring(cx, cy, s as f32, (t + 2 * o) as f32, c.outline_color, op);
        }
        b.ring(cx, cy, s as f32, t as f32, c.color, op);
    }
    let out = b
        .px
        .iter()
        .map(|p| {
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
            (q(p[3]) << 24) | (q(p[0]) << 16) | (q(p[1]) << 8) | q(p[2])
        })
        .collect();
    (n, out)
}
