//! Opening and closing the main window, after the ChatGPT launch pin: on nothing but the
//! desktop, ChatGPT's mark pops up on a white tile, tilts, and a pill grows out of it; the mark
//! slides into the pill's corner as GPT AKS's header appears on it, the pill straightens and
//! rises into place, the rows come up out of a blur and only then does the window fill in
//! behind them. Closing: the window's background goes, the rows fall away blurring, the
//! header pill flashes neon colours as it sinks to the middle, folds into the mark, which
//! settles, pulses once and is gone.
//!
//! Frames are drawn here on a premultiplied canvas from one picture of the window (its
//! background left out); the window shows them through a layered window.
use crate::fx::{self, Canvas};
use std::f32::consts::PI;

/// Opening length and closing length, seconds.
pub const OPEN: f32 = 1.95;
pub const CLOSE: f32 = 1.85;

pub struct Scene<'a> {
    /// The window's client area without its background (premultiplied), device pixels.
    pub pic: &'a Canvas,
    /// ChatGPT's mark for the white tile, square.
    pub logo: &'a Canvas,
    /// GPT AKS's own header logo: centre x, centre y, size (client px).
    pub mark: (f32, f32, f32),
    /// The header band (top, height) and the rows (top, height), client px.
    pub head: (i32, i32),
    pub rows: &'a [(i32, i32)],
    pub bg: u32,
    pub card: u32,
    pub line: u32,
    pub z: f32,
    /// Where the client's top-left sits in the frame.
    pub m: f32,
}

/// Lays `from` (x, y, w, h) of `src` with its centre at (cx, cy), scaled (sx, sy), turned by
/// `turn` radians, at `alpha`.
#[allow(clippy::too_many_arguments)]
pub fn put(
    out: &mut Canvas,
    src: &Canvas,
    from: [i32; 4],
    cx: f32,
    cy: f32,
    sx: f32,
    sy: f32,
    turn: f32,
    alpha: f32,
) {
    if alpha <= 0.004 || sx < 0.01 || sy < 0.01 || from[2] <= 0 || from[3] <= 0 {
        return;
    }
    if turn.abs() < 1e-4 && (sx - 1.).abs() < 1e-3 && (sy - 1.).abs() < 1e-3 {
        let ox = (cx - from[2] as f32 / 2.).round() as i32;
        let oy = (cy - from[3] as f32 / 2.).round() as i32;
        for y in 0..from[3] {
            let ty = oy + y;
            if ty < out.top || ty >= out.top + out.h {
                continue;
            }
            for x in 0..from[2] {
                let tx = ox + x;
                if tx < 0 || tx >= out.w {
                    continue;
                }
                let p = src.at(from[0] + x, from[1] + y);
                if p[3] > 0.002 {
                    out.add(tx, ty, p, alpha);
                }
            }
        }
        return;
    }
    let (hw, hh) = (from[2] as f32 * sx / 2., from[3] as f32 * sy / 2.);
    let (c, s) = (turn.cos(), turn.sin());
    let ex = hw * c.abs() + hh * s.abs() + 1.;
    let ey = hw * s.abs() + hh * c.abs() + 1.;
    let x0 = ((cx - ex).floor() as i32).max(0);
    let x1 = ((cx + ex).ceil() as i32).min(out.w);
    let y0 = ((cy - ey).floor() as i32).max(out.top);
    let y1 = ((cy + ey).ceil() as i32).min(out.top + out.h);
    let (fx0, fy0) = (from[0] as f32, from[1] as f32);
    let (fw, fh) = (from[2] as f32, from[3] as f32);
    if turn.abs() < 1e-4 {
        // Scaled only: each column's source x is worked out once.
        let cols: Vec<(i32, i32, f32)> = (x0..x1)
            .map(|x| {
                let u = fx0 + fw / 2. + (x as f32 + 0.5 - cx) / sx - 0.5;
                let ix = u.floor() as i32;
                (x, ix, u - ix as f32)
            })
            .filter(|&(_, ix, _)| ix >= from[0] - 1 && ix < from[0] + from[2])
            .collect();
        let inside = |x: i32, y: i32| {
            x >= from[0] && y >= from[1] && x < from[0] + from[2] && y < from[1] + from[3]
        };
        for y in y0..y1 {
            let v = fy0 + fh / 2. + (y as f32 + 0.5 - cy) / sy - 0.5;
            let iy = v.floor() as i32;
            if iy < from[1] - 1 || iy >= from[1] + from[3] {
                continue;
            }
            let ay = v - iy as f32;
            for &(x, ix, ax) in &cols {
                let tap = |x: i32, y: i32| if inside(x, y) { src.at(x, y) } else { [0.; 4] };
                let (p00, p10, p01, p11) = (
                    tap(ix, iy),
                    tap(ix + 1, iy),
                    tap(ix, iy + 1),
                    tap(ix + 1, iy + 1),
                );
                let w00 = (1. - ax) * (1. - ay);
                let w10 = ax * (1. - ay);
                let w01 = (1. - ax) * ay;
                let w11 = ax * ay;
                let mut p = [0.; 4];
                for k in 0..4 {
                    p[k] = p00[k] * w00 + p10[k] * w10 + p01[k] * w01 + p11[k] * w11;
                }
                if p[3] > 0.002 {
                    out.add(x, y, p, alpha);
                }
            }
        }
        return;
    }
    let get = |x: i32, y: i32| {
        if x < from[0] || y < from[1] || x >= from[0] + from[2] || y >= from[1] + from[3] {
            [0.; 4]
        } else {
            src.at(x, y)
        }
    };
    for y in y0..y1 {
        for x in x0..x1 {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let u = fx0 + fw / 2. + (dx * c + dy * s) / sx - 0.5;
            let v = fy0 + fh / 2. + (-dx * s + dy * c) / sy - 0.5;
            if u < fx0 - 1. || v < fy0 - 1. || u > fx0 + fw || v > fy0 + fh {
                continue;
            }
            let (ix, iy) = (u.floor() as i32, v.floor() as i32);
            let (ax, ay) = (u - ix as f32, v - iy as f32);
            let (p00, p10, p01, p11) = (
                get(ix, iy),
                get(ix + 1, iy),
                get(ix, iy + 1),
                get(ix + 1, iy + 1),
            );
            let mut p = [0.; 4];
            for k in 0..4 {
                let top = p00[k] + (p10[k] - p00[k]) * ax;
                let bottom = p01[k] + (p11[k] - p01[k]) * ax;
                p[k] = top + (bottom - top) * ay;
            }
            if p[3] > 0.002 {
                out.add(x, y, p, alpha);
            }
        }
    }
}

/// `from` of `src` blurred by about `r` px, at half size (lay it back at twice the scale),
/// with room for the blur on each side.
pub fn blurred(src: &Canvas, from: [i32; 4], r: i32) -> Canvas {
    let r = (r / 2).max(1);
    let (fw, fh) = (from[2] / 2, from[3] / 2);
    let (w, h) = (fw + 2 * r, fh + 2 * r);
    let mut px = vec![[0.; 4]; (w * h) as usize];
    for y in 0..fh {
        for x in 0..fw {
            let (sx, sy) = (from[0] + 2 * x, from[1] + 2 * y);
            let q = [
                src.at(sx, sy),
                src.at(sx + 1, sy),
                src.at(sx, sy + 1),
                src.at(sx + 1, sy + 1),
            ];
            let mut p = [0.; 4];
            for c in 0..4 {
                p[c] = (q[0][c] + q[1][c] + q[2][c] + q[3][c]) / 4.;
            }
            px[((y + r) * w + x + r) as usize] = p;
        }
    }
    // Two box passes each way come close to a gaussian.
    let k = (r / 2).max(1) as usize;
    let mut line = vec![[0.; 4]; w.max(h) as usize];
    for _ in 0..2 {
        for y in 0..h {
            box1(&mut px, (y * w) as usize, 1, w as usize, k, &mut line);
        }
        for x in 0..w {
            box1(&mut px, x as usize, w as usize, h as usize, k, &mut line);
        }
    }
    Canvas::from_px(w, h, px)
}

/// A running-sum box blur of radius `k` along `n` pixels starting at `at`, `step` apart.
fn box1(px: &mut [[f32; 4]], at: usize, step: usize, n: usize, k: usize, line: &mut [[f32; 4]]) {
    let take = |px: &[[f32; 4]], i: isize| -> [f32; 4] {
        if i < 0 || i as usize >= n {
            [0.; 4]
        } else {
            px[at + i as usize * step]
        }
    };
    let mut sum = [0f32; 4];
    for i in -(k as isize)..=(k as isize) {
        let p = take(px, i);
        for c in 0..4 {
            sum[c] += p[c];
        }
    }
    let d = (2 * k + 1) as f32;
    for (i, slot) in line.iter_mut().enumerate().take(n) {
        for c in 0..4 {
            slot[c] = sum[c] / d;
        }
        let (add, sub) = (
            take(px, i as isize + k as isize + 1),
            take(px, i as isize - k as isize),
        );
        for c in 0..4 {
            sum[c] += add[c] - sub[c];
        }
    }
    for (i, p) in line.iter().enumerate().take(n) {
        px[at + i * step] = *p;
    }
}

/// A rounded box of size (w, h) and corner `r`, centred on (cx, cy) and turned by `turn`.
fn turned(cx: f32, cy: f32, w: f32, h: f32, r: f32, turn: f32) -> impl Fn(f32, f32) -> f32 {
    let (c, s) = (turn.cos(), turn.sin());
    move |x: f32, y: f32| {
        let (dx, dy) = (x - cx, y - cy);
        let (lx, ly) = (dx * c + dy * s, -dx * s + dy * c);
        fx::rrect(lx, ly, -w / 2., -h / 2., w, h, r)
    }
}

/// The bounds of a box of size (w, h) turned by `turn`, grown by `pad`.
fn reach(cx: f32, cy: f32, w: f32, h: f32, turn: f32, pad: f32) -> [f32; 4] {
    let (c, s) = (turn.cos().abs(), turn.sin().abs());
    let ex = w / 2. * c + h / 2. * s + pad;
    let ey = w / 2. * s + h / 2. * c + pad;
    [cx - ex, cy - ey, cx + ex, cy + ey]
}

/// ChatGPT's mark on its white tile, `size` px, turned by `turn`.
fn tile(out: &mut Canvas, s: &Scene, cx: f32, cy: f32, size: f32, turn: f32, alpha: f32) {
    if size < 1. || alpha <= 0.01 {
        return;
    }
    let shape = turned(cx, cy, size, size, size * 0.24, turn);
    let all = reach(cx, cy, size, size, turn, 2.);
    out.glow(all, &shape, 0x000000, 12. * s.z, 0.3 * alpha, |_, _| 1.);
    out.paint(
        all,
        &shape,
        |_, y| fx::mix(0xffffff, 0xe9e9ee, (y - cy + size / 2.) / size),
        alpha,
    );
    out.paint(all, |x, y| shape(x, y).abs() - 0.5, |_, _| 0xd6d6dc, alpha);
    let k = size * 0.64 / s.logo.w.max(1) as f32;
    put(
        out,
        s.logo,
        [0, 0, s.logo.w, s.logo.h],
        cx,
        cy,
        k,
        k,
        turn,
        alpha,
    );
}

/// The header as a pill: a card body (seen at `body`), lit by `glow` (colour, strength), and
/// the header's own parts on it (seen at `parts`), centred on (cx, cy), width `pw`.
#[allow(clippy::too_many_arguments)]
fn pill(
    out: &mut Canvas,
    s: &Scene,
    cx: f32,
    cy: f32,
    pw: f32,
    ph: f32,
    turn: f32,
    body: (u32, f32),
    glow: (u32, f32),
    parts: f32,
) {
    let r = (ph / 2.).min(20. * s.z);
    let shape = turned(cx, cy, pw, ph, r, turn);
    let pad = 30. * s.z;
    let all = reach(cx, cy, pw, ph, turn, 2.);
    let _ = pad;
    if glow.1 > 0.01 {
        out.glow(all, &shape, glow.0, 26. * s.z, glow.1, |_, _| 1.);
    }
    if body.1 > 0.01 {
        out.glow(all, &shape, 0x000000, 14. * s.z, 0.28 * body.1, |_, _| 1.);
        out.paint(all, &shape, |_, _| body.0, body.1);
        out.paint(
            all,
            |x, y| shape(x, y).abs() - 0.5 * s.z,
            |_, _| fx::mix(s.line, glow.0, glow.1),
            body.1,
        );
    }
    if parts > 0.01 {
        let (top, height) = s.head;
        let k = (pw / (s.pic.w as f32 - 48. * s.z).max(1.)).min(1.);
        put(
            out,
            s.pic,
            [0, top, s.pic.w, height],
            cx,
            cy,
            k,
            k,
            turn,
            parts,
        );
    }
}

/// A row of the window: lowered by `dy`, grown by `grow`, blurred by `blur` px, at `alpha`.
#[allow(clippy::too_many_arguments)]
fn row(out: &mut Canvas, s: &Scene, top: i32, height: i32, dy: f32, grow: f32, blur: f32, a: f32) {
    if a <= 0.01 {
        return;
    }
    let cx = s.m + s.pic.w as f32 / 2.;
    let cy = s.m + top as f32 + height as f32 / 2. + dy;
    // Only rows that reach this band of the frame.
    let half = height as f32 * grow / 2. + blur * 2. + 4.;
    if cy + half < out.top as f32 || cy - half > (out.top + out.h) as f32 {
        return;
    }
    let from = [0, top, s.pic.w, height];
    let r = blur.round() as i32;
    if r < 2 {
        put(out, s.pic, from, cx, cy, grow, grow, 0., a);
    } else {
        let b = blurred(s.pic, from, r);
        put(
            out,
            &b,
            [0, 0, b.w, b.h],
            cx,
            cy,
            2. * grow,
            2. * grow,
            0.,
            a,
        );
    }
}

/// The window's background filling in (or going) at `a`.
fn backdrop(out: &mut Canvas, s: &Scene, a: f32) {
    if a <= 0.01 {
        return;
    }
    let m = s.m as i32;
    let [r, g, b] = fx::rgb3(s.bg);
    for y in m.max(out.top)..(m + s.pic.h).min(out.top + out.h) {
        for x in m..(m + s.pic.w).min(out.w) {
            out.add(x, y, [r, g, b, 1.], a);
        }
    }
}

/// Draws frame `t` (opening, or closing) over `bands` at once, one thread a band, each band
/// written into its rows of `out` (premultiplied BGRA of the whole frame).
pub fn frame(bands: &mut [Canvas], s: &Scene, t: f32, closing: bool, out: &mut [u8]) {
    let mut rest = out;
    let mut jobs = vec![];
    for b in bands.iter_mut() {
        let (mine, more) = rest.split_at_mut((b.w * b.h * 4) as usize);
        rest = more;
        jobs.push((b, mine));
    }
    std::thread::scope(|scope| {
        for (b, mine) in jobs {
            scope.spawn(move || {
                if closing {
                    close(b, s, t)
                } else {
                    open(b, s, t)
                }
                b.write(mine);
            });
        }
    });
}

fn span(t: f32, from: f32, len: f32) -> f32 {
    fx::ease((t - from) / len)
}

/// One opening frame at `t` seconds.
pub fn open(out: &mut Canvas, s: &Scene, t: f32) {
    out.clear();
    let z = s.z;
    let (cw, ch) = (s.pic.w as f32, s.pic.h as f32);
    let (cx, cy) = (s.m + cw / 2., s.m + ch / 2.);
    let hy = s.m + s.head.0 as f32 + s.head.1 as f32 / 2.;
    let size = 64. * z;
    let (pw_full, ph_full) = (cw - 48. * z, s.head.1 as f32 - 8. * z);
    // The window fills in last, under everything; the pill's own body goes only once the fill
    // is whole (both half seen at once let the desktop through: a pale, washed-out flash).
    let fill = span(t, 1.45, 0.3);
    let body = 1. - span(t, 1.75, 0.2);
    backdrop(out, s, fill);
    for (j, &(top, height)) in s.rows.iter().enumerate() {
        let v = ((t - 1.15 - 0.07 * j as f32) / 0.5).clamp(0., 1.);
        let e = fx::ease(v);
        row(
            out,
            s,
            top,
            height,
            (1. - e) * 90. * z,
            1. + 0.1 * (1. - e),
            (1. - e) * 20. * z,
            fx::ease(v * 1.6),
        );
    }
    let pop = fx::spring(t / 0.32);
    let tilt = -0.14 * span(t, 0.3, 0.25);
    let grow = span(t, 0.48, 0.32);
    let lift = span(t, 1.05, 0.3);
    let turn = tilt * (1. - 0.5 * grow) * (1. - lift);
    let (px, py) = (cx, cy + (hy - cy) * lift);
    if t >= 0.48 {
        let pw = size + (pw_full - size) * grow;
        let ph = size + (ph_full - size) * grow;
        pill(
            out,
            s,
            px,
            py,
            pw,
            ph,
            turn,
            (s.card, body),
            (0, 0.),
            span(t, 0.85, 0.25),
        );
    }
    // The mark slides to where GPT AKS's own logo sits on the header and hands over to it.
    let slide = span(t, 0.72, 0.3);
    let (ox, oy) = (s.mark.0 - cw / 2., s.mark.1 - (hy - s.m));
    let (c, sn) = (turn.cos(), turn.sin());
    let (dx, dy) = (ox * slide, oy * slide);
    let size_now = size * pop + (s.mark.2 - size) * slide;
    tile(
        out,
        s,
        px + dx * c - dy * sn,
        py + dx * sn + dy * c,
        size_now,
        if t < 0.48 { tilt } else { turn },
        1. - span(t, 0.92, 0.14),
    );
}

/// The neon flashes of the closing header: colour and strength at `t`.
fn flash(t: f32) -> (u32, f32) {
    const STEPS: [(f32, u32); 7] = [
        (0.10, 0x18d8ff),
        (0.24, 0xff2bd6),
        (0.38, 0x000000),
        (0.50, 0xffe14d),
        (0.62, 0xff8a1f),
        (0.74, 0xff5fd2),
        (0.90, 0x000000),
    ];
    let mut cur = (0, 0.);
    for (i, &(at, colour)) in STEPS.iter().enumerate() {
        let end = STEPS.get(i + 1).map_or(at + 0.14, |n| n.0);
        if t >= at && t < end && colour != 0 {
            let k = (t - at) / (end - at);
            cur = (colour, (k / 0.25).min(1.) * (1. - 0.4 * k));
        }
    }
    cur
}

/// One closing frame at `t` seconds.
pub fn close(out: &mut Canvas, s: &Scene, t: f32) {
    out.clear();
    let z = s.z;
    let (cw, ch) = (s.pic.w as f32, s.pic.h as f32);
    let (cx, cy) = (s.m + cw / 2., s.m + ch / 2.);
    let hy = s.m + s.head.0 as f32 + s.head.1 as f32 / 2.;
    let size = 64. * z;
    let (pw_full, ph_full) = (cw - 48. * z, s.head.1 as f32 - 8. * z);
    // The pill comes up over the whole window first, then the window goes (see `open`).
    backdrop(out, s, 1. - span(t, 0.12, 0.15));
    for (j, &(top, height)) in s.rows.iter().enumerate() {
        let v = ((t - 0.08 - 0.07 * j as f32) / 0.45).clamp(0., 1.);
        let e = fx::ease(v);
        row(
            out,
            s,
            top,
            height,
            e * 110. * z,
            1. + 0.06 * e,
            e * 22. * z,
            1. - e,
        );
    }
    let (neon, lit) = flash(t);
    let sink = span(t, 0.3, 0.6);
    let fold = span(t, 0.95, 0.28);
    let settle = span(t, 1.25, 0.25);
    let wobble = 0.09 * (t * 9.).sin() * (1. - span(t, 0.8, 0.3));
    let turn = wobble + 0.2 * fold * (1. - settle);
    let pop = 1. + 0.05 * (PI * (t / 0.3).clamp(0., 1.)).sin();
    let pw = (pw_full * (1. - 0.28 * sink) * pop) * (1. - fold) + size * fold;
    let ph = (ph_full * pop) * (1. - fold) + size * fold;
    let right = 0.18 * cw;
    let px = cx + right * fold * (1. - settle);
    let py = hy + (cy - hy) * sink;
    let body = span(t, 0., 0.12) * (1. - span(t, 1.15, 0.12));
    if body > 0.01 {
        pill(
            out,
            s,
            px,
            py,
            pw,
            ph,
            turn,
            (fx::mix(s.card, neon, 0.85 * lit), body),
            (neon, lit),
            1. - span(t, 0.92, 0.15),
        );
    }
    // The mark: out of the folding pill, back to the middle, a pulse, then gone.
    let pulse = 1. + 0.14 * (PI * ((t - 1.5) / 0.15).clamp(0., 1.)).sin();
    let gone = 1. - span(t, 1.65, 0.2);
    tile(
        out,
        s,
        px,
        py,
        size * pulse * gone,
        turn,
        span(t, 1.08, 0.12),
    );
}
