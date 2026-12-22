//! A small anti-aliased painter for what plain GDI draws badly: glows, liquid, pixel art and
//! rounded wedges. Each drawing is a little premultiplied bitmap, blended once onto the frame.
#![allow(unsafe_op_in_unsafe_fn)]
use std::f32::consts::PI;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::*;

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    /// The first row this canvas holds: a band of a taller picture starts lower down, and
    /// everything drawn on it uses the whole picture's coordinates.
    pub top: i32,
    px: Vec<[f32; 4]>,
}
pub fn rgb3(c: u32) -> [f32; 3] {
    [
        ((c >> 16) & 255) as f32 / 255.,
        ((c >> 8) & 255) as f32 / 255.,
        (c & 255) as f32 / 255.,
    ]
}
/// Colour between `a` (t = 0) and `b` (t = 1), both 0xRRGGBB.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}
pub fn luma(c: u32) -> f32 {
    let [r, g, b] = rgb3(c);
    0.299 * r + 0.587 * g + 0.114 * b
}
/// Smooth start and end.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
/// Fast start, slight overshoot, settle.
pub fn spring(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3) * (1. + 2.2 * t)
}
impl Canvas {
    pub fn new(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        Canvas {
            w,
            h,
            top: 0,
            px: vec![[0.; 4]; (w * h) as usize],
        }
    }
    pub fn from_px(w: i32, h: i32, px: Vec<[f32; 4]>) -> Self {
        assert_eq!(px.len(), (w * h) as usize);
        Canvas { w, h, top: 0, px }
    }
    /// Rows `top`..`top + h` of a picture `w` wide.
    pub fn band(w: i32, top: i32, h: i32) -> Self {
        Canvas {
            top,
            ..Canvas::new(w, h)
        }
    }
    pub fn clear(&mut self) {
        self.px.fill([0.; 4]);
    }
    /// The premultiplied pixel at (x, y); clear outside.
    pub fn at(&self, x: i32, y: i32) -> [f32; 4] {
        if x < 0 || y < self.top || x >= self.w || y >= self.top + self.h {
            [0.; 4]
        } else {
            self.px[((y - self.top) * self.w + x) as usize]
        }
    }
    /// Lays a premultiplied pixel `p` over (x, y) at `a`.
    pub fn add(&mut self, x: i32, y: i32, p: [f32; 4], a: f32) {
        let q = &mut self.px[((y - self.top) * self.w + x) as usize];
        let keep = 1. - p[3] * a;
        for k in 0..4 {
            q[k] = p[k] * a + q[k] * keep;
        }
    }
    fn over(&mut self, x: i32, y: i32, c: [f32; 3], a: f32) {
        let p = &mut self.px[((y - self.top) * self.w + x) as usize];
        for k in 0..3 {
            p[k] = c[k] * a + p[k] * (1. - a);
        }
        p[3] = a + p[3] * (1. - a);
    }
    fn span(&self, b: [f32; 4]) -> (i32, i32, i32, i32) {
        (
            (b[0].floor() as i32).max(0),
            (b[1].floor() as i32).max(self.top),
            (b[2].ceil() as i32).min(self.w),
            (b[3].ceil() as i32).min(self.top + self.h),
        )
    }
    /// Paint where `sdf` is below zero (anti-aliased over one pixel) in `colour(x, y)`.
    pub fn paint(
        &mut self,
        b: [f32; 4],
        sdf: impl Fn(f32, f32) -> f32,
        colour: impl Fn(f32, f32) -> u32,
        alpha: f32,
    ) {
        let (x0, y0, x1, y1) = self.span(b);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - sdf(fx, fy)).clamp(0., 1.) * alpha;
                if cov > 0.003 {
                    self.over(x, y, rgb3(colour(fx, fy)), cov);
                }
            }
        }
    }
    /// A soft light around a shape, fading out over `radius` pixels; `weight` can favour a side.
    pub fn glow(
        &mut self,
        b: [f32; 4],
        sdf: impl Fn(f32, f32) -> f32,
        colour: u32,
        radius: f32,
        strength: f32,
        weight: impl Fn(f32, f32) -> f32,
    ) {
        let b = [b[0] - radius, b[1] - radius, b[2] + radius, b[3] + radius];
        let (x0, y0, x1, y1) = self.span(b);
        let c = rgb3(colour);
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = sdf(fx, fy).max(0.);
                if d < radius {
                    let a = strength * (1. - d / radius).powi(2) * weight(fx, fy).clamp(0., 1.);
                    if a > 0.003 {
                        self.over(x, y, c, a.min(1.));
                    }
                }
            }
        }
    }
    /// Writes premultiplied BGRA into `out` (4 bytes a pixel, same size).
    pub fn write(&self, out: &mut [u8]) {
        Canvas::pack(&self.px, out)
    }
    fn pack(px: &[[f32; 4]], out: &mut [u8]) {
        for (o, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(px) {
            let q = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
            o[0] = q(p[2]);
            o[1] = q(p[1]);
            o[2] = q(p[0]);
            o[3] = q(p[3]);
        }
    }
    /// Blend onto `dc` with its top-left at (x, y), device pixels. One bitmap, kept and grown
    /// as needed, serves every blit (small animations blit many times a second).
    pub unsafe fn blit(&self, dc: HDC, x: i32, y: i32) {
        thread_local! {
            static SHEET: std::cell::Cell<(HDC, HBITMAP, *mut u8, i32, i32)> =
                const { std::cell::Cell::new((null_mut(), null_mut(), null_mut(), 0, 0)) };
        }
        let (mut mem, mut bmp, mut bits, mut sw, mut sh) = SHEET.get();
        if bits.is_null() || sw < self.w || sh < self.h {
            if !mem.is_null() {
                DeleteDC(mem);
                DeleteObject(bmp);
            }
            (sw, sh) = (self.w.max(sw), self.h.max(sh));
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = sw;
            bi.bmiHeader.biHeight = -sh;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut raw = null_mut();
            bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut raw, null_mut(), 0);
            if bmp.is_null() {
                SHEET.set((null_mut(), null_mut(), null_mut(), 0, 0));
                return;
            }
            mem = CreateCompatibleDC(null_mut());
            SelectObject(mem, bmp);
            bits = raw as *mut u8;
            SHEET.set((mem, bmp, bits, sw, sh));
        }
        GdiFlush();
        for r in 0..self.h {
            let from = (r * self.w) as usize;
            let out = std::slice::from_raw_parts_mut(
                bits.add((r * sw * 4) as usize),
                (self.w * 4) as usize,
            );
            Canvas::pack(&self.px[from..from + self.w as usize], out);
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, x, y, self.w, self.h, mem, 0, 0, self.w, self.h, blend);
    }
}
/// Shows `draw`'s picture on a layered window, its corners rounded to `r` and anti-aliased (a
/// window region cuts them in steps). The window takes the size `w` x `h`.
pub unsafe fn present(
    win: windows_sys::Win32::Foundation::HWND,
    [w, h]: [i32; 2],
    r: f32,
    alpha: f32,
    draw: impl FnOnce(HDC),
) {
    use windows_sys::Win32::Foundation::{POINT, SIZE};
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() {
        return;
    }
    let mem = CreateCompatibleDC(null_mut());
    let old = SelectObject(mem, bmp);
    draw(mem);
    GdiFlush();
    let px = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
    round_corners(px, w, h, r);
    let (size, from) = (SIZE { cx: w, cy: h }, POINT { x: 0, y: 0 });
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: (alpha.clamp(0., 1.) * 255.) as u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
    UpdateLayeredWindow(
        win,
        null_mut(),
        std::ptr::null(),
        &size,
        mem,
        &from,
        0,
        &blend,
        ULW_ALPHA,
    );
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}
/// Makes an opaque BGRA picture a rounded, premultiplied one (GDI leaves its alpha undefined).
fn round_corners(px: &mut [u8], w: i32, h: i32, r: f32) {
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as i32 % w) as f32 + 0.5, (i as i32 / w) as f32 + 0.5);
        let side = x.min(w as f32 - x) < r && y.min(h as f32 - y) < r;
        let a = if side {
            (0.5 - rrect(x, y, 0., 0., w as f32, h as f32, r)).clamp(0., 1.)
        } else {
            1.
        };
        for c in &mut p[..3] {
            *c = (*c as f32 * a).round() as u8;
        }
        p[3] = (a * 255.).round() as u8;
    }
}
#[test]
fn corners_are_smooth() {
    let (w, h) = (40, 20);
    let mut px = vec![200u8; (w * h * 4) as usize];
    round_corners(&mut px, w, h, 8.);
    let a = |x: i32, y: i32| px[((y * w + x) * 4 + 3) as usize];
    assert_eq!((a(0, 0), a(20, 0), a(0, 10), a(20, 10)), (0, 255, 255, 255));
    assert!((0..10).any(|x| (1..255).contains(&a(x, 1))), "soft step");
}
/// Signed distance to a rounded rectangle (x, y, w, h, corner radius).
pub fn rrect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w / 2.).min(h / 2.);
    let qx = (px - x - w / 2.).abs() - (w / 2. - r);
    let qy = (py - y - h / 2.).abs() - (h / 2. - r);
    qx.max(0.).hypot(qy.max(0.)) + qx.max(qy).min(0.) - r
}
pub fn circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (px - cx).hypot(py - cy) - r
}
/// A line from a to b with round ends, `r` thick on each side.
pub fn segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32), r: f32) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((px - a.0) * dx + (py - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0., 1.);
    (px - a.0 - dx * t).hypot(py - a.1 - dy * t) - r
}
/// A ring slice: between radii `rin` and `rout`, centred on angle `mid` (radians, 0 = right,
/// clockwise on screen) spanning `half` each side, corners rounded by `round`.
#[allow(clippy::too_many_arguments)]
pub fn sector(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    rin: f32,
    rout: f32,
    mid: f32,
    half: f32,
    round: f32,
) -> f32 {
    let (dx, dy) = (px - cx, py - cy);
    let r = dx.hypot(dy);
    let mut a = dy.atan2(dx) - mid;
    while a > PI {
        a -= 2. * PI
    }
    while a < -PI {
        a += 2. * PI
    }
    let rc = round.min((rout - rin) / 2.);
    let qx = (r - (rin + rout) / 2.).abs() - ((rout - rin) / 2. - rc);
    let qy = if half >= PI {
        -1e3
    } else {
        (a.abs() - half) * r.max(1.) + rc
    };
    qx.max(0.).hypot(qy.max(0.)) + qx.max(qy).min(0.) - rc
}
/// Pixel art: rows of '#' (lit) and '.' cells.
pub fn cells(art: &[&str]) -> Vec<(f32, f32)> {
    let mut out = vec![];
    for (y, row) in art.iter().enumerate() {
        for (x, c) in row.chars().enumerate() {
            if c == '#' {
                out.push((x as f32, y as f32))
            }
        }
    }
    out
}
pub const SUN: [&str; 9] = [
    "....#....",
    ".#.....#.",
    ".........",
    "...###...",
    "#..###..#",
    "...###...",
    ".........",
    ".#.....#.",
    "....#....",
];
pub const MOON: [&str; 9] = [
    "...##...#",
    "..##.....",
    ".##...#..",
    ".##......",
    ".##......",
    ".###....#",
    "..####...",
    "...#####.",
    ".........",
];
pub const GHOST: [&str; 10] = [
    "...####...",
    "..######..",
    ".########.",
    ".#..##..#.",
    ".#..##..#.",
    ".########.",
    ".########.",
    ".########.",
    ".########.",
    ".#.##.##.#",
];
pub const PUMPKIN: [&str; 9] = [
    "....#.....",
    "...##.....",
    ".########.",
    "##########",
    "##.####.##",
    "##########",
    "###....###",
    "##########",
    ".########.",
];
pub const BAT_UP: [&str; 5] = [
    "#.........#",
    "##..#.#..##",
    "###########",
    "..#######..",
    "....#.#....",
];
pub const BAT_DOWN: [&str; 5] = [
    "...........",
    "....#.#....",
    "..#######..",
    "###########",
    "#...#.#...#",
];
pub const CAT: [&str; 8] = [
    "#......#.",
    "##....##.",
    "########.",
    "#.####.##",
    "########.",
    "###..###.",
    ".######..",
    ".#.##.#..",
];
pub const CAT_SHUT: [&str; 8] = [
    "#......#.",
    "##....##.",
    "########.",
    "#########",
    "#.####.#.",
    "###..###.",
    ".######..",
    ".#.##.#..",
];
pub const ROBOT_L: [&str; 9] = [
    "....#....",
    "....#....",
    ".#######.",
    ".#.#.####",
    ".#######.",
    ".##...##.",
    ".#######.",
    "##.###.##",
    "..#...#..",
];
pub const ROBOT_R: [&str; 9] = [
    "....#....",
    "....#....",
    ".#######.",
    "####.#.#.",
    ".#######.",
    ".##...##.",
    ".#######.",
    "##.###.##",
    "..#...#..",
];
pub const SLIME: [&str; 7] = [
    "...####...",
    "..######..",
    ".########.",
    "##.####.##",
    "##########",
    "####..####",
    ".########.",
];
pub const UFO: [&str; 5] = [
    "...###...",
    "..#####..",
    ".#######.",
    "#########",
    "..#####..",
];
pub const OWL: [&str; 9] = [
    "#.......#",
    "##.....##",
    "#########",
    "#..###..#",
    "#..###..#",
    "####.####",
    ".#######.",
    ".#######.",
    "..#...#..",
];
pub const OWL_SHUT: [&str; 9] = [
    "#.......#",
    "##.....##",
    "#########",
    "#########",
    "#.......#",
    "####.####",
    ".#######.",
    ".#######.",
    "..#...#..",
];
/// Sun and moon cells paired so each sun pixel flies to a moon pixel when the theme flips.
pub fn morph_pairs() -> Vec<((f32, f32), (f32, f32))> {
    let (sun, moon) = (cells(&SUN), cells(&MOON));
    let n = sun.len().max(moon.len());
    (0..n)
        .map(|i| (sun[i % sun.len()], moon[(i * 7) % moon.len()]))
        .collect()
}
/// A repeatable pseudo-random number in 0..1 for `i`.
pub fn noise(i: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xffff) as f32 / 65535.
}
#[test]
fn shapes_cover_their_inside() {
    assert!(rrect(5., 5., 0., 0., 10., 10., 3.) < 0.);
    assert!(rrect(11., 5., 0., 0., 10., 10., 3.) > 0.);
    assert!(sector(0., -50., 0., 0., 40., 60., -PI / 2., 0.3, 4.) < 0.);
    assert!(sector(50., 0., 0., 0., 40., 60., -PI / 2., 0.3, 4.) > 0.);
    assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
    let mut c = Canvas::new(10, 10);
    c.paint(
        [0., 0., 10., 10.],
        |x, y| circle(x, y, 5., 5., 3.),
        |_, _| 0xff0000,
        1.,
    );
    assert!(c.px[55][0] > 0.99 && c.px[0][3] == 0.);
    assert_eq!(cells(&SUN).len(), 17);
}
