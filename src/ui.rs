#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{EM_SETLIMITTEXT, EM_SETSEL},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
    },
};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    /// Popups over the tab: add an account (Codex sign-in, API key, local server, Basalt
    /// presets) and connect Codex.
    Plan,
    Api,
    Local,
    Basalt,
    Setup,
    /// The Aks tab: copies of Codex, each with its own sign-in.
    Twins,
}
/// A popup over the list rather than a page of its own.
fn is_sheet(p: Page) -> bool {
    matches!(p, Plan | Api | Local | Basalt | Setup)
}
#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    Go(Page),
    Back,
    Theme,
    Save,
    Connect,
    Select(usize),
    Pick(usize),
    Temp,
    CancelLogin,
    Scroll(i32),
    /// A click that must do nothing (on a popup, between its controls).
    Stay,
    /// A click beside a popup: closes it.
    Outside,
    /// The tick at the end of a name being edited in place.
    RenameOk,
    /// Opens or closes the Add account menu.
    Menu,
    /// Opens or closes the search field.
    Search,
    /// The row's X: starts (or, while it counts down, cancels) removing that account.
    Drop(usize),
    /// The row's pencil: renames that account in place.
    Edit(usize),
    /// Aks: make a new copy, open one, rename one, or remove one (with the X's countdown).
    NewTwin,
    OpenTwin(usize),
    EditTwin(usize),
    DropTwin(usize),
}
/// Width of the tab rail on the window's left (layout units).
const RAIL: i32 = 76;
use Cmd::*;
use Page::*;
type Box4 = [i32; 4];
/// A dropdown row: name, help line, command, colour swatches, chosen.
type MenuRow = (String, String, Cmd, Option<[u32; 5]>, bool);
struct Hit {
    bounds: Box4,
    cmd: Cmd,
}
struct Colors {
    bg: u32,
    ink: u32,
    soft: u32,
    card: u32,
    line: u32,
    tint: u32,
    green: u32,
    primary: u32,
    /// Text on a primary button.
    on: u32,
    red: u32,
    field: u32,
    dark: bool,
    theme: u8,
}
/// Kela only (banana yellow with midnight blue); `theme` is the stored
/// number, kept so old vaults load, and ignored.
fn colors(dark: bool, theme: u8) -> Colors {
    let c = |bg, ink, soft, card, line, tint, green, primary, on, red, field| Colors {
        bg,
        ink,
        soft,
        card,
        line,
        tint,
        green,
        primary,
        on,
        red,
        field,
        dark,
        theme,
    };
    // Kela by day: banana yellow, pale cards, deep-teal ink, gold edges.
    match dark {
        false => c(
            0xfbda4b, 0x0b4a4a, 0x245a58, 0xfae9a0, 0xe0ab1c, 0xfae36f, 0x0f5d57, 0x0b4a4a,
            0xfbda4b, 0xa3261b, 0xfdf0bf,
        ),
        // Kela by night: deep teal, warm cream text, ripe gold buttons.
        true => c(
            0x062a2a, 0xfae36f, 0xe3b32a, 0x0b4a4a, 0x2a7672, 0x0e5553, 0xfbda4b, 0xfbda4b,
            0x0b4a4a, 0xff8a80, 0x083636,
        ),
    }
}
/// Windows' icon font: Windows 10 has only the older one (same signs, same codes).
pub(crate) fn icon_face() -> &'static str {
    static FACE: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| unsafe {
        let want = "Segoe Fluent Icons";
        let dc = CreateCompatibleDC(null_mut());
        let f = CreateFontW(
            16,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            0,
            0,
            wide(want).as_ptr(),
        );
        let old = SelectObject(dc, f);
        let mut got = [0u16; 64];
        let n = GetTextFaceW(dc, 64, got.as_mut_ptr()).max(1) as usize - 1;
        SelectObject(dc, old);
        DeleteObject(f);
        DeleteDC(dc);
        if String::from_utf16_lossy(&got[..n]) == want {
            want
        } else {
            "Segoe MDL2 Assets"
        }
    })
}
/// A plan's line for its tag, and when it ends.
fn plan_line<'a>(s: &'a crate::vault::Store, key: &str) -> (&'a str, Option<i64>) {
    match s.plans.get(key) {
        Some(line) => (line, s.plan_ends.get(key).copied()),
        None => ("Checking plan…", None),
    }
}
/// The line on an account's tag, whatever its kind or state.
fn account_line<'a>(s: &'a crate::vault::Store, a: &Profile) -> (&'a str, Option<i64>) {
    match a.kind.as_str() {
        _ if !a.on => ("Off", None),
        _ if !a.ready() => ("Set up", None),
        "Plan" => plan_line(s, &a.id),
        "API" => ("Pay per use", None),
        _ => ("Expiry ∞", None),
    }
}
/// Remaining charge as the recharge slider shows it: red when low, yellow half, green full.
fn charge_colour(level: f32) -> u32 {
    if level < 0.45 {
        fx::mix(0xff3b30, 0xf5d90a, (level - 0.12) / 0.33)
    } else {
        fx::mix(0xf5d90a, 0x34e03b, (level - 0.45) / 0.45)
    }
}
fn rgb(c: u32) -> u32 {
    (c & 0xff00) | ((c & 255) << 16) | (c >> 16)
}
struct Draw {
    /// What lies under the Add account plus (bitmap, window rect), saved while painting.
    under: std::cell::Cell<Option<(HBITMAP, RECT)>>,
    /// The expiry tags' moving parts (device pixels), repainted alone while they move.
    tags: std::cell::RefCell<Vec<(i32, i32, u32, usize)>>,
    dc: HDC,
    z: f32,
    c: Colors,
    hits: Vec<Hit>,
    hot: Option<Cmd>,
    focus: Option<usize>,
    /// Where x = 0 lies (layout units): the pages are drawn right of the tab rail.
    ox: i32,
}
impl Draw {
    fn x(&self, n: i32) -> i32 {
        (n as f32 * self.z).round() as i32
    }
    fn rect(&self, [x, y, w, h]: Box4) -> RECT {
        RECT {
            left: self.x(x + self.ox),
            top: self.x(y),
            right: self.x(x + w + self.ox),
            bottom: self.x(y + h),
        }
    }
    /// A rounded box with a thin edge. Only its corners need smoothing: the rest is plain fills.
    fn card(&self, b: Box4, r: i32, color: u32, edge: u32) {
        let rc = self.rect(b);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let rad = (r as f32 * self.z).min(w.min(h) as f32 / 2.);
        let n = (rad.ceil() as i32).min((w + 1) / 2).min((h + 1) / 2);
        unsafe {
            let mut clip = RECT::default();
            if GetClipBox(self.dc, &mut clip) != 0
                && (clip.right <= rc.left
                    || clip.left >= rc.right
                    || clip.bottom <= rc.top
                    || clip.top >= rc.bottom)
            {
                return;
            }
            let brush = GetStockObject(DC_BRUSH);
            let old = SetDCBrushColor(self.dc, rgb(edge));
            let fill = |x0: i32, y0: i32, x1: i32, y1: i32| {
                if x0 < x1 && y0 < y1 {
                    let r = RECT {
                        left: rc.left + x0,
                        top: rc.top + y0,
                        right: rc.left + x1,
                        bottom: rc.top + y1,
                    };
                    FillRect(self.dc, &r, brush);
                }
            };
            fill(n, 0, w - n, h);
            fill(0, n, w, h - n);
            SetDCBrushColor(self.dc, rgb(color));
            fill(n, 1, w - n, h - 1);
            fill(1, n, w - 1, h - n);
            SetDCBrushColor(self.dc, old);
            // Left, then right; top, then bottom (a box too small for four gets fewer).
            let mut done_x = 0;
            for x0 in [0, w - n] {
                let x0 = x0.max(done_x);
                done_x = x0 + n.min(w - x0);
                let mut done_y = 0;
                for y0 in [0, h - n] {
                    let y0 = y0.max(done_y);
                    done_y = y0 + n.min(h - y0);
                    if done_x <= x0 || done_y <= y0 {
                        continue;
                    }
                    let mut c = fx::Canvas::new(done_x - x0, done_y - y0);
                    let d = |x: f32, y: f32| {
                        fx::rrect(
                            x + x0 as f32,
                            y + y0 as f32,
                            0.,
                            0.,
                            w as f32,
                            h as f32,
                            rad,
                        )
                    };
                    c.paint(
                        [0., 0., n as f32, n as f32],
                        d,
                        |x, y| fx::mix(edge, color, -0.5 - d(x, y)),
                        1.,
                    );
                    c.blit(self.dc, rc.left + x0, rc.top + y0);
                }
            }
        }
    }
    fn label(&self, b: Box4, s: &str, size: i32, weight: i32, color: u32, center: bool) {
        unsafe {
            let face = font(self.z, size, weight);
            let old = SelectObject(self.dc, face);
            SetTextColor(self.dc, rgb(color));
            SetBkMode(self.dc, TRANSPARENT as i32);
            let mut rc = self.rect(b);
            let flags = DT_SINGLELINE
                | DT_NOPREFIX
                | DT_VCENTER
                | DT_END_ELLIPSIS
                | if center { DT_CENTER } else { DT_LEFT };
            DrawTextW(self.dc, wide(s).as_ptr(), -1, &mut rc, flags);
            SelectObject(self.dc, old);
            DeleteObject(face);
        }
    }
    fn text(&self, b: Box4, s: &str, size: i32) {
        self.label(b, s, size, 600, self.c.ink, false)
    }
    fn dim(&self, b: Box4, s: &str) {
        self.label(b, s, 14, 400, self.c.soft, false)
    }
    fn button(&mut self, b: Box4, s: &str, cmd: Cmd, primary: bool) {
        let hot = self.hot == Some(cmd) || self.focus == Some(self.hits.len());
        let fill = match (primary, hot) {
            (true, true) => fx::mix(self.c.primary, 0xffffff, 0.16),
            (true, false) => self.c.primary,
            (false, true) => self.c.tint,
            _ => self.c.card,
        };
        self.card(
            b,
            10,
            fill,
            if hot {
                self.c.green
            } else if primary {
                fill
            } else {
                self.c.line
            },
        );
        self.label(
            b,
            s,
            14,
            600,
            if primary { self.c.on } else { self.c.ink },
            true,
        );
        self.hits.push(Hit { bounds: b, cmd })
    }
    /// Lays `color` over box `b` at `alpha` (what lies under a popup dims).
    fn shade(&self, b: Box4, color: u32, alpha: f32) {
        if alpha <= 0.004 {
            return;
        }
        unsafe {
            let r = self.rect(b);
            let mem = CreateCompatibleDC(self.dc);
            let bmp = CreateCompatibleBitmap(self.dc, 1, 1);
            let old = SelectObject(mem, bmp);
            SetPixel(mem, 0, 0, rgb(color));
            AlphaBlend(
                self.dc,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                mem,
                0,
                0,
                1,
                1,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (255. * alpha.min(1.)) as u8,
                    AlphaFormat: 0,
                },
            );
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
    }
    /// Renaming in place: a field stretches from the name and its pencil (`from` wide) to
    /// `full` wide (`t` 0..1), like search; a tick at its end saves. Returns the text box.
    #[allow(clippy::too_many_arguments)]
    fn rename_field(&mut self, x: i32, y: i32, from: i32, full: i32, name: &str, t: f32) -> Box4 {
        let w = from + ((full - from).max(0) as f32 * fx::ease(t)) as i32;
        let b = [x - 10, y - 2, w, 30];
        let (card, edge) = (self.c.field, self.c.green);
        let z = self.z;
        self.fx(b, 8, |c, m| {
            let (x0, y0) = m(b[0] as f32, b[1] as f32);
            let shape =
                |px: f32, py: f32| fx::rrect(px, py, x0, y0, w as f32 * z, 30. * z, 15. * z);
            let all = [0., 0., c.w as f32, c.h as f32];
            c.glow(all, shape, 0x000000, 7. * z, 0.08, |_, _| 1.);
            c.paint(all, shape, |_, _| card, 1.);
            c.paint(all, |px, py| shape(px, py).abs() - 0.6 * z, |_, _| edge, 1.);
        });
        // Until the text box takes over, the name stays where it was.
        if t < 1. {
            self.label([x + 2, y + 1, w - 48, 24], name, 16, 400, self.c.ink, false)
        }
        let ok = [b[0] + w - 28, y + 1, 24, 24];
        let hot = self.hot == Some(RenameOk);
        let fill = if hot {
            fx::mix(self.c.primary, 0xffffff, 0.16)
        } else {
            self.c.primary
        };
        self.card(ok, 12, fill, fill);
        self.glyph(ok, "\u{E73E}", 11, self.c.on);
        self.hits.push(Hit {
            bounds: ok,
            cmd: RenameOk,
        });
        [x + 2, y + 1, (w - 44).max(20), 24]
    }
    fn field(&self, b: Box4, name: &str) {
        self.dim([b[0], b[1] - 25, b[2], 20], name);
        self.card(b, 9, self.c.field, self.c.line)
    }
    /// Draw on an anti-aliased canvas over layout box `b` grown by `pad`. `f` gets the canvas
    /// and a map from layout units to canvas pixels (its scale is `self.z`).
    fn fx(
        &self,
        b: Box4,
        pad: i32,
        f: impl FnOnce(&mut fx::Canvas, &dyn Fn(f32, f32) -> (f32, f32)),
    ) {
        let r = self.rect([b[0] - pad, b[1] - pad, b[2] + 2 * pad, b[3] + 2 * pad]);
        // Only what the repaint covers is drawn (the moving tags repaint just themselves).
        let mut clip = RECT::default();
        if unsafe { GetClipBox(self.dc, &mut clip) } != 0
            && (clip.right <= r.left
                || clip.left >= r.right
                || clip.bottom <= r.top
                || clip.top >= r.bottom)
        {
            return;
        }
        let mut c = fx::Canvas::new(r.right - r.left, r.bottom - r.top);
        let (z, ox, oy) = (self.z, r.left as f32, r.top as f32);
        let shift = self.ox as f32;
        f(&mut c, &|x, y| ((x + shift) * z - ox, y * z - oy));
        unsafe { c.blit(self.dc, r.left, r.top) }
    }
    /// A Segoe Fluent Icons glyph centred in `b`.
    fn glyph(&self, b: Box4, g: &str, size: i32, color: u32) {
        unsafe {
            let face = CreateFontW(
                -((size as f32 * self.z).round() as i32),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide(icon_face()).as_ptr(),
            );
            let old = SelectObject(self.dc, face);
            SetTextColor(self.dc, rgb(color));
            SetBkMode(self.dc, TRANSPARENT as i32);
            let mut rc = self.rect(b);
            DrawTextW(
                self.dc,
                wide(g).as_ptr(),
                -1,
                &mut rc,
                DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOCLIP,
            );
            SelectObject(self.dc, old);
            DeleteObject(face);
        }
    }
    /// The day/night switch: a pill with a rounded square knob; by day it sits right with a
    /// pixel sun and a warm glow, by night left with a pixel moon and a blue glow. While it
    /// moves (`k` from 0 night to 1 day) the pixels scatter and gather into the other picture.
    fn day_night(&mut self, b: Box4, k: f32) {
        let hot = self.hot == Some(Theme) || self.focus == Some(self.hits.len());
        let [x, y, w, h] = b.map(|v| v as f32);
        let kh = h - 6.;
        let kx = x + 3. + k * (w - 6. - kh);
        let (kcx, kcy) = (kx + kh / 2., y + h / 2.);
        let glow = fx::mix(0x8fa2ff, 0xffa41c, k);
        let wave = (k * std::f32::consts::PI).sin();
        let z = self.z;
        self.fx(b, 9, |c, m| {
            let (x0, y0) = m(x, y);
            let (sw, sh) = (w * z, h * z);
            let track = |px: f32, py: f32| fx::rrect(px, py, x0, y0, sw, sh, sh / 2.);
            let all = [0., 0., c.w as f32, c.h as f32];
            c.paint(all, track, |_, _| fx::mix(0x101114, 0xe9e6e0, k), 1.);
            c.paint(
                all,
                |px, py| track(px, py).abs() - 0.6 * z,
                |_, _| fx::mix(0x2c2e35, 0xcfcac2, k),
                1.,
            );
            let (qx, qy) = m(kx, y + 3.);
            let q = kh * z;
            let knob = |px: f32, py: f32| fx::rrect(px, py, qx, qy, q, q, 8. * z);
            let (cx, cy) = m(kcx, kcy);
            let side = k * 2. - 1.;
            c.glow(
                [qx, qy, qx + q, qy + q],
                knob,
                glow,
                (if hot { 9. } else { 7. }) * z,
                0.95,
                |px, py| {
                    let (dx, dy) = (px - cx, py - cy);
                    let n = dx.hypot(dy).max(1.);
                    0.35 + 0.65 * ((dx * side - dy * side * 0.5) / n).max(0.)
                },
            );
            let face = fx::mix(0x2b2e3a, 0xfaf8f4, fx::ease((k - 0.25) * 2.));
            c.paint(all, knob, |_, _| face, 1.);
            c.paint(all, |px, py| knob(px, py).abs() - 0.7 * z, |_, _| glow, 0.9);
            let cell = q * 0.74 / 9.;
            let (gx, gy) = (cx - cell * 4.5, cy - cell * 4.5);
            let ink = if fx::luma(face) > 0.5 {
                0x2a2a2a
            } else {
                0xeef0fa
            };
            for (i, (sun, moon)) in fx::morph_pairs().into_iter().enumerate() {
                let e = fx::ease(k);
                let jx = (fx::noise(i as u32 * 2) - 0.5) * 7. * cell * wave;
                let jy = (fx::noise(i as u32 * 2 + 1) - 0.5) * 7. * cell * wave;
                let px = gx + (moon.0 + (sun.0 - moon.0) * e) * cell + cell / 2. + jx;
                let py = gy + (moon.1 + (sun.1 - moon.1) * e) * cell + cell / 2. + jy;
                let s = cell * 0.84 * (1. - 0.4 * wave);
                c.paint(
                    [px - s, py - s, px + s, py + s],
                    |a, b2| fx::rrect(a, b2, px - s / 2., py - s / 2., s, s, s * 0.2),
                    |_, _| ink,
                    1.,
                );
            }
        });
        self.hits.push(Hit {
            bounds: b,
            cmd: Theme,
        })
    }
    /// Search: a round button that stretches into a field (`t` 0 closed, 1 open) as its glass
    /// turns from a left-leaning to a right-leaning handle.
    fn search(&mut self, right: i32, y: i32, open_w: i32, t: f32) {
        let w = 40 + ((open_w - 40) as f32 * fx::ease(t)) as i32;
        let b = [right - w, y, w, 40];
        let hot = self.hot == Some(Search) || self.focus == Some(self.hits.len());
        let (card, edge) = (self.c.field, if hot { self.c.green } else { self.c.line });
        let ink = self.c.ink;
        let z = self.z;
        let turn = fx::ease(t);
        self.fx(b, 8, |c, m| {
            let (x0, y0) = m(b[0] as f32, b[1] as f32);
            let (sw, sh) = (b[2] as f32 * z, 40. * z);
            let shape = |px: f32, py: f32| fx::rrect(px, py, x0, y0, sw, sh, 20. * z);
            let all = [0., 0., c.w as f32, c.h as f32];
            c.glow(all, shape, 0x000000, 7. * z, 0.07, |_, _| 1.);
            c.paint(all, shape, |_, _| card, 1.);
            c.paint(all, |px, py| shape(px, py).abs() - 0.5 * z, |_, _| edge, 1.);
            let (gx, gy) = m(b[0] as f32 + 20., y as f32 + 19.);
            let a = std::f32::consts::FRAC_PI_4 * (3. - 2. * turn);
            let (r, s) = (6. * z, 1.4 * z);
            c.paint(
                all,
                |px, py| (fx::circle(px, py, gx, gy, r)).abs() - s / 1.2,
                |_, _| ink,
                1.,
            );
            let (hx, hy) = (gx + a.cos() * (r + 0.6 * z), gy + a.sin() * (r + 0.6 * z));
            let (ex, ey) = (gx + a.cos() * (r + 5.5 * z), gy + a.sin() * (r + 5.5 * z));
            c.paint(
                all,
                |px, py| fx::segment(px, py, (hx, hy), (ex, ey), s),
                |_, _| ink,
                1.,
            );
        });
        self.hits.push(Hit {
            bounds: [b[0], b[1], 40, 40],
            cmd: Search,
        })
    }
    /// One limit as a recharge slider: a glass pill filled with liquid up to what is left,
    /// red when nearly spent, yellow halfway, green when full. `t` runs the fill-up (0..1).
    fn recharge(&self, x: i32, y: i32, w: i32, name: &str, win: Option<usage::Window>, t: f32) {
        let Some(win) = usage::current(win) else {
            self.label([x, y, 40, 18], name, 12, 600, self.c.soft, false);
            let b = [x + 42, y + 1, w - 42 - 112, 16];
            self.card(b, 8, self.c.line, self.c.line);
            self.label([x + w - 108, y, 108, 18], "—", 12, 400, self.c.soft, false);
            return;
        };
        let left = if win.resets == 0 {
            100.
        } else {
            (100. - win.used).clamp(0., 100.)
        };
        let when = if win.resets == 0 {
            "fresh".to_owned()
        } else {
            usage::left(win.resets)
        };
        self.charge(
            x,
            y,
            w,
            name,
            left / 100.,
            &format!("{}% left", left.round()),
            &when,
            t,
        )
    }
    /// The recharge slider itself: `full` 0..1 of charge, its two labels, fill-up `t` (0..1).
    #[allow(clippy::too_many_arguments)]
    fn charge(&self, x: i32, y: i32, w: i32, name: &str, full: f32, pct: &str, when: &str, t: f32) {
        self.label([x, y, 40, 18], name, 12, 600, self.c.soft, false);
        let bw = w - 42 - 112;
        let b = [x + 42, y + 1, bw, 16];
        let dark = self.c.dark;
        let level = full * fx::ease(t);
        let colour = charge_colour(level);
        let wobble = (1. - t).max(0.);
        let phase = t * 22.;
        let z = self.z;
        self.fx(b, 7, |c, m| {
            let (x0, y0) = m(b[0] as f32, b[1] as f32);
            let (sw, sh) = (bw as f32 * z, 16. * z);
            let all = [0., 0., c.w as f32, c.h as f32];
            let track = |px: f32, py: f32| fx::rrect(px, py, x0, y0, sw, sh, sh / 2.);
            if level > 0.02 {
                c.glow(all, track, colour, 6. * z, 0.22 + 0.25 * level, |_, _| 1.);
            }
            let glass = if dark { 0x1a1716 } else { 0xeceae6 };
            c.paint(all, track, |_, _| fx::mix(glass, colour, 0.14), 1.);
            let (ix, iy, iw, ih) = (x0 + 2. * z, y0 + 2. * z, sw - 4. * z, sh - 4. * z);
            let inner = |px: f32, py: f32| fx::rrect(px, py, ix, iy, iw, ih, ih / 2.);
            let cy = iy + ih / 2.;
            let edge = |py: f32| {
                let v = ((py - cy) / (ih / 2.)).clamp(-1., 1.);
                ix + level * iw + 2.2 * z * (1. - v * v) - 2.2 * z
                    + wobble * 2.6 * z * (py / z * 0.9 + phase).sin()
            };
            if level > 0.005 {
                c.paint(
                    all,
                    |px, py| inner(px, py).max(px - edge(py)),
                    |px, py| {
                        let along = ((px - ix) / (edge(py) - ix).max(1.)).clamp(0., 1.);
                        let base = fx::mix(fx::mix(colour, 0x000000, 0.45), colour, along);
                        if py < iy + ih * 0.38 {
                            fx::mix(base, 0xffffff, 0.32)
                        } else {
                            base
                        }
                    },
                    1.,
                );
            }
            c.paint(
                all,
                |px, py| inner(px, py).max((py - (iy + 1.4 * z)).abs() - 0.5 * z),
                |_, _| 0xffffff,
                0.3,
            );
        });
        self.label([x + w - 108, y, 58, 18], pct, 12, 700, self.c.ink, false);
        self.label([x + w - 50, y, 50, 18], when, 12, 400, self.c.soft, false);
    }
    /// Add account: a button that is only a living plus (the pin's): in turn on the right, top,
    /// left and bottom arm a ring rises edge-on round the arm, slides out to its tip turning
    /// to face you, and folds back in, while GPT AKS is in front.
    fn add_button(&mut self, b: Box4, cmd: Cmd, t: f32) {
        self.button(b, "", cmd, true);
        let ib = b;
        // Keep the button under the plus, so each frame redraws just the plus over it.
        unsafe {
            let r = self.rect(ib);
            let mut clip = RECT::default();
            GetClipBox(self.dc, &mut clip);
            if clip.left <= r.left
                && clip.top <= r.top
                && clip.right >= r.right
                && clip.bottom >= r.bottom
            {
                let bmp = CreateCompatibleBitmap(self.dc, r.right - r.left, r.bottom - r.top);
                let mem = CreateCompatibleDC(self.dc);
                let old = SelectObject(mem, bmp);
                BitBlt(
                    mem,
                    0,
                    0,
                    r.right - r.left,
                    r.bottom - r.top,
                    self.dc,
                    r.left,
                    r.top,
                    SRCCOPY,
                );
                SelectObject(mem, old);
                DeleteDC(mem);
                if let Some((b, _)) = self.under.replace(Some((bmp, r))) {
                    DeleteObject(b);
                }
            }
        }
        self.plus_ring(ib, t);
    }
    fn plus_ring(&self, ib: Box4, t: f32) {
        let ink = self.c.on;
        let shade = fx::mix(ink, self.c.primary, 0.38);
        let z = self.z;
        self.fx(ib, 0, |c, m| {
            let all = [0., 0., c.w as f32, c.h as f32];
            let (cx, cy) = m(
                ib[0] as f32 + ib[2] as f32 / 2.,
                ib[1] as f32 + ib[3] as f32 / 2.,
            );
            let (arm, k) = (8.8 * z, 2.2 * z);
            // A puffy tube: bright along its middle, shaded toward its edges.
            let tube = |d: f32, k: f32| fx::mix(shade, ink, (-d / k).clamp(0., 1.).sqrt());
            // Each arm's turn takes a second: right, top, left, bottom.
            let n = t.floor() as i32;
            let q = t - n as f32;
            let dir = [(1., 0.), (0., -1.), (-1., 0.), (0., 1.)][n.rem_euclid(4) as usize];
            let s = if q < 0.2 {
                0.
            } else if q < 0.42 {
                fx::ease((q - 0.2) / 0.22)
            } else if q < 0.52 {
                1.
            } else if q < 0.74 {
                1. - fx::ease((q - 0.52) / 0.22)
            } else {
                0.
            };
            let th = s * std::f32::consts::FRAC_PI_2;
            let rad = arm;
            let reach = 7.6 * z * th.sin();
            let (rx, ry) = (cx + dir.0 * reach, cy + dir.1 * reach);
            let perp = (-dir.1, dir.0);
            let kr = k;
            // The ring in short pieces: those behind the arm first, the rest over it.
            let ring = |c: &mut fx::Canvas, front: bool| {
                if s <= 0. && front {
                    return;
                }
                let seg = 36;
                for i in 0..seg {
                    let a0 = i as f32 / seg as f32 * std::f32::consts::TAU;
                    let a1 = (i + 1) as f32 / seg as f32 * std::f32::consts::TAU;
                    let mid = (a0 + a1) / 2.;
                    if s > 0. && (mid.sin() * (0.47 - q) >= 0.) != front {
                        continue;
                    }
                    let p = |a: f32| {
                        (
                            rx + perp.0 * rad * a.cos() + dir.0 * rad * th.sin() * a.sin(),
                            ry + perp.1 * rad * a.cos() + dir.1 * rad * th.sin() * a.sin(),
                        )
                    };
                    let (p0, p1) = (p(a0), p(a1));
                    let bb = [
                        p0.0.min(p1.0) - kr - 2.,
                        p0.1.min(p1.1) - kr - 2.,
                        p0.0.max(p1.0) + kr + 2.,
                        p0.1.max(p1.1) + kr + 2.,
                    ];
                    let seg_d = move |u: f32, v: f32| fx::segment(u, v, p0, p1, kr);
                    c.paint(bb, seg_d, |u, v| tube(seg_d(u, v), kr), 1.);
                }
            };
            ring(c, false);
            let plus = |u: f32, v: f32| {
                fx::segment(
                    u,
                    v,
                    (cx - dir.0 * arm, cy - dir.1 * arm),
                    (cx + dir.0 * arm, cy + dir.1 * arm),
                    k,
                )
            };
            c.glow(all, plus, 0x000000, 3. * z, 0.18, |_, _| 1.);
            c.paint(all, plus, |u, v| tube(plus(u, v), k), 1.);
            ring(c, true);
        });
    }
    /// The row's X: a flat circle. Pressed, it stretches left into a plain pill with a glowing
    /// red core counting down three seconds (a click on it keeps the account); at zero the core
    /// turns green with a tick and the account is removed.
    fn drop_button(&mut self, x: i32, y: i32, cmd: Cmd, gone: Option<Instant>) {
        let e = gone.map_or(0., |g| g.elapsed().as_secs_f32());
        let open = if gone.is_some() {
            fx::spring(e / 0.3)
        } else {
            0.
        };
        let pw = 32. + 118. * open;
        let b = [x + 32 - pw as i32, y, pw as i32, 32];
        let hot = self.hot == Some(cmd) || self.focus == Some(self.hits.len());
        let done = e >= 3.;
        let core = if done { 0x3ee06a } else { 0xff2d2d };
        let z = self.z;
        let pulse = 0.75 + 0.25 * (e * 7.).sin();
        self.fx(b, 12, |c, m| {
            let all = [0., 0., c.w as f32, c.h as f32];
            let (x0, y0) = m(b[0] as f32, y as f32);
            let (w, h) = (pw * z, 32. * z);
            let shape = |u: f32, v: f32| fx::rrect(u, v, x0, y0, w, h, h / 2.);
            // A flat body with a thin border.
            let (body, edge) = if hot {
                (0x0b4a4a, 0xe84b40)
            } else {
                (0x062a2a, self.c.line)
            };
            c.paint(all, shape, |_, _| body, 1.);
            c.paint(all, |u, v| shape(u, v).abs() - 0.6 * z, |_, _| edge, 1.);
            let (cx, cy) = (x0 + w / 2., y0 + h / 2.);
            if gone.is_some() {
                let r = 11. * z * open.min(1.);
                c.glow(
                    all,
                    |u, v| fx::circle(u, v, cx, cy, r),
                    core,
                    11. * z,
                    0.9 * pulse,
                    |_, _| 1.,
                );
                c.paint(
                    all,
                    |u, v| fx::circle(u, v, cx, cy, r),
                    |u, v| {
                        let d = (u - cx + 3. * z).hypot(v - cy + 3. * z) / r;
                        fx::mix(fx::mix(core, 0xffffff, 0.45), core, d)
                    },
                    1.,
                );
                if done {
                    let s = 0.7 * z;
                    c.paint(
                        all,
                        |u, v| fx::segment(u, v, (cx - 4. * z, cy), (cx - 1. * z, cy + 3. * z), s),
                        |_, _| 0xffffff,
                        1.,
                    );
                    c.paint(
                        all,
                        |u, v| {
                            fx::segment(
                                u,
                                v,
                                (cx - 1. * z, cy + 3. * z),
                                (cx + 4.5 * z, cy - 3.5 * z),
                                s,
                            )
                        },
                        |_, _| 0xffffff,
                        1.,
                    );
                } else {
                    // The ring around the core empties as the seconds run out.
                    let left = (1. - e / 3.).clamp(0., 1.);
                    let half = std::f32::consts::PI * left;
                    c.paint(
                        all,
                        |u, v| {
                            fx::sector(
                                u,
                                v,
                                cx,
                                cy,
                                r + 2. * z,
                                r + 3.2 * z,
                                -std::f32::consts::FRAC_PI_2 + half,
                                half,
                                0.6 * z,
                            )
                        },
                        |_, _| 0xffd0d0,
                        0.9,
                    );
                }
            } else {
                let (s, k) = (5. * z, 1.2 * z);
                for (a, b2) in [((-s, -s), (s, s)), ((-s, s), (s, -s))] {
                    c.paint(
                        all,
                        |u, v| fx::segment(u, v, (cx + a.0, cy + a.1), (cx + b2.0, cy + b2.1), k),
                        |_, _| if hot { 0xff8a8a } else { 0xf2f2f4 },
                        1.,
                    );
                }
            }
        });
        if gone.is_some() && open > 0.6 {
            let secs = (3. - e).ceil().max(0.) as i32;
            let side = (pw as i32 - 32) / 2;
            let (lt, rt) = if done {
                ("Removed".to_owned(), String::new())
            } else {
                ("Remove".to_owned(), format!("{secs}s"))
            };
            self.label([b[0] + 8, y, side, 32], &lt, 11, 700, 0xf2f2f4, true);
            self.label(
                [b[0] + pw as i32 - side - 8, y, side, 32],
                &rt,
                13,
                700,
                0xffb3b3,
                true,
            );
        }
        self.hits.push(Hit { bounds: b, cmd })
    }
    /// The plan's expiry as a dark tag with a little pixel friend that changes from white (a
    /// month or more left) a shade each day to black on the last day. Returns its width.
    #[allow(clippy::too_many_arguments)]
    fn expiry(
        &self,
        x: i32,
        y: i32,
        max: i32,
        tag: &str,
        line: &str,
        end: Option<i64>,
        who: usize,
        t: f32,
    ) -> i32 {
        let days = end.map(usage::days_left);
        let text = match days {
            Some(d) if !line.starts_with("No ") => {
                format!("{line}  ·  {d} {}", if d == 1 { "day" } else { "days" })
            }
            _ => line.to_owned(),
        };
        // The plan's tag leads the pill in its own colour ("PLUS  Expiry 14 Jan 2027 · 26 days").
        let tw = if tag.is_empty() {
            0
        } else {
            self.measure(tag, 11, 700) + 8
        };
        let w = (self.measure(&text, 12, 600) + 52 + tw).min(max);
        let pill = if self.c.dark { 0x000000 } else { 0x161618 };
        self.card(
            [x, y, w, 24],
            12,
            pill,
            if self.c.dark { 0x3a3a3e } else { pill },
        );
        let tone = days.map_or(0xffffff, |d| {
            fx::mix(0x0c0c0c, 0xffffff, d.min(30) as f32 / 30.)
        });
        self.tags.borrow_mut().push((x, y, tone, who));
        self.friend(x, y, tone, who, t);
        if tw > 0 {
            let ink = chooser::tag_colours(tag, true).1;
            self.label([x + 38, y, tw, 24], tag, 11, 700, ink, false);
        }
        self.label(
            [x + 38 + tw, y, w - 46 - tw, 24],
            &text,
            12,
            600,
            0xffffff,
            false,
        );
        w
    }
    /// The expiry tag's little friend over its own patch of the dark pill, at time `t`.
    fn friend(&self, x: i32, y: i32, tone: u32, who: usize, t: f32) {
        let edge = (fx::luma(tone) < 0.45).then_some(0x8a8a8a);
        let pill = if self.c.dark { 0x000000 } else { 0x161618 };
        self.card([x + 8, y + 2, 22, 20], 0, pill, pill);
        self.fx([x + 8, y + 2, 22, 20], 0, |c, m| {
            let all = [0., 0., c.w as f32, c.h as f32];
            let px = |c: &mut fx::Canvas, cx: f32, cy: f32, s: f32, a: f32| {
                let all = [cx - s - 2., cy - s - 2., cx + s + 2., cy + s + 2.];
                if let Some(e) = edge {
                    c.paint(
                        all,
                        |u, v| {
                            fx::rrect(
                                u,
                                v,
                                cx - s / 2. - 0.6,
                                cy - s / 2. - 0.6,
                                s + 1.2,
                                s + 1.2,
                                s * 0.25,
                            )
                        },
                        |_, _| e,
                        a,
                    );
                }
                c.paint(
                    all,
                    |u, v| fx::rrect(u, v, cx - s / 2., cy - s / 2., s, s, s * 0.2),
                    |_, _| tone,
                    a,
                );
            };
            let (ox, oy) = m(x as f32 + 8., y as f32 + 2.);
            let z = self.z;
            // Pixel art centred in the patch, `sx`/`sy` squashing it about its bottom.
            let sprite =
                |c: &mut fx::Canvas, art: &[&str], cell: f32, dy: f32, sx: f32, sy: f32| {
                    let cols = art[0].len() as f32;
                    let rows = art.len() as f32;
                    let left = ox + (22. * z - cols * cell * sx) / 2.;
                    let base = oy + (20. * z + rows * cell) / 2. + dy;
                    for (cx, cy) in fx::cells(art) {
                        px(
                            c,
                            left + (cx + 0.5) * cell * sx,
                            base - (rows - cy - 0.5) * cell * sy,
                            cell * 0.9 * sx.min(sy),
                            1.,
                        );
                    }
                };
            let blink = |period: f32| (t % period) < 0.16;
            if who >= FRIENDS {
                // Mirror a unique pattern of ears, cheeks and feet around a blinking face.
                let mut bits = (who - FRIENDS).wrapping_mul(40503) ^ 0x6b39;
                let lift = (t * 3. + who as f32).sin() * z;
                for y in 0..9 {
                    for x in 0..5 {
                        let on = match (x, y) {
                            (2, 3 | 4) => blink(2.8),
                            (4, 6) => false,
                            (1.., 2..=6) => true,
                            _ => {
                                let lit = bits & 1 != 0;
                                bits >>= 1;
                                lit
                            }
                        };
                        if on {
                            for col in [x, 9 - x] {
                                px(
                                    c,
                                    ox + (3.35 + col as f32 * 1.7) * z,
                                    oy + (3.2 + y as f32 * 1.7) * z + lift,
                                    1.55 * z,
                                    1.,
                                );
                            }
                        }
                    }
                }
                return;
            }
            match who {
                3 => {
                    // A cat that blinks and hops now and then.
                    let p = t % 2.6;
                    let hop = if p < 0.4 {
                        -(p / 0.4 * std::f32::consts::PI).sin() * 2. * z
                    } else {
                        0.
                    };
                    let art: &[&str] = if blink(3.1) { &fx::CAT_SHUT } else { &fx::CAT };
                    sprite(c, art, 1.75 * z, hop, 1., 1.);
                }
                4 => {
                    // A robot whose antenna light pulses while its eyes look side to side.
                    let look = if (t % 2.4) < 1.2 {
                        &fx::ROBOT_L
                    } else {
                        &fx::ROBOT_R
                    };
                    sprite(c, look, 1.7 * z, 0., 1., 1.);
                    let a = 0.25 + 0.75 * ((t * 5.).sin() * 0.5 + 0.5);
                    let cell = 1.7 * z;
                    let (lx, ly) = (ox + 11. * z, oy + (20. * z - 9. * cell) / 2. - 0.6 * cell);
                    c.paint(
                        all,
                        |u, v| fx::circle(u, v, lx, ly, cell * 0.65),
                        |_, _| tone,
                        a,
                    );
                }
                5 => {
                    // A slime bouncing: squashed on landing, stretched in the air.
                    let p = (t * 1.6) % 1.;
                    let air = (p * std::f32::consts::PI).sin();
                    let squash = 1. - 0.22 * (1. - air).powi(4);
                    sprite(c, &fx::SLIME, 1.75 * z, -air * 3.2 * z, 2. - squash, squash);
                }
                6 => {
                    // A flying saucer: it hovers, its lights run round and its beam flickers.
                    let bob = (t * 2.6).sin() * 1.2 * z;
                    let cell = 1.6 * z;
                    let beam = 0.15 + 0.25 * ((t * 11.).sin() * 0.5 + 0.5);
                    let (bx, by) = (ox + 11. * z, oy + 12. * z + bob);
                    c.paint(
                        all,
                        |u, v| {
                            let half = 1.5 * z + (v - by) * 0.55;
                            (u - bx).abs().max(by - v).max(v - (oy + 19.5 * z)) - half
                        },
                        |_, _| tone,
                        beam,
                    );
                    sprite(c, &fx::UFO, cell, bob - 6.5 * z, 1., 1.);
                    let on = (t * 6.) as i32 % 4;
                    let left = ox + (22. * z - 9. * cell) / 2.;
                    let ly = oy + (20. * z + 5. * cell) / 2. + bob - 6.5 * z - 1.5 * cell;
                    for k in 0..4 {
                        let lx = left + (1.5 + 2. * k as f32) * cell;
                        let a = if k == on { 1. } else { 0.25 };
                        c.paint(
                            all,
                            |u, v| fx::circle(u, v, lx, ly, cell * 0.42),
                            |_, _| 0xffd54a,
                            a,
                        );
                    }
                }
                7 => {
                    // An owl that blinks and sways on its branch.
                    let sway = (t * 1.8).sin() * 0.6 * z;
                    let art: &[&str] = if blink(2.7) { &fx::OWL_SHUT } else { &fx::OWL };
                    sprite(c, art, 1.7 * z, sway.abs() * -0.6, 1., 1.);
                }
                0 => {
                    let bob = (t * 4.).sin() * 1.1;
                    let cell = 1.55 * z;
                    for (cx, cy) in fx::cells(&fx::GHOST) {
                        px(
                            c,
                            ox + (cx + 7.) * cell,
                            oy + (cy * 1.55 + 2.5 + bob) * z + cell / 2.,
                            cell * 0.9,
                            1.,
                        );
                    }
                    // Speed lines trail behind, flickering as it floats.
                    for i in 0..3 {
                        let a = 0.2 + 0.5 * ((t * 9. + i as f32 * 1.7).sin() * 0.5 + 0.5);
                        let ly = oy + (7. + i as f32 * 3.5 + bob) * z;
                        let len = (3. + 2. * (i % 2) as f32) * z;
                        c.paint(
                            all,
                            |u, v| {
                                fx::segment(
                                    u,
                                    v,
                                    (ox + 9.5 * z - len, ly),
                                    (ox + 9.5 * z, ly),
                                    0.5 * z,
                                )
                            },
                            |_, _| tone,
                            a,
                        );
                    }
                }
                1 => {
                    let cells = fx::cells(&fx::PUMPKIN);
                    let n = cells.len() as f32;
                    let p = t % 3.2;
                    let cell = 1.8 * z;
                    for (i, (cx, cy)) in cells.into_iter().enumerate() {
                        let rank = fx::noise(i as u32 + 11);
                        let on = (p - rank * 1.3) / 0.25;
                        let off = (2.9 - rank * 0.5 - p) / 0.2;
                        let a = on.min(off).clamp(0., 1.);
                        if a > 0. && (i as f32) < n {
                            px(
                                c,
                                ox + 1. * z + cx * cell + cell / 2.,
                                oy + 2. * z + cy * cell + cell / 2.,
                                cell * 0.88 * (0.6 + 0.4 * a),
                                a,
                            );
                        }
                    }
                }
                _ => {
                    let (cx, cy) = (ox + 10. * z, oy + 10. * z);
                    let r = 8.6 * z;
                    c.paint(
                        all,
                        |u, v| fx::circle(u, v, cx, cy, r).abs() - 0.6 * z,
                        |_, _| tone,
                        0.3,
                    );
                    let spin = t * 4.2;
                    c.paint(
                        all,
                        |u, v| {
                            fx::sector(u, v, cx, cy, r - 0.7 * z, r + 0.7 * z, spin, 0.85, 0.7 * z)
                        },
                        |_, _| tone,
                        1.,
                    );
                    let art: &[&str] = if (t * 7.) as i32 % 2 == 0 {
                        &fx::BAT_UP
                    } else {
                        &fx::BAT_DOWN
                    };
                    let cell = 1.15 * z;
                    for (bx, by) in fx::cells(art) {
                        px(
                            c,
                            cx + (bx - 5.) * cell,
                            cy + (by - 2.) * cell,
                            cell * 0.95,
                            1.,
                        );
                    }
                }
            }
        });
    }
    /// Width of a label in layout units.
    fn measure(&self, s: &str, size: i32, weight: i32) -> i32 {
        unsafe {
            let face = font(self.z, size, weight);
            let old = SelectObject(self.dc, face);
            let w16 = wide(s);
            let mut sz = SIZE::default();
            GetTextExtentPoint32W(self.dc, w16.as_ptr(), w16.len() as i32 - 1, &mut sz);
            SelectObject(self.dc, old);
            DeleteObject(face);
            (sz.cx as f32 / self.z).ceil() as i32
        }
    }
    /// The account's picture: ChatGPT's own app icon for ChatGPT plans and API keys, the model
    /// family's colour and letter for a local model.
    fn avatar(&self, b: Box4, kind: &str, model: &str) {
        if kind != "Local" && unsafe { chatgpt_icon(self.dc, self.rect(b), self.c.dark) } {
            return;
        }
        let m = model.to_ascii_lowercase();
        let families = [
            ("qwen", 0x615ced, "Q"),
            ("inkling", 0xd9672f, "I"),
            ("llama", 0x0467df, "L"),
            ("gemma", 0x4285f4, "G"),
            ("mistral", 0xfa520f, "M"),
            ("deepseek", 0x4d6bfe, "D"),
            ("phi", 0x0078d4, "φ"),
            ("gpt-oss", 0x10a37f, "O"),
            ("glm", 0x3859ff, "Z"),
            ("kimi", 0x1f1f1f, "K"),
        ];
        let family = families.iter().find(|(k, ..)| m.contains(k));
        if kind == "Local"
            && let Some((k, ..)) = family
            && unsafe { model_icon(self.dc, self.rect(b), k) }
        {
            return;
        }
        let (bg, mark) = family.map_or((0x2f8f6b, "AI"), |&(_, c, l)| (c, l));
        let (bg, mark) = if kind == "Local" {
            (bg, mark)
        } else {
            (0x10a37f, "AI")
        };
        self.card(b, b[2] / 2, bg, bg);
        self.label(b, mark, 16, 700, 0xffffff, true);
    }
    fn logo(&self, x: i32, y: i32) {
        self.mark_icon([x, y, 38, 38])
    }
    /// The app's mark in `b`, drawn once per size and kept.
    fn mark_icon(&self, b: Box4) {
        thread_local! {
            static MARKS: RefCell<Vec<(i32, HBITMAP)>> = const { RefCell::new(vec![]) };
        }
        let r = self.rect(b);
        let size = r.right - r.left;
        if size <= 0 {
            return;
        }
        unsafe {
            let bmp = MARKS.with(|c| {
                let mut c = c.borrow_mut();
                if let Some(&(_, b)) = c.iter().find(|(s, _)| *s == size) {
                    return b;
                }
                let px: Vec<u8> = crate::mark::aks_mark(size as usize)
                    .into_iter()
                    .flat_map(|[r, g, b, a]| {
                        let m = |v: u8| ((v as u16 * a as u16 + 127) / 255) as u8;
                        [m(b), m(g), m(r), a]
                    })
                    .collect();
                let mut bi = BITMAPINFO::default();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = size;
                bi.bmiHeader.biHeight = -size;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                let mut bits = null_mut();
                let b = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if !b.is_null() {
                    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
                }
                c.push((size, b));
                b
            });
            if bmp.is_null() {
                return;
            }
            let mem = CreateCompatibleDC(self.dc);
            let old = SelectObject(mem, bmp);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(
                self.dc, r.left, r.top, size, size, mem, 0, 0, size, size, blend,
            );
            SelectObject(mem, old);
            DeleteDC(mem);
        }
    }
}
unsafe fn font(z: f32, size: i32, weight: i32) -> HFONT {
    CreateFontW(
        -((size as f32 * z).round() as i32),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        0,
        0,
        CLEARTYPE_QUALITY as u32,
        0,
        wide("Segoe UI").as_ptr(),
    )
}
/// ChatGPT's own logo from the installed ChatGPT app (its unplated 256 px tile): the white mark
/// for dark backgrounds, the dark one for light; false if the app or file is missing.
unsafe fn chatgpt_icon(dc: HDC, r: RECT, dark: bool) -> bool {
    // The package lookup is slow for a paint: asked at most once a minute (Codex updates move it).
    thread_local! {
        static ASSETS: std::cell::RefCell<Option<(Instant, Option<PathBuf>)>> = const { std::cell::RefCell::new(None) };
    }
    let Some(assets) = ASSETS.with_borrow_mut(|c| {
        if c.as_ref()
            .is_none_or(|(at, _)| at.elapsed().as_secs() >= 60)
        {
            let found = desktop::codex_exe()
                .ok()
                .and_then(|p| Some(p.parent()?.parent()?.parent()?.join("assets")));
            *c = Some((Instant::now(), found));
        }
        c.as_ref().and_then(|(_, p)| p.clone())
    }) else {
        return false;
    };
    png_icon(
        dc,
        r,
        &assets.join(if dark {
            "Square44x44Logo.targetsize-256_altform-unplated.png"
        } else {
            "Square44x44Logo.targetsize-256_altform-lightunplated.png"
        }),
    )
}
/// A model family's logo, if a PNG for it is in the `logos` folder next to GPT AKS
/// (`logos\qwen.png`, `logos\inkling.png`, …).
unsafe fn model_icon(dc: HDC, r: RECT, family: &str) -> bool {
    let Some(dir) = env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.join("logos")))
    else {
        return false;
    };
    png_icon(dc, r, &dir.join(format!("{family}.png")))
}
/// A PNG drawn with its transparency, scaled once per size and kept while GPT AKS runs.
unsafe fn png_icon(dc: HDC, r: RECT, file: &Path) -> bool {
    thread_local! {
        static LOGOS: RefCell<Vec<(PathBuf, i32, HBITMAP)>> = const { RefCell::new(vec![]) };
    }
    let size = r.right - r.left;
    let bmp = LOGOS.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((.., b)) = c.iter().find(|(f, s, _)| *s == size && f == file) {
            return *b;
        }
        let b = logo_bitmap(file, size).unwrap_or(null_mut());
        c.push((file.to_path_buf(), size, b));
        b
    });
    if bmp.is_null() {
        return false;
    }
    let mem = CreateCompatibleDC(dc);
    let old = SelectObject(mem, bmp);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = AlphaBlend(dc, r.left, r.top, size, size, mem, 0, 0, size, size, blend) != 0;
    SelectObject(mem, old);
    DeleteDC(mem);
    ok
}
/// Decode the logo and box-filter it down to `size`, premultiplied for AlphaBlend.
unsafe fn logo_bitmap(file: &Path, size: i32) -> Option<HBITMAP> {
    // Bound the work for a file someone dropped in: at most 4 MB and 2048 px.
    if fs::metadata(file).ok()?.len() > 4 << 20 {
        return None;
    }
    let mut dec = png::Decoder::new(std::io::BufReader::new(fs::File::open(file).ok()?));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    if reader.info().width > 2048 || reader.info().height > 2048 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    if size <= 0 || w == 0 || h == 0 || !(3..=4).contains(&ch) {
        return None;
    }
    let s = size as usize;
    let mut out = vec![0u8; s * s * 4];
    for y in 0..s {
        for x in 0..s {
            let (x0, x1) = (x * w / s, ((x + 1) * w / s).max(x * w / s + 1));
            let (y0, y1) = (y * h / s, ((y + 1) * h / s).max(y * h / s + 1));
            let mut acc = [0f32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = &buf[(sy * w + sx) * ch..][..ch];
                    let a = if ch == 4 { p[3] as f32 / 255. } else { 1. };
                    for k in 0..3 {
                        acc[k] += p[k] as f32 * a;
                    }
                    acc[3] += a;
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            let o = &mut out[(y * s + x) * 4..][..4];
            // BGRA, premultiplied.
            o[0] = (acc[2] / n).round() as u8;
            o[1] = (acc[1] / n).round() as u8;
            o[2] = (acc[0] / n).round() as u8;
            o[3] = (acc[3] / n * 255.).round() as u8;
        }
    }
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = size;
    bi.bmiHeader.biHeight = -size;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), bits as *mut u8, out.len());
    Some(bmp)
}
struct Ui {
    app: Shared,
    rx: mpsc::Receiver<Event>,
    h: HWND,
    edits: [HWND; 4],
    font: HFONT,
    z: f32,
    page: Page,
    selected: String,
    hits: Vec<Hit>,
    hot: Option<Cmd>,
    focus: Option<usize>,
    /// List scroll in layout units (Default's row stays put above it).
    scroll: i32,
    /// The scrolling list's top and bottom, set while painting (for drag auto-scroll).
    view: (i32, i32),
    /// Scroll position when the current drag began.
    drag_scroll: i32,
    busy: bool,
    notice: String,
    session: bool,
    basalt: Vec<(String, Vec<Model>)>,
    linked: bool,
    opened: Instant,
    drag: Option<usize>,
    /// Pointer y where the drag began and where it is now (layout units), once it has moved.
    drag_at: (i32, i32),
    dragging: bool,
    /// Where the dragged row would land (profile index), set while painting.
    drop_at: Option<usize>,
    motion: bool,
    ticks: u32,
    menu: bool,
    /// Search field open, and when it last opened or closed (its stretch animation).
    searching: bool,
    search_at: Instant,
    /// When the day/night switch last flipped (its knob and pixel animation).
    theme_at: Instant,
    /// When the limit sliders last filled up (on opening the window or the list).
    fill_at: Instant,
    /// The expiry tags' little friends move while the window is in front (timer 3).
    friends: bool,
    friends_on: bool,
    born: Instant,
    /// Expiry friends drawn last paint: position (layout units), tone and which one.
    tags: Vec<(i32, i32, u32, usize)>,
    /// The account whose X was pressed and when: it is removed after the countdown.
    /// An Aks copy's key is `twin:<id>`.
    removing: Option<(String, Instant)>,
    /// The tab shown (Home or Twins, also under a popup), the one before it and when it changed.
    tab: Page,
    tab_from: Page,
    tab_at: Instant,
    /// The row being renamed in place (`twin:<id>` for a copy) and since when (its stretch).
    renaming: Option<(String, Instant)>,
    /// Where the rename's text box goes (window layout units), set while painting.
    rename_box: Option<Box4>,
    /// A popup closing: which and since when.
    sheet_out: Option<(Page, Instant)>,
    /// The plus last drawn while it rests (its arm's turn, 0..4), -1 when it must be drawn:
    /// a resting plus looks the same every frame, so it is not drawn again.
    plus_key: std::cell::Cell<i32>,
    /// The dropdown animating: 1 Add account, 2 Theme; opening or closing; since when.
    pop: (u8, bool, Instant),
    /// The dropdown highlight's y (layout units, -1 before it is placed) and whether it moves.
    hl: f32,
    gliding: bool,
    /// Opening (false) or closing (true) animation and its start.
    intro: Option<(bool, Instant)>,
    /// The see-through window the opening and closing play in, while they play.
    stage: Option<Stage>,
    /// Paint with this as the background (to tell the window's parts from its background).
    matte: Option<u32>,
    /// Card rows drawn last paint (top, height, layout units), for the opening and closing.
    boxes: Vec<(i32, i32)>,
    /// The Add account button under its plus, from the last paint that covered it.
    under: Option<(HBITMAP, RECT)>,
}
impl Ui {
    fn new(app: Shared, rx: mpsc::Receiver<Event>) -> Self {
        Self {
            app,
            rx,
            h: null_mut(),
            edits: [null_mut(); 4],
            font: null_mut(),
            z: 1.,
            page: Home,
            selected: String::new(),
            hits: vec![],
            hot: None,
            focus: None,
            scroll: 0,
            view: (0, 0),
            drag_scroll: 0,
            busy: false,
            notice: String::new(),
            session: false,
            basalt: vec![],
            linked: desktop::connected(),
            opened: Instant::now(),
            drag: None,
            drag_at: (0, 0),
            dragging: false,
            drop_at: None,
            motion: true,
            ticks: 0,
            menu: false,
            searching: false,
            search_at: Instant::now() - Duration::from_secs(9),
            theme_at: Instant::now() - Duration::from_secs(9),
            fill_at: Instant::now(),
            friends: false,
            friends_on: false,
            born: Instant::now(),
            tags: vec![],
            removing: None,
            tab: Home,
            tab_from: Home,
            tab_at: Instant::now() - Duration::from_secs(9),
            renaming: None,
            rename_box: None,
            sheet_out: None,
            plus_key: std::cell::Cell::new(-1),
            pop: (0, false, Instant::now() - Duration::from_secs(9)),
            hl: -1.,
            gliding: false,
            intro: None,
            stage: None,
            matte: None,
            boxes: vec![],
            under: None,
        }
    }
    fn field(&self, i: usize) -> String {
        unsafe {
            let mut b = vec![0; GetWindowTextLengthW(self.edits[i]) as usize + 1];
            let n = GetWindowTextW(self.edits[i], b.as_mut_ptr(), b.len() as i32);
            String::from_utf16_lossy(&b[..n as usize])
        }
    }
    fn set(&self, i: usize, v: &str) {
        unsafe {
            SetWindowTextW(self.edits[i], wide(v).as_ptr());
        }
    }
    fn redraw(&self) {
        unsafe {
            InvalidateRect(self.h, null(), 0);
        }
    }
    #[cfg(test)]
    fn profile(&self) -> Result<Profile> {
        self.app.db.lock().unwrap().get(&self.selected)
    }
    fn layout(&self, w: i32, h: i32) {
        let mut boxes = [[0; 4]; 4];
        let listing = matches!(self.page, Home | Twins);
        HINT_ON.store(listing && self.renaming.is_none(), Ordering::Relaxed);
        // Text boxes show once the field around them has finished stretching or rising.
        let settled = |at: Instant, ms: u128| !self.motion || at.elapsed().as_millis() >= ms;
        if listing {
            if let Some(b) = self
                .rename_box
                .filter(|_| self.renaming.as_ref().is_some_and(|r| settled(r.1, 230)))
            {
                boxes[0] = b
            } else if self.searching && settled(self.search_at, 230) {
                let (right, open) = search_span(w - RAIL);
                boxes[0] = [RAIL + right - open + 42, 27, open - 58, 24]
            }
        } else if settled(self.opened, 240) {
            let [sx, sy, sw, _] = sheet_box(self.page, w, h, self.basalt.len());
            for (i, [x, y, bw, bh], _) in sheet_fields(self.page, sw) {
                boxes[i] = [sx + x + 12, sy + y + 9, bw - 24, bh - 18]
            }
        }
        for (i, [x, y, b, t]) in boxes.into_iter().enumerate() {
            unsafe {
                let e = self.edits[i];
                if b > 0 {
                    // The first box to appear takes the keyboard, its text selected.
                    let first = i == 0 && IsWindowVisible(e) == 0 && !self.searching;
                    let mul = |v: i32| (v as f32 * self.z).round() as i32;
                    SetWindowPos(
                        e,
                        null_mut(),
                        mul(x),
                        mul(y),
                        mul(b),
                        mul(t),
                        SWP_NOZORDER | SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                    if first {
                        SetFocus(e);
                        SendMessageW(e, EM_SETSEL, 0, -1);
                    }
                } else {
                    ShowWindow(e, SW_HIDE);
                }
            }
        }
    }
    fn go(&mut self, p: Page) {
        if self.renaming.is_some() {
            self.commit_rename()
        }
        let was = self.page;
        if is_sheet(was) && !is_sheet(p) {
            self.sheet_out = Some((was, Instant::now()))
        } else if is_sheet(p) {
            self.sheet_out = None;
            self.notice.clear();
        }
        let switched = matches!(p, Home | Twins) && p != self.tab;
        if switched {
            self.tab_from = self.tab;
            self.tab = p;
            self.tab_at = Instant::now();
        }
        self.page = p;
        // A popup leaves the list where it was.
        if !is_sheet(p) && !is_sheet(was) {
            self.scroll = 0;
        }
        self.focus = None;
        self.hot = None;
        self.session = false;
        unsafe {
            SetFocus(self.h);
        }
        for i in 0..4 {
            self.set(i, "")
        }
        if p == Twins && switched {
            usage::refresh(&self.app)
        }
        if p == Local {
            self.set(1, "8080")
        }
        if p == Plan && self.app.db.lock().unwrap().data.main.is_empty() {
            self.set(0, "Main")
        }
        if p == Setup {
            self.linked = desktop::connected()
        }
        self.opened = Instant::now();
        if matches!(p, Home | Twins) && !is_sheet(was) {
            self.fill_at = Instant::now();
        }
        if p != was {
            self.searching = false;
        }
        self.kick();
        self.resize();
        self.redraw()
    }
    /// Starts renaming a row in place: its name stretches into a text box.
    fn start_rename(&mut self, key: String, name: &str) {
        self.searching = false;
        self.set(0, name);
        self.renaming = Some((key, Instant::now()));
        self.kick();
        self.resize();
        self.redraw()
    }
    /// Saves the name being edited in place (a copy's windows and shortcuts follow).
    fn commit_rename(&mut self) {
        let Some((key, _)) = self.renaming.take() else {
            return;
        };
        let typed = self.field(0);
        self.set(0, "");
        self.rename_box = None;
        unsafe {
            SetFocus(self.h);
        }
        let app = self.app.clone();
        let r = (|| -> Result<()> {
            let name = Profile::new(&typed, "")?.name;
            if let Some(id) = key.strip_prefix("twin:") {
                let mut renamed = None;
                app.db.lock().unwrap().change(|s| {
                    let t = s
                        .twins
                        .iter_mut()
                        .find(|t| t.id == id)
                        .context("Removed.")?;
                    if t.name != name {
                        t.name = name.clone();
                        renamed = Some(t.clone());
                    }
                    Ok(())
                })?;
                if let Some(tw) = renamed {
                    let app = app.clone();
                    thread::spawn(move || {
                        crate::twins::retitle(&tw);
                        if let Err(e) = crate::twins::shortcuts(&tw, true) {
                            app.post(Event::Alert(format!("{e:#}")))
                        }
                    });
                }
            } else {
                let mut p = app.db.lock().unwrap().get(&key)?;
                if p.name != name {
                    p.name = name;
                    app.db.lock().unwrap().put(p)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            self.notice = format!("{e:#}")
        }
        self.resize();
        self.redraw()
    }
    fn cancel_rename(&mut self) {
        self.renaming = None;
        self.rename_box = None;
        self.set(0, "");
        unsafe {
            SetFocus(self.h);
        }
        self.resize();
        self.redraw()
    }
    /// The window's client area (w x h px) as a picture without its background: painted on
    /// black and on white, what differs is background. Also returns the rows' bands.
    unsafe fn picture(&mut self, w: i32, h: i32) -> (fx::Canvas, Vec<(i32, i32)>) {
        let motion = std::mem::replace(&mut self.motion, false);
        let mut shots = vec![];
        for bg in [0x000000, 0xffffff] {
            let (mem, bmp, bits, old) = dib(w, h);
            if bits.is_null() {
                break;
            }
            self.matte = Some(bg);
            let z = self.z;
            self.paint(mem, (w as f32 / z) as i32, (h as f32 / z) as i32);
            GdiFlush();
            shots.push(std::slice::from_raw_parts(bits, (w * h * 4) as usize).to_vec());
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
        self.matte = None;
        self.motion = motion;
        let z = self.z;
        let px = |v: i32| (v as f32 * z).round() as i32;
        let rows = self.boxes.iter().map(|&(t, hh)| (px(t), px(hh))).collect();
        let Some([black, white]) = shots.get(..2).map(|s| [&s[0], &s[1]]) else {
            return (fx::Canvas::new(w, h), rows);
        };
        let pic = (0..(w * h) as usize)
            .map(|i| {
                let o = i * 4;
                let gap = (0..3)
                    .map(|k| white[o + k] as f32 - black[o + k] as f32)
                    .sum::<f32>()
                    / (3. * 255.);
                let a = (1. - gap).clamp(0., 1.);
                let c = |k: usize| (black[o + k] as f32 / 255.).min(a);
                [c(2), c(1), c(0), a]
            })
            .collect();
        (fx::Canvas::from_px(w, h, pic), rows)
    }
    /// ChatGPT's dark mark for the white tile, `size` px square.
    unsafe fn chatgpt_mark(size: i32) -> fx::Canvas {
        let (mem, bmp, bits, old) = dib(size, size);
        let mut out = fx::Canvas::new(size, size);
        if !bits.is_null() {
            let r = RECT {
                left: 0,
                top: 0,
                right: size,
                bottom: size,
            };
            if chatgpt_icon(mem, r, false) {
                GdiFlush();
                let raw = std::slice::from_raw_parts(bits, (size * size * 4) as usize);
                let px = raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p.map(|v| v as f32 / 255.))
                    .map(|p| [p[2], p[1], p[0], p[3]])
                    .collect();
                out = fx::Canvas::from_px(size, size, px);
            }
        }
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        out
    }
    /// Starts the opening (or closing) animation in its own see-through window over the
    /// window's client area; false when it cannot play (then the window just shows or goes).
    unsafe fn stage_open(&mut self, closing: bool) -> bool {
        let mut r = RECT::default();
        GetClientRect(self.h, &mut r);
        let (cw, ch) = (r.right, r.bottom);
        if cw < 50 || ch < 50 || IsIconic(self.h) != 0 {
            return false;
        }
        let mut at = POINT { x: 0, y: 0 };
        ClientToScreen(self.h, &mut at);
        let z = self.z;
        let m = (70. * z) as i32;
        let (fw, fh) = (cw + 2 * m, ch + 2 * m);
        let (mem, dibmp, bits, old) = dib(fw, fh);
        if bits.is_null() {
            return false;
        }
        let win = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            wide("GptAks.Intro").as_ptr(),
            null(),
            WS_POPUP,
            at.x - m,
            at.y - m,
            fw,
            fh,
            self.h,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if win.is_null() {
            SelectObject(mem, old);
            DeleteObject(dibmp);
            DeleteDC(mem);
            return false;
        }
        let (pic, rows) = self.picture(cw, ch);
        let pal = {
            let db = self.app.db.lock().unwrap();
            colors(db.data.dark, db.data.theme)
        };
        let px = |v: f32| v * z;
        self.stage = Some(Stage {
            win,
            pic,
            logo: Self::chatgpt_mark((64. * z * 0.64 * 1.2).round() as i32),
            frame: {
                let n = 4;
                let step = (fh + n - 1) / n;
                (0..n)
                    .map(|i| fx::Canvas::band(fw, i * step, step.min(fh - i * step)))
                    .collect()
            },
            rows,
            head: (px(5.) as i32, px(70.) as i32),
            mark: (px(RAIL as f32 / 2.), px(40.), px(38.)),
            pal: (pal.bg, pal.card, pal.line),
            m,
            at: POINT {
                x: at.x - m,
                y: at.y - m,
            },
            out: (mem, dibmp, bits, old),
        });
        self.intro = Some((closing, Instant::now()));
        self.stage_frame();
        ShowWindow(win, SW_SHOWNOACTIVATE);
        if closing {
            quiet_show(self.h, SW_HIDE);
        }
        self.kick();
        true
    }
    /// Draws the animation's current frame into its window.
    unsafe fn stage_frame(&mut self) {
        let (Some((closing, at)), Some(st)) = (self.intro, self.stage.as_mut()) else {
            return;
        };
        let scene = intro::Scene {
            pic: &st.pic,
            logo: &st.logo,
            mark: st.mark,
            head: st.head,
            rows: &st.rows,
            bg: st.pal.0,
            card: st.pal.1,
            line: st.pal.2,
            z: self.z,
            m: st.m as f32,
        };
        let t = at.elapsed().as_secs_f32();
        let (mem, _, bits, _) = st.out;
        let w = st.frame[0].w;
        let h: i32 = st.frame.iter().map(|b| b.h).sum();
        intro::frame(
            &mut st.frame,
            &scene,
            t,
            closing,
            std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize),
        );
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            st.win,
            null_mut(),
            &st.at,
            &size,
            mem,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
    /// Ends the animation: its window and bitmaps go.
    unsafe fn stage_end(&mut self) {
        if let Some(st) = self.stage.take() {
            DestroyWindow(st.win);
            let (mem, bmp, _, old) = st.out;
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
    }
    /// Starts a dropdown's open or close animation when one opened or closed.
    fn pop_change(&mut self, was: bool) {
        let now = Instant::now();
        if self.menu && !was {
            self.pop = (1, true, now);
        } else if was && !self.menu {
            self.pop = (1, false, now);
        } else {
            return;
        }
        self.hl = -1.;
        self.kick();
    }
    /// Runs the 60 fps animation timer until every running animation has finished.
    fn kick(&self) {
        if self.motion {
            unsafe {
                SetTimer(self.h, 1, 16, None);
            }
        }
    }
    fn animating(&self) -> bool {
        self.motion
            && (self.opened.elapsed().as_millis() < 260
                || self.tab_at.elapsed().as_millis() < 340
                || self
                    .renaming
                    .as_ref()
                    .is_some_and(|r| r.1.elapsed().as_millis() < 260)
                || self
                    .sheet_out
                    .is_some_and(|s| s.1.elapsed().as_millis() < 200)
                || self.theme_at.elapsed().as_millis() < 760
                || self.search_at.elapsed().as_millis() < 260
                || self.fill_at.elapsed().as_millis() < 1300
                || self.pop.2.elapsed().as_millis() < 450
                || self.gliding
                || self.intro.is_some())
    }
    /// Progress 0..1 of an animation that started at `at` and lasts `ms`.
    fn phase(&self, at: Instant, ms: f32) -> f32 {
        if self.motion {
            (at.elapsed().as_secs_f32() * 1000. / ms).min(1.)
        } else {
            1.
        }
    }
    fn resize(&mut self) {
        unsafe {
            let mut r = RECT::default();
            GetClientRect(self.h, &mut r);
            if r.right > 0 && r.bottom > 0 {
                let z = (GetDpiForWindow(self.h) as f32 / 96.)
                    .min(r.right as f32 / (740 + RAIL) as f32)
                    .min(r.bottom as f32 / 560.)
                    .max(0.55);
                if z != self.z || self.font.is_null() {
                    self.z = z;
                    let f = font(z, 16, 400);
                    for e in self.edits {
                        SendMessageW(e, WM_SETFONT, f as usize, 1);
                    }
                    if !self.font.is_null() {
                        DeleteObject(self.font);
                    }
                    self.font = f;
                }
                self.layout((r.right as f32 / z) as i32, (r.bottom as f32 / z) as i32);
            }
        }
    }
    fn task<F>(&mut self, msg: &str, f: F)
    where
        F: FnOnce(&Shared) -> Result<String> + Send + 'static,
    {
        self.busy = true;
        self.notice = msg.into();
        let app = self.app.clone();
        thread::spawn(move || {
            let r = f(&app);
            app.post(Event::Done(r))
        });
    }
    fn events(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Alert(t) => self.notice = t,
                Event::Redraw | Event::Trace(_) => {}
                Event::Done(r) => {
                    self.busy = false;
                    match r {
                        Ok(msg) => {
                            self.notice = msg;
                            self.go(self.tab)
                        }
                        Err(e) => {
                            self.notice = format!("{e:#}");
                        }
                    }
                }
            }
        }
        self.redraw()
    }
    fn act(&mut self, cmd: Cmd) -> Result<()> {
        if self.busy && !matches!(cmd, CancelLogin | Theme) {
            return Ok(());
        }
        // Anything else done while a name is edited in place saves that name first.
        if self.renaming.is_some() && cmd != Stay {
            self.commit_rename();
            if cmd == RenameOk {
                return Ok(());
            }
        }
        let app = self.app.clone();
        let db = || app.db.lock().unwrap();
        let was = self.menu;
        self.menu = cmd == Menu && !self.menu;
        self.pop_change(was);
        match cmd {
            Menu | Stay | RenameOk => {}
            Edit(i) => {
                let (id, name) = {
                    let p = &db().data.profiles[i];
                    (p.id.clone(), p.name.clone())
                };
                self.start_rename(id, &name)
            }
            Search => {
                self.searching = !self.searching || !self.field(0).trim().is_empty();
                if !self.searching {
                    self.set(0, "")
                }
                self.search_at = Instant::now();
                self.kick();
                self.resize();
                unsafe {
                    SetFocus(if self.searching {
                        self.edits[0]
                    } else {
                        self.h
                    });
                }
            }
            Go(p) => {
                if p == Basalt {
                    // No Basalt on this PC still leaves the custom server.
                    self.basalt = basalt().unwrap_or_default()
                }
                self.go(p);
            }
            Back | Outside => self.go(self.tab),
            NewTwin => {
                let names: Vec<String> = db().data.twins.iter().map(|t| t.name.clone()).collect();
                let n = (1..)
                    .find(|n| !names.contains(&format!("Aks {n}")))
                    .unwrap_or(1);
                let tw = crate::twins::new(&format!("Aks {n}"))?;
                db().change(|s| {
                    s.twins.push(tw.clone());
                    Ok(())
                })?;
                crate::twins::launch(&tw.id)?;
                self.notice = format!("{} is opening · sign in there with any account", tw.name);
                // Desktop and Start menu shortcuts.
                let app = self.app.clone();
                thread::spawn(move || {
                    if let Err(e) = crate::twins::shortcuts(&tw, true) {
                        app.post(Event::Alert(format!("{e:#}")))
                    }
                });
            }
            OpenTwin(i) => {
                let tw = db().data.twins[i].clone();
                crate::twins::set_name(&tw);
                crate::twins::launch(&tw.id)?;
                self.notice = format!("Opening {}…", tw.name);
            }
            EditTwin(i) => {
                let t = db().data.twins[i].clone();
                self.start_rename(crate::twins::key(&t.id), &t.name)
            }
            DropTwin(i) => {
                let key = crate::twins::key(&db().data.twins[i].id);
                if self.removing.as_ref().is_some_and(|r| r.0 == key) {
                    self.removing = None;
                    self.notice = "Kept".into();
                } else {
                    self.removing = Some((key, Instant::now()));
                    unsafe {
                        SetTimer(self.h, 4, 33, None);
                    }
                }
            }
            Scroll(n) => self.scroll += n,
            Theme => {
                db().change(|s| {
                    s.dark = !s.dark;
                    Ok(())
                })?;
                self.theme_at = Instant::now();
                self.kick();
                let dark = db().data.dark;
                unsafe {
                    title_bar(self.h, dark, db().data.theme);
                    for e in self.edits {
                        InvalidateRect(e, null(), 1);
                    }
                }
            }
            Temp => self.session = !self.session,
            CancelLogin => self.app.stop_login.store(true, Ordering::Release),
            // Rows open nothing: the settings window is gone (X removes, drag reorders).
            Select(_) => {}
            Drop(i) => {
                let id = db().data.profiles[i].id.clone();
                if self.removing.as_ref().is_some_and(|r| r.0 == id) {
                    self.removing = None;
                    self.notice = "Kept".into();
                } else {
                    self.removing = Some((id, Instant::now()));
                    unsafe {
                        SetTimer(self.h, 4, 33, None);
                    }
                }
            }
            Pick(i) => {
                if self.page == Basalt {
                    let (label, list) = &self.basalt[i];
                    let mut p = Profile::new(label, "Local")?;
                    p.port = 8080;
                    p.choose(list.clone())?;
                    self.selected = p.id.clone();
                    db().put(p)?;
                    self.notice = "Local models added".into();
                    self.go(self.tab)
                }
            }
            Save => {
                let name = self.field(0);
                match self.page {
                    Plan | Api | Local => {
                        let mut p = Profile::new(
                            &name,
                            match self.page {
                                Api => "API",
                                Local => "Local",
                                _ => "Plan",
                            },
                        )?;
                        if self.page == Api {
                            p.token = self.field(2).trim().to_string();
                            ensure!(
                                p.token.len() >= 12
                                    && p.token.bytes().all(|c| c.is_ascii_graphic()),
                                "Paste a valid OpenAI API key."
                            );
                            p.temporary = self.session;
                            self.set(2, "");
                        }
                        if self.page == Local {
                            p.port = self
                                .field(1)
                                .trim()
                                .parse::<u16>()
                                .context("Enter a port between 1 and 65535.")?;
                            ensure!(
                                p.port > 0 && p.port != db().data.port,
                                "Choose the server's own port."
                            );
                            let items = self.field(3);
                            if !items.trim().is_empty() {
                                let mut list = vec![];
                                for id in items
                                    .split([',', '\r', '\n'])
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    ensure!(valid_model(id), "Enter a valid model ID.");
                                    if !list.iter().any(|m: &Model| m.id == id) {
                                        list.push(Model {
                                            id: id.into(),
                                            levels: levels(id),
                                        })
                                    }
                                }
                                p.choose(list)?;
                                self.selected = p.id.clone();
                                db().put(p)?;
                                self.go(self.tab);
                                return Ok(());
                            }
                        }
                        let sign = p.kind == "Plan";
                        self.app.stop_login.store(false, Ordering::Release);
                        self.task(
                            if sign {
                                "Finish sign-in in your browser…"
                            } else {
                                "Checking models…"
                            },
                            move |a| {
                                if sign {
                                    p = auth::login(a, p)?;
                                    a.db.lock().unwrap().put(p.clone())?;
                                } else if p.kind == "Plan" {
                                    p = auth::access(a, &p.id)?
                                }
                                auth::refresh_models(&mut p)?;
                                let message =
                                    format!("{} connected · {} models", p.name, p.models.len());
                                a.db.lock().unwrap().put(p)?;
                                Ok(message)
                            },
                        );
                    }
                    _ => {}
                }
            }
            Connect => {
                desktop::configure(
                    &desktop::home()?,
                    db().data.port,
                    !self.linked,
                    &env::current_exe()?,
                )?;
                self.linked = desktop::connected();
                self.notice = if self.linked {
                    "Connected. Reopen Desktop once to load GPT AKS."
                } else {
                    "Disconnected. OpenAI settings preserved."
                }
                .into();
            }
        }
        Ok(())
    }

    /// One frame of the expiry friends, drawn straight onto the window: only their patches,
    /// cut to the list's view, without repainting the rest.
    unsafe fn friends_frame(&self) {
        let (c, view) = {
            let db = self.app.db.lock().unwrap();
            (colors(db.data.dark, db.data.theme), self.view)
        };
        let t = self.born.elapsed().as_secs_f32();
        let wdc = GetDC(self.h);
        // One scratch bitmap, as big as the largest patch, serves every patch of this frame.
        let mut client = RECT::default();
        GetClientRect(self.h, &mut client);
        let pz = |v: i32| (v as f32 * self.z).ceil() as i32 + 2;
        let mem = CreateCompatibleDC(wdc);
        let sheet = CreateCompatibleBitmap(wdc, pz(58), pz(58));
        let old = SelectObject(mem, sheet);
        for &(x, y, tone, who) in &self.tags {
            let b = [x + 8, y + 2, 22, 20];
            let d0 = Draw {
                tags: Default::default(),
                under: Default::default(),
                dc: wdc,
                z: self.z,
                c: colors(c.dark, 0),
                hits: vec![],
                hot: None,
                focus: None,
                ox: 0,
            };
            let r = d0.rect(b);
            // Default's row sits above the scrolling list; the others are cut to it.
            let (top, bottom) = if y + 44 <= view.0 {
                (0, i32::MAX)
            } else {
                (
                    d0.rect([0, view.0, 1, 0]).top,
                    d0.rect([0, view.1, 1, 0]).top,
                )
            };
            let (t0, t1) = (r.top.max(top), r.bottom.min(bottom));
            if t1 <= t0 {
                continue;
            }
            let w = r.right - r.left;
            SetViewportOrgEx(mem, -r.left, -r.top, null_mut());
            let d = Draw {
                dc: mem,
                c: colors(c.dark, 0),
                ..d0
            };
            d.friend(x, y, tone, who, t);
            BitBlt(wdc, r.left, t0, w, t1 - t0, mem, r.left, t0, SRCCOPY);
        }
        // A resting plus (between its arm's turns) looks the same each frame: drawn once.
        let n = t.floor() as i32;
        let q = t - n as f32;
        let key = if !(0.2..0.74).contains(&q) {
            n.rem_euclid(4)
        } else {
            -2
        };
        let rests = key >= 0 && key == self.plus_key.get();
        self.plus_key.set(key);
        // The Add account button's moving plus over the saved button under it.
        if rests {
        } else if self.page == Home
            && !self.menu
            && let Some((under, r)) = self.under
        {
            let (pw, ph) = (r.right - r.left, r.bottom - r.top);
            SetViewportOrgEx(mem, 0, 0, null_mut());
            let src = CreateCompatibleDC(wdc);
            let so = SelectObject(src, under);
            BitBlt(mem, 0, 0, pw, ph, src, 0, 0, SRCCOPY);
            SelectObject(src, so);
            DeleteDC(src);
            SetViewportOrgEx(mem, -r.left, -r.top, null_mut());
            let d = Draw {
                tags: Default::default(),
                under: Default::default(),
                dc: mem,
                z: self.z,
                c: colors(c.dark, c.theme),
                hits: vec![],
                hot: None,
                focus: None,
                ox: 0,
            };
            let ib = [
                (r.left as f32 / self.z).round() as i32,
                (r.top as f32 / self.z).round() as i32,
                40,
                40,
            ];
            d.plus_ring(ib, t);
            BitBlt(wdc, r.left, r.top, pw, ph, mem, r.left, r.top, SRCCOPY);
        } else if self.page == Home && !self.menu {
            let (w, _) = {
                let mut r = RECT::default();
                GetClientRect(self.h, &mut r);
                ((r.right as f32 / self.z) as i32, 0)
            };
            let full = colors(c.dark, c.theme);
            let mut d = Draw {
                tags: Default::default(),
                under: Default::default(),
                dc: wdc,
                z: self.z,
                c: full,
                hits: vec![],
                hot: self.hot,
                focus: None,
                ox: 0,
            };
            let b = [w - 80 - 9, 19 - 9, 40 + 18, 40 + 18];
            let r = d.rect(b);
            let (pw, ph) = (r.right - r.left, r.bottom - r.top);
            SetViewportOrgEx(mem, -r.left, -r.top, null_mut());
            d.dc = mem;
            d.card(b, 0, d.c.bg, d.c.bg);
            d.add_button([w - 80, 19, 40, 40], Menu, t);
            BitBlt(wdc, r.left, r.top, pw, ph, mem, r.left, r.top, SRCCOPY);
            // This plus is drawn whole each frame; the picture it took of its button is not kept.
            if let Some((b, _)) = d.under.take() {
                DeleteObject(b);
            }
            self.plus_key.set(-1);
        }
        SelectObject(mem, old);
        DeleteObject(sheet);
        DeleteDC(mem);
        ReleaseDC(self.h, wdc);
    }
    /// A dropdown at `full` (x, y, width) under `anchor`, `p` 0 closed .. 1 open: it fades in
    /// while it settles down from its button, its rows following one after another, and a
    /// highlight glides to the row under the pointer.
    #[allow(clippy::too_many_arguments)]
    fn dropdown(
        (hl, gliding, open_now): (&mut f32, &mut bool, bool),
        d: &mut Draw,
        anchor: Box4,
        full: [i32; 3],
        p: f32,
        head: Option<&str>,
        rows: &[MenuRow],
        own: Cmd,
    ) {
        let _ = anchor;
        let pitch = 58;
        let top_pad = if head.is_some() { 34 } else { 8 };
        let fh = top_pad + pitch * rows.len() as i32 + 8;
        let e = fx::ease(p);
        let (x, y, wdt) = (full[0], full[1] - ((1. - e) * 10.) as i32, full[2]);
        let panel = [x, y, wdt, fh];
        let z = d.z;
        // Below fully open the panel is drawn aside and laid over what is under it.
        let blend = e < 0.999;
        let area = d.rect([x - 18, full[1] - 28, wdt + 36, fh + 46]);
        let (aw, ah) = (area.right - area.left, area.bottom - area.top);
        let mut aside = (null_mut(), null_mut(), null_mut(), null_mut());
        if blend {
            unsafe {
                let mem = CreateCompatibleDC(d.dc);
                let bmp = CreateCompatibleBitmap(d.dc, aw.max(1), ah.max(1));
                let old = SelectObject(mem, bmp);
                BitBlt(mem, 0, 0, aw, ah, d.dc, area.left, area.top, SRCCOPY);
                SetViewportOrgEx(mem, -area.left, -area.top, null_mut());
                aside = (std::mem::replace(&mut d.dc, mem), mem, bmp, old);
            }
        }
        let shade = if d.c.dark { 0.45 } else { 0.16 };
        d.fx(panel, 14, |c, m| {
            let all = [0., 0., c.w as f32, c.h as f32];
            let (x0, y0) = m(panel[0] as f32, panel[1] as f32 + 6.);
            let sd =
                |u: f32, v: f32| fx::rrect(u, v, x0, y0, wdt as f32 * z, fh as f32 * z, 14. * z);
            c.glow(all, sd, 0x000000, 14. * z, shade, |_, _| 1.);
        });
        d.card(panel, 14, d.c.card, d.c.line);
        if let Some(h) = head {
            d.label([x + 16, y + 8, wdt - 32, 22], h, 13, 700, d.c.soft, false);
        }
        // The highlight glides to the row under the pointer (or the chosen one).
        let target = rows
            .iter()
            .position(|r| d.hot == Some(r.2))
            .or_else(|| rows.iter().position(|r| r.4));
        if let Some(k) = target {
            let goal = (top_pad + pitch * k as i32) as f32;
            if *hl < 0. || (*hl - goal).abs() < 0.5 || blend {
                *hl = goal;
            } else {
                *hl += (goal - *hl) * 0.35;
                *gliding = true;
            }
            let b = [x + 6, y + hl.round() as i32, wdt - 12, 56];
            d.card(
                b,
                10,
                d.c.tint,
                if rows[k].4 { d.c.green } else { d.c.tint },
            );
        }
        let mut hits = vec![];
        for (k, (name, help, cmd, sw, _)) in rows.iter().enumerate() {
            let rk = fx::ease(((p * 1.35 - k as f32 * 0.12) / 0.8).clamp(0., 1.));
            let b = [x + 6, y + top_pad + pitch * k as i32, wdt - 12, 56];
            let dy = ((1. - rk) * 8.) as i32;
            d.text([b[0] + 14, b[1] + 7 + dy, b[2] - 28, 24], name, 15);
            d.dim([b[0] + 14, b[1] + 30 + dy, b[2] - 28, 20], help);
            if let Some(sw) = sw {
                for (j, c) in sw.iter().enumerate() {
                    d.card(
                        [b[0] + 158 + j as i32 * 17, b[1] + 21 + dy, 16, 16],
                        8,
                        *c,
                        d.c.line,
                    );
                }
            }
            hits.push(Hit {
                bounds: b,
                cmd: *cmd,
            });
        }
        if blend {
            unsafe {
                let (real, mem, bmp, old) = aside;
                d.dc = real;
                SetViewportOrgEx(mem, 0, 0, null_mut());
                AlphaBlend(
                    d.dc,
                    area.left,
                    area.top,
                    aw,
                    ah,
                    mem,
                    0,
                    0,
                    aw,
                    ah,
                    BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: (255. * e) as u8,
                        AlphaFormat: 0,
                    },
                );
                SelectObject(mem, old);
                DeleteObject(bmp);
                DeleteDC(mem);
            }
        }
        // Open: its rows win over what lies beneath; a click elsewhere on it does nothing.
        if p >= 0.999 && open_now {
            hits.push(Hit {
                bounds: [full[0], full[1], full[2], fh],
                cmd: own,
            });
            hits.append(&mut d.hits);
            d.hits = hits;
        }
    }
    /// The whole window: the tab rail on the left, the page beside it and any popup over both.
    fn paint(&mut self, dc: HDC, w: i32, h: i32) {
        let rename_was = self.rename_box.take();
        self.paint_page(dc, w - RAIL, h);
        // The page drew in its own units; clicks and the moving tags use the window's.
        for hit in &mut self.hits {
            hit.bounds[0] += RAIL
        }
        for tag in &mut self.tags {
            tag.0 += RAIL
        }
        if self.rename_box != rename_was {
            self.layout(w, h)
        }
        let c = {
            let db = self.app.db.lock().unwrap();
            colors(db.data.dark, db.data.theme)
        };
        let mut d = Draw {
            tags: Default::default(),
            under: Default::default(),
            dc,
            z: self.z,
            c,
            hits: vec![],
            hot: self.hot,
            focus: None,
            ox: 0,
        };
        d.card([0, 0, RAIL, h], 0, d.c.tint, d.c.tint);
        d.card([RAIL - 1, 0, 1, h], 0, d.c.line, d.c.line);
        d.logo((RAIL - 38) / 2, 21);
        // The chosen tab's pill glides to the other tab when it changes.
        let row = |p: Page| if p == Twins { 148. } else { 88. };
        let k = fx::ease(self.phase(self.tab_at, 300.));
        let pill = row(self.tab_from) + (row(self.tab) - row(self.tab_from)) * k;
        d.card(
            [9, pill.round() as i32, RAIL - 18, 52],
            14,
            d.c.primary,
            d.c.primary,
        );
        for page in [Home, Twins] {
            let b = [9, row(page) as i32, RAIL - 18, 52];
            let on = 1. - ((pill - row(page)).abs() / 60.).min(1.);
            if on < 0.5 && d.hot == Some(Go(page)) {
                d.card(b, 14, d.c.card, d.c.line)
            }
            let ink = fx::mix(d.c.soft, d.c.on, on);
            if page == Home {
                d.glyph(b, "\u{E80F}", 22, ink)
            } else {
                d.mark_icon([b[0] + (b[2] - 32) / 2, b[1] + 10, 32, 32])
            }
            d.hits.push(Hit {
                bounds: b,
                cmd: Go(page),
            });
        }
        self.hits.append(&mut d.hits);
        // A popup opening (rising in) or closing (sinking away).
        let live = is_sheet(self.page);
        let shown = if live {
            Some((self.page, self.phase(self.opened, 240.)))
        } else {
            self.sheet_out
                .map(|(pg, at)| (pg, 1. - self.phase(at, 170.)))
                .filter(|s| s.1 > 0.)
        };
        if let Some((page, p)) = shown {
            self.paint_sheet(&mut d, page, w, h, p);
            if live {
                // Only the popup answers clicks; beside it closes it.
                let mut hits = if p >= 1. {
                    std::mem::take(&mut d.hits)
                } else {
                    vec![]
                };
                if p >= 1. {
                    hits.push(Hit {
                        bounds: sheet_box(page, w, h, self.basalt.len()),
                        cmd: Stay,
                    });
                }
                hits.push(Hit {
                    bounds: [0, 0, w, h],
                    cmd: if p >= 1. { Outside } else { Stay },
                });
                self.hits = hits;
            }
        }
    }
    /// A popup over the tab (`p` 0 closed .. 1 open): what is under it dims, and the panel
    /// rises and fades in from a little below, its shadow growing with it.
    fn paint_sheet(&mut self, d: &mut Draw, page: Page, w: i32, h: i32, p: f32) {
        let e = fx::ease(p);
        d.shade(
            [0, 0, w, h],
            0x000000,
            (if d.c.dark { 0.55 } else { 0.34 }) * e,
        );
        let [sx, sy0, sw, sh] = sheet_box(page, w, h, self.basalt.len());
        let sy = sy0 + ((1. - e) * 26.) as i32;
        let z = d.z;
        // Below fully open the panel is drawn aside and laid over what is under it.
        let blend = e < 0.999;
        let area = d.rect([sx - 34, sy - 30, sw + 68, sh + 72]);
        let (aw, ah) = (area.right - area.left, area.bottom - area.top);
        let mut aside = (null_mut(), null_mut(), null_mut(), null_mut());
        if blend {
            unsafe {
                let mem = CreateCompatibleDC(d.dc);
                let bmp = CreateCompatibleBitmap(d.dc, aw.max(1), ah.max(1));
                let old = SelectObject(mem, bmp);
                BitBlt(mem, 0, 0, aw, ah, d.dc, area.left, area.top, SRCCOPY);
                SetViewportOrgEx(mem, -area.left, -area.top, null_mut());
                aside = (std::mem::replace(&mut d.dc, mem), mem, bmp, old);
            }
        }
        let panel = [sx, sy, sw, sh];
        let deep = if d.c.dark { 0.55 } else { 0.22 };
        d.fx(panel, 26, |c, m| {
            let all = [0., 0., c.w as f32, c.h as f32];
            let (x0, y0) = m(sx as f32, sy as f32 + 10.);
            let sd =
                |u: f32, v: f32| fx::rrect(u, v, x0, y0, sw as f32 * z, sh as f32 * z, 18. * z);
            c.glow(all, sd, 0x000000, 24. * z, deep, |_, _| 1.);
        });
        d.card(panel, 18, d.c.card, d.c.line);
        let at = |b: Box4| [sx + b[0], sy + b[1], b[2], b[3]];
        d.mark_icon(at([28, 24, 30, 30]));
        let title = match page {
            Plan => "Sign in with Codex",
            Api => "OpenAI API key",
            Local => "Custom local server",
            Basalt => "Local models",
            _ if self.linked => "Codex connected",
            _ => "Connect Codex",
        };
        d.text(at([70, 20, sw - 140, 38]), title, 22);
        let close = at([sw - 58, 21, 36, 36]);
        if d.hot == Some(Back) {
            d.card(close, 18, d.c.tint, d.c.line)
        }
        d.glyph(close, "\u{E711}", 13, d.c.ink);
        d.hits.push(Hit {
            bounds: close,
            cmd: Back,
        });
        for (_, b, label) in sheet_fields(page, sw) {
            d.field(at(b), label)
        }
        let wide_text = sw - 56;
        match page {
            Plan => {
                d.dim(
                    at([28, 76, wide_text, 24]),
                    "Your browser opens Codex's official sign-in. Choose the account to add.",
                );
                d.dim(
                    at([28, 102, wide_text, 24]),
                    "Your Codex login stays as it is. Each account keeps its own limits.",
                );
            }
            Api => {
                d.button(
                    at([28, 254, 250, 37]),
                    if self.session {
                        "✓  Only until GPT AKS closes"
                    } else {
                        "Save with Windows DPAPI"
                    },
                    Temp,
                    false,
                );
                d.dim(
                    at([28, 300, wide_text, 24]),
                    "Checks available models without sending a paid prompt.",
                );
            }
            Basalt => {
                d.dim(
                    at([28, 72, wide_text, 24]),
                    "Presets from Basalt on this PC. The model server is not started.",
                );
                if self.basalt.is_empty() {
                    d.dim(
                        at([28, 112, wide_text, 24]),
                        "Basalt was not found on this PC.",
                    );
                }
                for (k, (name, list)) in self.basalt.iter().enumerate() {
                    let b = at([28, 106 + 62 * k as i32, wide_text, 54]);
                    let hot = d.hot == Some(Pick(k));
                    d.card(
                        b,
                        12,
                        if hot { d.c.tint } else { d.c.bg },
                        if hot { d.c.green } else { d.c.line },
                    );
                    d.text([b[0] + 16, b[1] + 5, b[2] - 120, 26], name, 16);
                    d.dim(
                        [b[0] + 16, b[1] + 28, b[2] - 120, 20],
                        &format!("{} presets", list.len()),
                    );
                    d.label(
                        [b[0] + b[2] - 86, b[1], 70, 54],
                        "Add  ›",
                        14,
                        600,
                        d.c.ink,
                        false,
                    );
                    d.hits.push(Hit {
                        bounds: b,
                        cmd: Pick(k),
                    });
                }
            }
            Setup => {
                for (i, l) in [
                    "Registers the local GPT AKS provider and keeps your Codex login.",
                    "In Codex, approve the local plugin hook and submit !aks new.",
                    "Send !aks in a GPT AKS chat to switch accounts, models or reasoning.",
                    "Closing this window stops GPT AKS. Other OpenAI chats are unaffected.",
                ]
                .iter()
                .enumerate()
                {
                    d.dim(at([28, 76 + 32 * i as i32, wide_text, 24]), l)
                }
                let port = {
                    let db = self.app.db.lock().unwrap();
                    db.data.port
                };
                d.dim(
                    at([28, 216, wide_text, 24]),
                    &format!("Local port {port}   ·   Move the EXE only after disconnecting."),
                );
            }
            _ => {}
        }
        let by = sh - 72;
        if is_sheet(self.page) && !self.notice.is_empty() {
            // Progress in its own colour; anything else here is what stopped the form.
            let ink = if self.busy { d.c.soft } else { d.c.red };
            d.label(
                at([28, by - 34, wide_text, 26]),
                &self.notice,
                13,
                600,
                ink,
                false,
            );
        }
        if self.busy && self.notice.starts_with("Finish sign") {
            d.button(at([28, by, 210, 44]), "Cancel sign-in", CancelLogin, false)
        } else {
            let (main, cmd) = match page {
                Plan => ("Sign in with Codex", Save),
                Api | Local => ("Save", Save),
                Basalt => ("Custom server", Go(Local)),
                _ if self.linked => ("Disconnect", Connect),
                _ => ("Connect Codex", Connect),
            };
            d.button(at([28, by, 210, 44]), main, cmd, page != Basalt);
            d.button(at([250, by, 110, 44]), "Cancel", Back, false);
        }
        if blend {
            unsafe {
                let (real, mem, bmp, old) = aside;
                d.dc = real;
                SetViewportOrgEx(mem, 0, 0, null_mut());
                AlphaBlend(
                    d.dc,
                    area.left,
                    area.top,
                    aw,
                    ah,
                    mem,
                    0,
                    0,
                    aw,
                    ah,
                    BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        // Solid well before it has risen all the way.
                        SourceConstantAlpha: (255. * fx::ease((p * 1.7).min(1.))) as u8,
                        AlphaFormat: 0,
                    },
                );
                SelectObject(mem, old);
                DeleteObject(bmp);
                DeleteDC(mem);
            }
        }
    }
    /// The page right of the rail, `w` wide (layout units).
    fn paint_page(&mut self, dc: HDC, w: i32, h: i32) {
        self.plus_key.set(-1);
        let db = self.app.db.lock().unwrap();
        let s = &db.data;
        self.gliding = false;
        self.boxes.clear();
        let mut d = Draw {
            tags: Default::default(),
            under: Default::default(),
            dc,
            z: self.z,
            c: colors(s.dark, s.theme),
            hits: vec![],
            hot: self.hot,
            focus: self.focus,
            ox: RAIL,
        };
        if let Some(m) = self.matte {
            d.c.bg = m;
        }
        let content = w - 80;
        // Under a popup the tab stays as it was.
        let base = if is_sheet(self.page) {
            self.tab
        } else {
            self.page
        };
        // A new tab's list slides in from the side the tab pill moves to.
        let slide = if !self.motion {
            0
        } else if self.tab_at.elapsed().as_millis() < 320 {
            let dir = if self.tab == Twins { 1. } else { -1. };
            (dir * 30. * (1. - fx::ease(self.phase(self.tab_at, 300.)))) as i32
        } else {
            0
        };
        d.card([-1, -1, w + 2, h + 2], 0, d.c.bg, d.c.bg);
        // Search stretches over the title; the title fades out as it opens.
        let open = self.phase(self.search_at, 230.);
        let open = if self.searching { open } else { 1. - open };
        if open < 0.6 {
            let ink = fx::mix(d.c.ink, d.c.bg, open / 0.6);
            let tw = d.measure("GPT AKS", 20, 600);
            d.label([40, 19, tw + 4, 40], "GPT AKS", 20, 600, ink, false);
            let soft = fx::mix(d.c.soft, d.c.bg, open / 0.6);
            d.label(
                [40 + tw + 12, 20, 80, 40],
                "\u{639}\u{6a9}\u{633}",
                18,
                400,
                soft,
                false,
            );
        }
        // Right side: search, day/night, then Add account on the list.
        let flip = self.phase(self.theme_at, 720.);
        let k = if s.dark { 1. - flip } else { flip };
        let listing = matches!(base, Home | Twins);
        // Add account on Home; the Aks tab adds below its list.
        if base == Home {
            d.add_button(
                [w - 80, 19, 40, 40],
                Menu,
                self.born.elapsed().as_secs_f32(),
            );
        }
        let right = w - 88;
        d.day_night([right - 116, 23, 68, 32], k);
        if listing {
            let (sr, so) = search_span(w);
            d.search(sr, 19, so, open);
        }
        d.card([40, 75, content, 1], 0, d.c.line, d.c.line);
        if let Home | Twins = base {
            {
                let mut ids: Vec<usize> = vec![];
                // The text box is a popup's or a rename's then, not a search.
                let q = if self.renaming.is_some() || base != self.page {
                    String::new()
                } else {
                    self.field(0).trim().to_lowercase()
                };
                let ishome = base == Home;
                let twins = base == Twins;
                if twins {
                    ids.extend(
                        (0..s.twins.len()).filter(|i| s.twins[*i].name.to_lowercase().contains(&q)),
                    );
                } else {
                    ids.extend((0..s.profiles.len()).filter(|i| {
                        let p = &s.profiles[*i];
                        p.title().to_lowercase().contains(&q)
                    }));
                }
                let top = 96;
                let pitch = 84;
                // Usage lines sit right of the name; narrow windows keep them, names shorten.
                let ux = w - 368;
                let fill = self.phase(self.fill_at, 1200.);
                let clock = self.born.elapsed().as_secs_f32();
                self.friends = false;
                let cast = if twins {
                    friends_for(s.twins.iter().map(|t| t.id.as_str()))
                } else {
                    friends_for(
                        std::iter::once(usage::DEFAULT)
                            .chain(s.profiles.iter().map(|p| p.id.as_str())),
                    )
                };
                // Codex's own login heads the list: it is the main account.
                let top = if ishome && q.is_empty() {
                    let t = top + slide;
                    d.card([40, t, content, pitch - 8], 13, d.c.card, d.c.line);
                    self.boxes.push((t, pitch - 8));
                    d.avatar([56, t + 16, 44, 44], "Plan", "");
                    let nw = d.measure("Default", 17, 600);
                    d.text([116, t + 12, nw + 2, 26], "Default", 17);
                    // "Main" as a quiet word beside the name, not another box.
                    if 116 + nw + 60 < ux {
                        d.label(
                            [116 + nw + 10, t + 14, 50, 24],
                            "MAIN",
                            11,
                            700,
                            d.c.soft,
                            false,
                        );
                    }
                    let tag = chooser::plan_tag(&s.default_plan);
                    let (line, end) = plan_line(s, usage::DEFAULT);
                    d.expiry(116, t + 40, ux - 128, &tag, line, end, cast[0], clock);
                    self.friends = true;
                    let u = s.usage.get(usage::DEFAULT).copied().unwrap_or_default();
                    d.recharge(ux, t + 16, 248, "5h", u.five, fill);
                    d.recharge(ux, t + 44, 248, "Week", u.week, fill);
                    top + pitch
                } else {
                    top
                };
                // Everything below Default scrolls inside [top, bottom).
                let bottom = h - if !self.notice.is_empty() || !self.linked {
                    52
                } else {
                    12
                };
                // The Aks tab ends with its own Add row.
                let add_row = twins && !ids.is_empty() && q.is_empty();
                let span = ((ids.len() + add_row as usize) as i32 * pitch - 8).max(0);
                let room = (bottom - top).max(pitch);
                self.scroll = self.scroll.clamp(0, (span - room).max(0));
                self.view = (top, bottom);
                if ids.is_empty() && twins {
                    let t = top + 14 + slide;
                    let none = s.twins.is_empty();
                    d.card([40, t, content, 174], 17, d.c.card, d.c.line);
                    d.logo(66, t + 29);
                    d.text(
                        [120, t + 24, content - 100, 30],
                        if none {
                            "Make your first Aks"
                        } else {
                            "No matching results"
                        },
                        20,
                    );
                    d.dim(
                        [120, t + 55, content - 100, 23],
                        if none {
                            "Another ChatGPT window with its own sign-in, chats and limits."
                        } else {
                            "Try another name."
                        },
                    );
                    if none {
                        d.button([120, t + 100, 170, 40], "Add Aks", NewTwin, true)
                    }
                } else if ids.is_empty() {
                    let t = top + 14 + slide;
                    d.card([40, t, content, 174], 17, d.c.card, d.c.line);
                    d.logo(66, t + 29);
                    d.text(
                        [120, t + 24, content - 100, 30],
                        if s.profiles.is_empty() {
                            "Start with your main account"
                        } else {
                            "No matching results"
                        },
                        20,
                    );
                    d.dim(
                        [120, t + 55, content - 100, 23],
                        if s.profiles.is_empty() {
                            "Connect a ChatGPT plan, an API key or a local model."
                        } else {
                            "Try another name."
                        },
                    );
                    if s.profiles.is_empty() {
                        d.button(
                            [120, t + 100, 188, 40],
                            "Sign in with Codex",
                            Go(Plan),
                            true,
                        );
                        d.button([320, t + 100, 134, 40], "Local models", Go(Basalt), false)
                    }
                }
                // A dragged row follows the pointer; the others make room where it would land.
                let shown = ids.clone();
                let at = top - self.scroll;
                let mut rows: Vec<(usize, i32)> = shown
                    .iter()
                    .enumerate()
                    .map(|(r, &i)| (i, at + r as i32 * pitch + slide))
                    .collect();
                self.drop_at = None;
                let moving = self
                    .drag
                    .filter(|_| ishome && self.dragging && q.is_empty());
                if let Some(from) = moving.and_then(|i| shown.iter().position(|&x| x == i)) {
                    let last = shown.len() as i32 - 1;
                    let dy = self.drag_at.1 - self.drag_at.0 + self.scroll - self.drag_scroll;
                    let dy = dy.clamp(-(from as i32) * pitch, (last - from as i32) * pitch);
                    let to = (from as i32 + (dy as f32 / pitch as f32).round() as i32)
                        .clamp(0, last) as usize;
                    let mut order = shown.clone();
                    let row = order.remove(from);
                    order.insert(to, row);
                    rows = order
                        .iter()
                        .enumerate()
                        .filter(|&(_, &i)| i != row)
                        .map(|(k, &i)| (i, at + k as i32 * pitch))
                        .collect();
                    rows.push((row, at + from as i32 * pitch + dy));
                    self.drop_at = Some(shown[to]);
                }
                let first_hit = d.hits.len();
                let saved = unsafe {
                    let s = SaveDC(d.dc);
                    let r = d.rect([0, top, w, bottom - top]);
                    IntersectClipRect(d.dc, r.left, r.top, r.right, r.bottom);
                    s
                };
                for (i, t) in rows {
                    if t + pitch < top || t > bottom {
                        continue;
                    }
                    let cmd = if twins { OpenTwin(i) } else { Select(i) };
                    let lifted = moving == Some(i);
                    let active = lifted
                        || (moving.is_none()
                            && (self.hot == Some(cmd) || self.focus == Some(d.hits.len())));
                    let bounds = [40, t, content, pitch - 8];
                    if t + pitch > top && t < bottom {
                        self.boxes
                            .push((t.max(top), (t + pitch - 8).min(bottom) - t.max(top)));
                    }
                    d.card(
                        bounds,
                        13,
                        if active { d.c.tint } else { d.c.card },
                        if active { d.c.green } else { d.c.line },
                    );
                    if twins {
                        let tw = &s.twins[i];
                        let k = crate::twins::key(&tw.id);
                        let signed = s.twin_plan.get(&k);
                        d.avatar([56, t + 16, 44, 44], "Plan", "");
                        let dot = if signed.is_some() { 0x28aa79 } else { d.c.soft };
                        d.card([90, t + 48, 13, 13], 7, dot, d.c.card);
                        let name_w = d.measure(&tw.name, 17, 600).min(ux - 116 - 44);
                        // Pencil right after the name: rename this copy in place.
                        let px = 116 + name_w + 6;
                        let editing = self.renaming.as_ref().filter(|r| r.0 == k);
                        if let Some((_, at)) = editing {
                            let b = d.rename_field(
                                116,
                                t + 12,
                                name_w + 46,
                                ux - 128,
                                &tw.name,
                                self.phase(*at, 230.),
                            );
                            self.rename_box = Some([b[0] + RAIL, b[1], b[2], b[3]]);
                        } else {
                            d.text([116, t + 12, name_w + 2, 26], &tw.name, 17);
                            let pen = if d.hot == Some(EditTwin(i)) {
                                d.c.ink
                            } else {
                                d.c.soft
                            };
                            d.glyph([px, t + 12, 26, 26], "\u{E70F}", 14, pen);
                        }
                        match signed {
                            Some((plan, _)) => {
                                let (line, end) = plan_line(s, &k);
                                let tag = chooser::plan_tag(plan);
                                d.expiry(116, t + 40, ux - 128, &tag, line, end, cast[i], clock);
                                self.friends = true;
                            }
                            None => d.dim(
                                [116, t + 40, ux - 128, 22],
                                "Click to open  ·  sign in with any account",
                            ),
                        }
                        if signed.is_some() {
                            let u = s.usage.get(&k).copied().unwrap_or_default();
                            d.recharge(ux, t + 16, 248, "5h", u.five, fill);
                            d.recharge(ux, t + 44, 248, "Week", u.week, fill);
                        } else {
                            d.dim([ux, t + 16, 248, 44], "Limits show after sign-in");
                        }
                        let first = d.hits.len();
                        d.hits.push(Hit { cmd, bounds });
                        if editing.is_none() {
                            d.hits.push(Hit {
                                bounds: [px, t + 12, 26, 26],
                                cmd: EditTwin(i),
                            });
                        }
                        let gone = self.removing.as_ref().filter(|r| r.0 == k).map(|r| r.1);
                        d.drop_button(w - 92, t + 22, DropTwin(i), gone);
                        // hit() answers the first box: the X and the pencil before their row.
                        let row = d.hits.remove(first);
                        d.hits.push(row);
                    } else {
                        // Grip: drag a row by any part of it to move it.
                        for (gx, gy) in [(45, -6), (50, -6), (45, 0), (50, 0), (45, 6), (50, 6)] {
                            d.card([gx, t + 37 + gy, 3, 3], 1, d.c.soft, d.c.soft);
                        }
                        let a = &s.profiles[i];
                        let tag = match a.kind.as_str() {
                            "Plan" => chooser::plan_tag(
                                &auth::plan_type(&a.token)
                                    .or_else(|| auth::plan_type(&a.identity))
                                    .unwrap_or_default(),
                            ),
                            "API" => "API".into(),
                            _ => "LOCAL".into(),
                        };
                        d.avatar([56, t + 16, 44, 44], &a.kind, &a.model);
                        // Ready (green) or not, on the picture's corner.
                        let dot = if a.kind == "Local" {
                            match s.local_up.get(&a.id) {
                                Some(true) => 0x28aa79,
                                Some(false) => 0xe84b40,
                                None => d.c.soft,
                            }
                        } else if a.ready() {
                            0x28aa79
                        } else {
                            d.c.soft
                        };
                        d.card([90, t + 48, 13, 13], 7, dot, d.c.card);
                        let name_w = d.measure(&a.name, 17, 600).min(ux - 116 - 44);
                        // Pencil right after the name: rename this account in place.
                        let px = 116 + name_w + 6;
                        let editing = self.renaming.as_ref().filter(|r| r.0 == a.id);
                        if let Some((_, at)) = editing {
                            let b = d.rename_field(
                                116,
                                t + 12,
                                name_w + 46,
                                ux - 128,
                                &a.name,
                                self.phase(*at, 230.),
                            );
                            self.rename_box = Some([b[0] + RAIL, b[1], b[2], b[3]]);
                        } else {
                            d.text([116, t + 12, name_w + 2, 26], &a.name, 17);
                            let pen = if d.hot == Some(Edit(i)) {
                                d.c.ink
                            } else {
                                d.c.soft
                            };
                            d.glyph([px, t + 12, 26, 26], "\u{E70F}", 14, pen);
                        }
                        // Every account, in every state, gets the same tag and bars.
                        let (line, end) = account_line(s, a);
                        d.expiry(116, t + 40, ux - 128, &tag, line, end, cast[i + 1], clock);
                        self.friends = true;
                        if a.kind == "Plan" {
                            let u = s.usage.get(&a.id).copied().unwrap_or_default();
                            d.recharge(ux, t + 16, 248, "5h", u.five, fill);
                            d.recharge(ux, t + 44, 248, "Week", u.week, fill);
                        } else {
                            // Usable: full charge; not: nearly empty and red.
                            let (up, on, off) = if a.kind == "API" {
                                (Some(a.ready()), "paid", "")
                            } else {
                                (s.local_up.get(&a.id).copied(), "∞", "server")
                            };
                            let (full, pct, when) = match up {
                                Some(true) => (1., "On", on),
                                Some(false) => (0.06, "Off", off),
                                None => (0.06, "…", ""),
                            };
                            d.charge(ux, t + 29, 248, "", full, pct, when, fill);
                        }
                        let first = d.hits.len();
                        d.hits.push(Hit { cmd, bounds });
                        if editing.is_none() {
                            d.hits.push(Hit {
                                bounds: [px, t + 12, 26, 26],
                                cmd: Edit(i),
                            });
                        }
                        let gone = self.removing.as_ref().filter(|r| r.0 == a.id).map(|r| r.1);
                        d.drop_button(w - 92, t + 22, Drop(i), gone);
                        // hit() answers the first box, so the X and the pencil come before
                        // the row they sit on.
                        let row = d.hits.remove(first);
                        d.hits.push(row);
                    }
                }
                // The Aks tab's Add row, right under its copies.
                if add_row {
                    let t = at + ids.len() as i32 * pitch + slide;
                    if t < bottom && t + 60 > top {
                        let b = [40, t, content, 64];
                        let hot = d.hot == Some(NewTwin);
                        d.card(
                            b,
                            13,
                            if hot { d.c.tint } else { d.c.bg },
                            if hot { d.c.green } else { d.c.line },
                        );
                        let fill = if hot {
                            fx::mix(d.c.primary, 0xffffff, 0.16)
                        } else {
                            d.c.primary
                        };
                        d.card([58, t + 12, 40, 40], 20, fill, fill);
                        d.glyph([58, t + 12, 40, 40], "\u{E710}", 16, d.c.on);
                        d.text([116, t + 9, content - 100, 26], "New Aks", 17);
                        d.dim(
                            [116, t + 34, content - 100, 22],
                            "Another ChatGPT window with its own sign-in, chats and limits",
                        );
                        d.hits.push(Hit {
                            bounds: b,
                            cmd: NewTwin,
                        });
                    }
                }
                unsafe {
                    RestoreDC(d.dc, saved);
                }
                // Rows cut by the edges answer clicks only where they show.
                d.hits = std::mem::take(&mut d.hits)
                    .into_iter()
                    .enumerate()
                    .filter_map(|(k, mut h)| {
                        if k >= first_hit {
                            let [_, y, _, ht] = h.bounds;
                            let (a, b) = (y.max(top), (y + ht).min(bottom));
                            if b <= a {
                                return None;
                            }
                            h.bounds[1] = a;
                            h.bounds[3] = b - a;
                        }
                        Some(h)
                    })
                    .collect();
                // A thin scroll bar when the list is longer than its space.
                if span > room {
                    let x = w - 31;
                    let thumb = (room * room / span).max(28);
                    let y = top + (room - thumb) * self.scroll / (span - room);
                    d.card([x, top, 4, room], 2, d.c.line, d.c.line);
                    d.card([x, y, 4, thumb], 2, d.c.soft, d.c.soft);
                }
            }
        }
        // The bottom bar appears only with something to say or do.
        if !self.notice.is_empty() || !self.linked {
            d.card([0, h - 40, w, 42], 0, d.c.card, d.c.line);
            d.label(
                [40, h - 40, w - 227, 40],
                &self.notice,
                14,
                500,
                d.c.soft,
                false,
            );
        }
        // API and local accounts need Codex connected.
        if !self.linked {
            d.button(
                [w - 181, h - 37, 141, 34],
                "Connect Codex",
                Go(Setup),
                false,
            );
        }
        // Dropdowns grow out of their button like a slim rail opening into a glass panel,
        // their words decode into place and a highlight glides to the row under the pointer.
        let (kind, opening, at) = self.pop;
        let open_now = self.menu;
        macro_rules! gl {
            () => {
                (&mut self.hl, &mut self.gliding, open_now)
            };
        }
        let p = if opening {
            self.phase(at, 210.)
        } else {
            1. - self.phase(at, 150.)
        };
        if p > 0. && kind == 1 && self.page == Home {
            let rows: Vec<MenuRow> = vec![
                (
                    "Sign in with Codex".into(),
                    "Your ChatGPT plan, same limits as Codex".into(),
                    Go(Plan),
                    None,
                    false,
                ),
                (
                    "OpenAI API key".into(),
                    "Paid per use on your API account".into(),
                    Go(Api),
                    None,
                    false,
                ),
                (
                    "Local model".into(),
                    "Basalt presets or a server on this PC".into(),
                    Go(Basalt),
                    None,
                    false,
                ),
            ];
            Self::dropdown(
                gl!(),
                &mut d,
                [w - 80, 19, 40, 40],
                [w - 340, 66, 300],
                p,
                None,
                &rows,
                Menu,
            );
        }
        self.hits = d.hits;
        self.tags = d.tags.take();
        if let Some(fresh) = d.under.take()
            && let Some((old, _)) = self.under.replace(fresh)
        {
            unsafe {
                DeleteObject(old);
            }
        }
        if self.gliding {
            self.kick();
        }
        if matches!(self.page, Home | Twins) && !self.friends_on && self.motion && !self.h.is_null()
        {
            unsafe {
                if GetForegroundWindow() == self.h {
                    SetTimer(self.h, 3, 40, None);
                    self.friends_on = true;
                }
            }
        }
    }

    fn dispatch(&mut self, c: Cmd) {
        if let Err(e) = self.act(c) {
            self.notice = format!("{e:#}")
        }
        self.redraw()
    }
    fn hit(&self, l: isize) -> Option<Cmd> {
        let x = (l as i16 as f32 / self.z) as i32;
        let y = ((l >> 16) as i16 as f32 / self.z) as i32;
        self.hits
            .iter()
            .find(|h| {
                let [a, b, w, t] = h.bounds;
                x >= a && y >= b && x < a + w && y < b + t
            })
            .map(|v| v.cmd)
    }
    unsafe fn key(&mut self, key: u16) {
        match key {
            VK_ESCAPE => {
                if self.renaming.is_some() {
                    self.cancel_rename()
                } else if self.menu {
                    let was = self.menu;
                    self.menu = false;
                    self.pop_change(was);
                    self.redraw()
                } else if self.searching {
                    self.dispatch(Search);
                    if self.searching {
                        self.set(0, "");
                        self.dispatch(Search)
                    }
                } else if is_sheet(self.page) {
                    self.dispatch(Back)
                }
            }
            // Enter in a text box: saves the name being edited, or the popup's form.
            VK_RETURN if GetFocus() != self.h => {
                if self.renaming.is_some() {
                    self.dispatch(RenameOk)
                } else if matches!(self.page, Plan | Api | Local) {
                    self.dispatch(Save)
                }
            }
            VK_TAB | VK_DOWN | VK_UP => {
                let n = self.hits.len();
                if n == 0 {
                    return;
                }
                let rev = key == VK_UP || GetKeyState(VK_SHIFT as i32) < 0;
                if key == VK_TAB {
                    let current = GetFocus();
                    let mut visible = self
                        .edits
                        .iter()
                        .copied()
                        .filter(|x| IsWindowVisible(*x) != 0)
                        .collect::<Vec<_>>();
                    if rev {
                        visible.reverse()
                    }
                    let next = visible
                        .iter()
                        .position(|x| *x == current)
                        .map(|i| i + 1)
                        .or_else(|| {
                            if self.focus.is_none()
                                || self.focus == Some(if rev { 0 } else { n - 1 })
                            {
                                Some(0)
                            } else {
                                None
                            }
                        });
                    if let Some(e) = next.and_then(|i| visible.get(i)) {
                        self.focus = None;
                        SetFocus(*e);
                        self.redraw();
                        return;
                    }
                }
                SetFocus(self.h);
                self.focus = Some(
                    self.focus
                        .map(|i| if rev { (i + n - 1) % n } else { (i + 1) % n })
                        .unwrap_or(if rev { n - 1 } else { 0 }),
                );
                self.redraw()
            }
            VK_RETURN | VK_SPACE => {
                if let Some(c) = self.focus.and_then(|i| self.hits.get(i)).map(|h| h.cmd) {
                    self.dispatch(c)
                }
            }
            _ => {}
        }
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const RefCell<Ui>;
    if msg == WM_ERASEBKGND {
        return 1;
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    if msg == WM_GETMINMAXINFO {
        let a = &mut *(l as *mut MINMAXINFO);
        a.ptMinTrackSize = POINT { x: 670, y: 560 };
        return 0;
    }
    if msg == WM_DPICHANGED {
        let r = &*(l as *const RECT);
        SetWindowPos(
            h,
            null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return 0;
    }
    if !p.is_null()
        && let Ok(mut u) = (*p).try_borrow_mut()
    {
        match msg {
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let c = {
                    let db = u.app.db.lock().unwrap();
                    colors(db.data.dark, db.data.theme)
                };
                HINT.store(rgb(c.soft), Ordering::Relaxed);
                SetBkColor(w as HDC, rgb(c.field));
                SetTextColor(w as HDC, rgb(c.ink));
                SetDCBrushColor(w as HDC, rgb(c.field));
                return GetStockObject(DC_BRUSH) as isize;
            }
            WM_SIZE => {
                u.resize();
                u.redraw();
                return 0;
            }
            WM_CLOSE if u.motion && !matches!(u.intro, Some((true, _))) => {
                // Closing plays its animation first; the timer closes the window after it.
                u.stage_end();
                u.menu = false;
                if u.stage_open(true) {
                    return 0;
                }
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let target = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                if r.right > 0 && r.bottom > 0 {
                    let dc = CreateCompatibleDC(target);
                    // Only the part being repainted is drawn (a bitmap just its size) and copied.
                    let c = ps.rcPaint;
                    let pic = CreateCompatibleBitmap(
                        target,
                        (c.right - c.left).max(1),
                        (c.bottom - c.top).max(1),
                    );
                    let old = SelectObject(dc, pic);
                    SetViewportOrgEx(dc, -c.left, -c.top, null_mut());
                    let z = u.z;
                    IntersectClipRect(dc, c.left, c.top, c.right, c.bottom);
                    u.paint(
                        dc,
                        (r.right as f32 / z) as i32,
                        (r.bottom as f32 / z) as i32,
                    );
                    BitBlt(
                        target,
                        c.left,
                        c.top,
                        c.right - c.left,
                        c.bottom - c.top,
                        dc,
                        c.left,
                        c.top,
                        SRCCOPY,
                    );
                    SelectObject(dc, old);
                    DeleteObject(pic);
                    DeleteDC(dc);
                }
                EndPaint(h, &ps);
                return 0;
            }
            WM_COMMAND => {
                if (w >> 16) as u32 == EN_CHANGE
                    && matches!(u.page, Home | Twins)
                    && u.renaming.is_none()
                {
                    u.scroll = 0;
                    u.redraw()
                }
                return 0;
            }
            WM_TIMER if w == 2 => {
                // Each minute while shown: the reset times move; limits reload every 5 minutes.
                if IsWindowVisible(h) != 0 && IsIconic(h) == 0 {
                    u.ticks += 1;
                    if u.ticks % 5 == 0 {
                        usage::refresh(&u.app);
                    }
                    if matches!(u.page, Home | Twins) {
                        u.redraw()
                    }
                }
                return 0;
            }
            WM_ACTIVATE if w & 0xffff != 0 => {
                // Opening the window shows fresh limits (at most once a minute), and they
                // fill up again like a charge.
                usage::refresh(&u.app);
                if matches!(u.page, Home | Twins) && IsIconic(h) == 0 {
                    u.fill_at = Instant::now();
                    u.kick();
                    u.redraw();
                }
            }
            WM_TIMER if w == 4 => {
                // The X's countdown: after three seconds (and a moment of green) it removes.
                match u.removing.clone() {
                    Some((id, at)) if at.elapsed().as_secs_f32() >= 3.45 => {
                        KillTimer(h, 4);
                        u.removing = None;
                        if let Some(tid) = id.strip_prefix("twin:").map(str::to_owned) {
                            u.task("Removing Aks…", move |a| {
                                let tw =
                                    a.db.lock()
                                        .unwrap()
                                        .data
                                        .twins
                                        .iter()
                                        .find(|t| t.id == tid)
                                        .cloned();
                                let tw = tw.context("Already removed.")?;
                                crate::twins::remove(&tw)?;
                                a.db.lock().unwrap().change(|s| {
                                    s.twins.retain(|t| t.id != tw.id);
                                    Ok(())
                                })?;
                                Ok(format!(
                                    "{} removed · its folder is in the Recycle Bin",
                                    tw.name
                                ))
                            });
                        } else {
                            u.task("Removing account…", move |a| auth::logout(a, &id, true));
                        }
                    }
                    Some(_) => {}
                    None => {
                        KillTimer(h, 4);
                    }
                }
                u.redraw();
                return 0;
            }
            WM_TIMER if w == 3 => {
                // The expiry friends move only while GPT AKS is in front and showing the list.
                if IsIconic(h) == 0 && GetForegroundWindow() == h && matches!(u.page, Home | Twins)
                {
                    if u.intro.is_none() {
                        u.friends_frame();
                    }
                } else {
                    KillTimer(h, 3);
                    u.friends_on = false;
                }
                return 0;
            }
            WM_TIMER => {
                if let Some((closing, at)) = u.intro {
                    let done = at.elapsed().as_secs_f32()
                        >= if closing { intro::CLOSE } else { intro::OPEN };
                    if done && closing {
                        KillTimer(h, 1);
                        u.stage_end();
                        DestroyWindow(h);
                        return 0;
                    }
                    if done {
                        // The window takes the animation's place, then its bars fill.
                        u.intro = None;
                        u.fill_at = Instant::now();
                        quiet_show(h, SW_SHOWNORMAL);
                        UpdateWindow(h);
                        u.stage_end();
                    } else {
                        u.stage_frame();
                        return 0;
                    }
                }
                if !u.animating() {
                    KillTimer(h, 1);
                    u.resize();
                }
                u.redraw();
                return 0;
            }
            WM_MOUSEMOVE => {
                if u.drag.is_some() {
                    let y = ((l >> 16) as i16 as f32 / u.z) as i32;
                    u.drag_at.1 = y;
                    if !u.dragging && (y - u.drag_at.0).abs() > 6 {
                        u.dragging = true;
                    }
                    if u.dragging {
                        // Near the list's edges the list scrolls to bring more rows in.
                        let (top, bottom) = u.view;
                        if y < top + 24 {
                            u.scroll -= 14
                        } else if y > bottom - 24 {
                            u.scroll += 14
                        }
                        SetCursor(LoadCursorW(null_mut(), IDC_SIZENS));
                        u.redraw();
                        return 0;
                    }
                }
                let over = u.hit(l);
                if over != u.hot {
                    u.hot = over;
                    u.focus = None;
                    u.redraw()
                }
                SetCursor(LoadCursorW(
                    null_mut(),
                    if over.is_some_and(|c| !matches!(c, Stay | Outside)) {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    },
                ));
                return 0;
            }
            WM_LBUTTONDOWN => {
                // A click anywhere but its tick saves a name being edited in place.
                if u.renaming.is_some() && u.hit(l) != Some(RenameOk) {
                    u.commit_rename()
                }
                SetFocus(h);
                u.focus = None;
                match u.hit(l) {
                    Some(Select(i)) => {
                        let y = ((l >> 16) as i16 as f32 / u.z) as i32;
                        u.drag = Some(i);
                        u.drag_at = (y, y);
                        u.drag_scroll = u.scroll;
                        u.dragging = false;
                        SetCapture(h);
                    }
                    Some(cmd) => u.dispatch(cmd),
                    None if u.menu => {
                        let was = u.menu;
                        u.menu = false;
                        u.pop_change(was);
                        u.redraw()
                    }
                    None => {}
                }
                return 0;
            }
            WM_LBUTTONUP => {
                if let Some(i) = u.drag.take() {
                    ReleaseCapture();
                    if std::mem::take(&mut u.dragging) {
                        if let Some(j) = u.drop_at.take().filter(|&j| j != i) {
                            let _ = u.app.db.lock().unwrap().change(|s| {
                                if i < s.profiles.len() && j < s.profiles.len() {
                                    let row = s.profiles.remove(i);
                                    s.profiles.insert(j, row)
                                }
                                Ok(())
                            });
                        }
                        u.redraw()
                    } else if u.hit(l) == Some(Select(i)) {
                        u.dispatch(Select(i))
                    }
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                if matches!(u.page, Home | Twins) {
                    let notches = (w >> 16) as i16 as i32;
                    u.dispatch(Scroll(-notches * 72 / 120));
                    return 0;
                }
            }
            WM_KEYDOWN => {
                u.key(w as u16);
                return 0;
            }
            x if x == WM_APP + 1 => {
                u.events();
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(h, msg, w, l)
}
/// The opening or closing animation's own see-through window and what it draws from.
struct Stage {
    win: HWND,
    pic: fx::Canvas,
    logo: fx::Canvas,
    /// The frame in bands, drawn side by side.
    frame: Vec<fx::Canvas>,
    rows: Vec<(i32, i32)>,
    head: (i32, i32),
    mark: (f32, f32, f32),
    /// Background, card and line colours.
    pal: (u32, u32, u32),
    /// The frame's margin round the client area, and its top-left on screen.
    m: i32,
    at: POINT,
    /// The frame's bitmap: its DC, bitmap, bits and the DC's old bitmap.
    out: (HDC, HBITMAP, *mut u8, HGDIOBJ),
}
/// A 32-bit top-down bitmap (w x h) selected into a new DC: (dc, bitmap, bits, old).
unsafe fn dib(w: i32, h: i32) -> (HDC, HBITMAP, *mut u8, HGDIOBJ) {
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w.max(1);
    bi.bmiHeader.biHeight = -h.max(1);
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let mem = CreateCompatibleDC(null_mut());
    let old = SelectObject(mem, bmp);
    (mem, bmp, bits as *mut u8, old)
}
/// Shows or hides the window without Windows' own fade, which the animation replaces.
unsafe fn quiet_show(h: HWND, cmd: SHOW_WINDOW_CMD) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute,
    };
    let on: i32 = 1;
    DwmSetWindowAttribute(
        h,
        DWMWA_TRANSITIONS_FORCEDISABLED as u32,
        (&on as *const i32).cast(),
        4,
    );
    ShowWindow(h, cmd);
    let off: i32 = 0;
    DwmSetWindowAttribute(
        h,
        DWMWA_TRANSITIONS_FORCEDISABLED as u32,
        (&off as *const i32).cast(),
        4,
    );
}
/// Reserve each character once, independently of the visible list order.
fn friends_for<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut ids: Vec<_> = ids.enumerate().collect();
    ids.sort_unstable_by_key(|&(index, id)| (index != 0, id));
    let mut cast = vec![0; ids.len()];
    let mut used = [false; FRIENDS];
    for (rank, (index, id)) in ids.into_iter().enumerate() {
        let seed = id
            .bytes()
            .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
        cast[index] = if rank < FRIENDS {
            let pick = (0..FRIENDS)
                .map(|k| (seed as usize + k) % FRIENDS)
                .find(|&k| !used[k])
                .unwrap();
            used[pick] = true;
            pick
        } else {
            rank
        };
    }
    cast
}
const FRIENDS: usize = 8;
#[test]
fn distinct_friends_after_reorder() {
    let names: Vec<_> = (0..64).map(|i| i.to_string()).collect();
    let mut cast = friends_for(names.iter().map(String::as_str));
    let reversed =
        friends_for(std::iter::once("0").chain(names[1..].iter().rev().map(String::as_str)));
    cast[1..].reverse();
    assert_eq!(cast, reversed);
    cast.sort_unstable();
    cast.dedup();
    assert_eq!(cast.len(), 64);
}
/// A popup's place in a window `w` x `h` (layout units, rail included): x, y, width, height.
fn sheet_box(page: Page, w: i32, h: i32, presets: usize) -> Box4 {
    let sw = (w - 80).min(560);
    let sh = match page {
        Plan => 330,
        Api => 420,
        Local => 440,
        Basalt => 200 + 62 * presets.max(1) as i32,
        _ => 380,
    }
    .min(h - 40);
    [(w - sw) / 2, ((h - sh) / 2).max(20), sw, sh]
}
/// A popup's text boxes: which edit, its field (inside the popup) and its label.
fn sheet_fields(page: Page, sw: i32) -> Vec<(usize, Box4, &'static str)> {
    let fw = sw - 56;
    match page {
        Plan => vec![(0, [28, 186, fw, 42], "Account name")],
        Api => vec![
            (0, [28, 112, fw, 42], "Account name"),
            (2, [28, 194, fw, 42], "API key  ·  paid separately"),
        ],
        Local => vec![
            (0, [28, 112, fw, 42], "Account name"),
            (1, [28, 194, fw, 42], "Port on 127.0.0.1"),
            (
                3,
                [28, 276, fw, 60],
                "Model IDs separated by commas  ·  blank to fetch from server",
            ),
        ],
        _ => vec![],
    }
}
/// The search field's right end and open width on a page `w` wide.
fn search_span(w: i32) -> (i32, i32) {
    let right = w - 88 - 40 - 8 - 68 - 8;
    (right, right - 40)
}
use std::sync::atomic::{AtomicIsize, AtomicU32};
const EM_GETRECT: u32 = 0x00B2;
static EDIT_PROC: AtomicIsize = AtomicIsize::new(0);
static HINT: AtomicU32 = AtomicU32::new(0x888888);
static HINT_ON: AtomicBool = AtomicBool::new(false);
/// The first text box draws "Search accounts…" while it is the empty search field.
unsafe extern "system" fn search_hint(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    let old: WNDPROC = std::mem::transmute(EDIT_PROC.load(Ordering::Acquire));
    // Ctrl+A selects all (a plain edit box only beeps).
    if msg == WM_CHAR && w == 1 {
        SendMessageW(h, EM_SETSEL, 0, -1);
        return 0;
    }
    let r = CallWindowProcW(old, h, msg, w, l);
    if msg == WM_PAINT && HINT_ON.load(Ordering::Relaxed) && GetWindowTextLengthW(h) == 0 {
        let dc = GetDC(h);
        let f = SendMessageW(h, WM_GETFONT, 0, 0) as HFONT;
        let o = SelectObject(dc, f);
        SetTextColor(dc, HINT.load(Ordering::Relaxed));
        SetBkMode(dc, TRANSPARENT as i32);
        let mut rc = RECT::default();
        SendMessageW(h, EM_GETRECT, 0, &mut rc as *mut RECT as isize);
        DrawTextW(
            dc,
            wide("Search accounts…").as_ptr(),
            -1,
            &mut rc,
            DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, o);
        ReleaseDC(h, dc);
    }
    r
}
/// The caption (title, minimize, maximize, close) in GPT AKS's own background and text colours.
unsafe fn title_bar(h: HWND, dark: bool, theme: u8) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let c = colors(dark, theme);
    let set = |attr: u32, v: u32| {
        DwmSetWindowAttribute(h, attr, (&v as *const u32).cast(), 4);
    };
    set(20, dark as u32); // DWMWA_USE_IMMERSIVE_DARK_MODE
    set(35, rgb(c.bg)); // DWMWA_CAPTION_COLOR
    set(36, rgb(c.ink)); // DWMWA_TEXT_COLOR
    set(34, rgb(c.bg)); // DWMWA_BORDER_COLOR
}
unsafe fn setup(u: &RefCell<Ui>) -> Result<HWND> {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let instance = GetModuleHandleW(null());
    let class = wide("GptAks.Window");
    let icon = LoadIconW(instance, 1usize as _);
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        hIcon: icon,
        style: CS_HREDRAW | CS_VREDRAW,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let stage = wide("GptAks.Intro");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: instance,
        lpszClassName: stage.as_ptr(),
        ..Default::default()
    });
    let z = GetDpiForSystem() as f32 / 96.;
    let w = ((850. * z) as i32).min(GetSystemMetrics(SM_CXSCREEN) - 30);
    let height = ((626. * z) as i32).min(GetSystemMetrics(SM_CYSCREEN) - 75);
    let h = CreateWindowExW(
        0,
        class.as_ptr(),
        wide(crate::NAME).as_ptr(),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        w,
        height,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    ensure!(!h.is_null(), "Could not open the GPT AKS window.");
    SetWindowLongPtrW(h, GWLP_USERDATA, u as *const _ as isize);
    let mut u = u.borrow_mut();
    u.h = h;
    {
        let db = u.app.db.lock().unwrap();
        title_bar(h, db.data.dark, db.data.theme);
    }
    // Plan limits: refreshed while the window is on screen (see WM_TIMER 2).
    SetTimer(h, 2, 60_000, None);
    usage::refresh(&u.app);
    let mut animate = 1i32;
    SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        &mut animate as *mut _ as _,
        0,
    );
    u.motion = animate != 0;
    for (i, slot) in u.edits.iter_mut().enumerate() {
        let style = WS_CHILD
            | WS_TABSTOP
            | if i == 3 {
                ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL
            } else {
                ES_AUTOHSCROLL as u32 | if i == 2 { ES_PASSWORD as u32 } else { 0 }
            };
        let e = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            null(),
            style,
            0,
            0,
            0,
            0,
            h,
            (100 + i) as HMENU,
            instance,
            null(),
        );
        ensure!(!e.is_null(), "Could not create text entry.");
        SendMessageW(
            e,
            EM_SETLIMITTEXT,
            if i == 3 { 30 * 1024 * 1024 } else { 4096 },
            0,
        );
        if i == 0 {
            EDIT_PROC.store(
                SetWindowLongPtrW(e, GWLP_WNDPROC, search_hint as *const () as isize),
                Ordering::Release,
            );
        }
        *slot = e;
    }
    u.app.win.store(h as isize, Ordering::Release);
    u.resize();
    Ok(h)
}
pub fn run(app: Shared, rx: mpsc::Receiver<Event>) -> Result<()> {
    let ui = RefCell::new(Ui::new(app.clone(), rx));
    unsafe {
        let h = setup(&ui)?;
        // Each copy's helper reads its name beside its folder.
        let twins = app.db.lock().unwrap().data.twins.clone();
        for t in &twins {
            crate::twins::set_name(t)
        }
        // Shortcuts made by an older GPT AKS (another icon or exe path) are made again.
        thread::spawn(move || {
            crate::twins::refresh_shortcuts(&twins);
            let _ = crate::uninstall::register();
        });
        let relay = app.clone();
        thread::spawn(move || {
            crate::twins::save_memory(|| relay.active.load(Ordering::Relaxed) > 0)
        });
        if env::args().nth(1).as_deref() != Some("--self-check") {
            crate::location_bar::start(app.clone());
        }
        // The window opens with its animation (when Windows animations are on); it shows
        // itself once the animation is done.
        let staged = {
            let mut u = ui.borrow_mut();
            u.motion && u.stage_open(false)
        };
        if !staged {
            ShowWindow(h, SW_SHOWNORMAL);
            UpdateWindow(h);
        }
        if env::args().nth(1).as_deref() == Some("--self-check") {
            let hwnd = h as isize;
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(65));
                PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
            });
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            // Tab, Esc and Enter in the text boxes (not Enter in the multi-line models box).
            if msg.message == WM_KEYDOWN
                && msg.hwnd != h
                && (matches!(msg.wParam as u16, VK_TAB | VK_ESCAPE)
                    || (msg.wParam as u16 == VK_RETURN && msg.hwnd != ui.borrow().edits[3]))
            {
                ui.borrow_mut().key(msg.wParam as u16);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        app.win.store(0, Ordering::Release);
        DeleteObject(ui.borrow().font);
    }
    Ok(())
}

#[cfg(test)]
pub unsafe fn capture_frame(file: &str, w: i32, height: i32, draw: impl FnOnce(HDC)) -> Result<()> {
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biPlanes = 1;
    let dc = CreateCompatibleDC(null_mut());
    let mut raw = null_mut();
    let bm = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, null_mut(), 0);
    ensure!(!bm.is_null(), "Bitmap unavailable");
    let old = SelectObject(dc, bm);
    draw(dc);
    GdiFlush();
    let data = std::slice::from_raw_parts(raw as *const u8, (w * height * 4) as usize);
    let mut rgb = Vec::new();
    for p in data.as_chunks::<4>().0 {
        rgb.extend([p[2], p[1], p[0]])
    }
    let mut enc = png::Encoder::new(
        fs::File::create(format!(".phase0/{file}.png"))?,
        w as u32,
        height as u32,
    );
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    SelectObject(dc, old);
    DeleteObject(bm);
    DeleteDC(dc);
    Ok(())
}

#[cfg(test)]
pub fn test_render(app: Shared) -> Result<()> {
    let (_send, recv) = mpsc::channel();
    let cell = RefCell::new(Ui::new(app, recv));
    unsafe {
        let h = setup(&cell)?;
        let mut u = cell.borrow_mut();
        u.motion = false;
        u.z = 1.;
        let main_id = u.app.db.lock().unwrap().data.profiles[0].id.clone();
        u.selected = main_id;
        let capture = |u: &mut Ui, pg: Page, file: &str, w: i32, height: i32| -> Result<()> {
            u.go(pg);
            u.z = 1.;
            capture_frame(file, w, height, |dc| u.paint(dc, w, height))?;
            for t in &u.hits {
                let [x, y, b, c] = t.bounds;
                ensure!(
                    x >= 0 && y >= 0 && x + b <= w && y + c <= height,
                    "{file} control outside"
                );
            }
            Ok(())
        };
        {
            let mut db = u.app.db.lock().unwrap();
            let s = &mut db.data;
            s.default_plan = "plus".into();
            let soon = usage::Window {
                used: 34.,
                resets: usage::now() + 2 * 3600 + 600,
            };
            let week = usage::Window {
                used: 83.,
                resets: usage::now() + 3 * 86_400,
            };
            s.usage.insert(
                usage::DEFAULT.into(),
                usage::Usage {
                    five: Some(soon),
                    week: Some(week),
                },
            );
            let id = s.profiles[0].id.clone();
            let hot = usage::Window {
                used: 96.,
                resets: usage::now() + 1500,
            };
            s.usage.insert(
                id,
                usage::Usage {
                    five: Some(hot),
                    week: Some(soon),
                },
            );
        }
        u.app
            .db
            .lock()
            .unwrap()
            .data
            .plans
            .insert(usage::DEFAULT.into(), "Renews 12 Jan 2027".into());
        {
            let mut db = u.app.db.lock().unwrap();
            let id = db.data.profiles[0].id.clone();
            let now = usage::now() as i64;
            db.data
                .plan_ends
                .insert(usage::DEFAULT.into(), now + 24 * 86_400);
            db.data
                .plans
                .insert(id.clone(), "Expiry 22 Dec 2026".into());
            db.data.plan_ends.insert(id, now + 3 * 86_400);
        }
        capture(&mut u, Home, "day", 858, 660)?;
        // Every kind and state of account keeps the same tag and bars.
        {
            let mut db = u.app.db.lock().unwrap();
            for (name, kind, on) in [
                ("API key", "API", true),
                ("API off", "API", false),
                ("New plan", "Plan", true),
                ("Plan off", "Plan", false),
            ] {
                let mut p = Profile::new(name, kind)?;
                (p.token, p.account) = ("t".into(), "a".into());
                p.choose(vec![crate::vault::Model {
                    id: "gpt-6.2-sol".into(),
                    levels: vec![],
                }])?;
                p.on = on;
                db.data.profiles.push(p);
            }
            let s = &db.data;
            let of =
                |name: &str| account_line(s, s.profiles.iter().find(|p| p.name == name).unwrap()).0;
            assert_eq!(
                ["API key", "API off", "New plan", "Plan off"].map(of),
                ["Pay per use", "Off", "Checking plan…", "Off"]
            );
        }
        capture(&mut u, Home, "kinds", 858, 900)?;
        {
            let mut db = u.app.db.lock().unwrap();
            let keep = db.data.profiles.len() - 4;
            db.data.profiles.truncate(keep);
        }
        // The Aks tab: empty, then one signed-in copy and one not yet.
        capture(&mut u, Twins, "copies-empty", 858, 660)?;
        {
            let mut db = u.app.db.lock().unwrap();
            let s = &mut db.data;
            for (k, name) in ["Aks 1", "Work copy"].into_iter().enumerate() {
                let id = format!("{:032x}", k + 1);
                s.twins.push(crate::twins::Twin {
                    id: id.clone(),
                    name: name.into(),
                });
                if k == 0 {
                    let key = crate::twins::key(&id);
                    s.twin_plan
                        .insert(key.clone(), ("plus".into(), "acct".into()));
                    s.plans.insert(key.clone(), "Expiry 14 Jan 2027".into());
                    s.plan_ends
                        .insert(key.clone(), usage::now() as i64 + 26 * 86_400);
                    let five = usage::Window {
                        used: 12.,
                        resets: usage::now() + 3600,
                    };
                    s.usage.insert(
                        key,
                        usage::Usage {
                            five: Some(five),
                            week: Some(five),
                        },
                    );
                }
            }
        }
        capture(&mut u, Twins, "copies", 858, 660)?;
        capture(&mut u, Twins, "copies-small", 740, 560)?;
        {
            u.z = 1.;
            capture_frame("copies-hits", 858, 660, |dc| u.paint(dc, 858, 660))?;
            let at =
                |b: [i32; 4]| (((b[1] + b[3] / 2) as isize) << 16) | (b[0] + b[2] / 2) as isize;
            for want in [EditTwin(0), DropTwin(0), OpenTwin(1), Go(Home), NewTwin] {
                let b = u
                    .hits
                    .iter()
                    .find(|h| h.cmd == want)
                    .map(|h| h.bounds)
                    .expect("the Aks tab has its controls");
                assert!(
                    u.hit(at(b)) == Some(want),
                    "each control answers its own click"
                );
            }
        }
        // The pencil renames in place: the name stretches into a text box; the tick saves.
        u.go(Twins);
        u.act(EditTwin(0))?;
        ensure!(u.field(0) == "Aks 1", "renaming starts from the old name");
        u.motion = true;
        if let Some(r) = u.renaming.as_mut() {
            r.1 = Instant::now() - Duration::from_millis(110)
        }
        capture_frame("copies-rename-half", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.motion = false;
        capture_frame("copies-rename", 858, 660, |dc| u.paint(dc, 858, 660))?;
        ensure!(
            u.rename_box.is_some()
                && GetWindowLongW(u.edits[0], GWL_STYLE) as u32 & WS_VISIBLE != 0,
            "its text box shows in the row"
        );
        u.set(0, "Work two");
        u.act(RenameOk)?;
        ensure!(
            u.renaming.is_none() && u.app.db.lock().unwrap().data.twins[0].name == "Work two",
            "the new name is saved"
        );
        u.go(Home);
        // A click on a row's pencil opens that account for renaming, not the row.
        {
            u.z = 1.;
            capture_frame("pencil", 858, 660, |dc| u.paint(dc, 858, 660))?;
            let b = u
                .hits
                .iter()
                .find(|h| matches!(h.cmd, Edit(_)))
                .map(|h| h.bounds)
                .expect("rows have a pencil");
            let l = (((b[1] + b[3] / 2) as isize) << 16) | (b[0] + b[2] / 2) as isize;
            assert!(
                matches!(u.hit(l), Some(Edit(_))),
                "the pencil answers its click"
            );
        }
        // Opening and closing frames.
        for (closing, secs, name) in [
            (false, 0.15, "open-1"),
            (false, 0.4, "open-2"),
            (false, 0.62, "open-3"),
            (false, 0.8, "open-4"),
            (false, 0.98, "open-5"),
            (false, 1.2, "open-6"),
            (false, 1.4, "open-7"),
            (false, 1.75, "open-8"),
            (true, 0.1, "close-1"),
            (true, 0.3, "close-2"),
            (true, 0.55, "close-3"),
            (true, 0.8, "close-4"),
            (true, 1.0, "close-5"),
            (true, 1.2, "close-6"),
            (true, 1.4, "close-7"),
            (true, 1.55, "close-8"),
        ] {
            let (pic, rows) = u.picture(858, 660);
            let logo = Ui::chatgpt_mark(49);
            let m = 70;
            let mut frame = fx::Canvas::new(858 + 2 * m, 660 + 2 * m);
            let pal = {
                let db = u.app.db.lock().unwrap();
                colors(db.data.dark, db.data.theme)
            };
            let scene = intro::Scene {
                pic: &pic,
                logo: &logo,
                mark: (RAIL as f32 / 2., 40., 38.),
                head: (5, 70),
                rows: &rows,
                bg: pal.bg,
                card: pal.card,
                line: pal.line,
                z: 1.,
                m: m as f32,
            };
            if closing {
                intro::close(&mut frame, &scene, secs)
            } else {
                intro::open(&mut frame, &scene, secs)
            }
            // Over a grey desk, to see what is see-through.
            capture_frame(name, frame.w, frame.h, |dc| {
                let r = RECT {
                    left: 0,
                    top: 0,
                    right: frame.w,
                    bottom: frame.h,
                };
                SetDCBrushColor(dc, 0x707070);
                FillRect(dc, &r, GetStockObject(DC_BRUSH));
                frame.blit(dc, 0, 0);
            })?;
        }
        // The Add account dropdown half open and open, the X counting down.
        u.motion = true;
        u.menu = true;
        u.pop = (1, true, Instant::now() - Duration::from_millis(160));
        capture_frame("menu-half", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.pop = (1, true, Instant::now() - Duration::from_millis(2000));
        u.hot = Some(Go(Api));
        capture_frame("menu-open", 858, 660, |dc| u.paint(dc, 858, 660))?;
        assert!(u.hits[0].cmd == Go(Plan), "open menu rows come first");
        (u.menu, u.hot) = (false, None);
        u.pop = (0, false, Instant::now() - Duration::from_secs(9));
        let gone = u.app.db.lock().unwrap().data.profiles[1].id.clone();
        u.removing = Some((gone, Instant::now() - Duration::from_millis(1400)));
        capture_frame("remove-count", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.removing = None;
        u.motion = false;
        // Mid-flip of the day/night switch and the limits half filled.
        u.motion = true;
        u.theme_at = Instant::now() - Duration::from_millis(330);
        u.fill_at = Instant::now() - Duration::from_millis(500);
        capture_frame("day-flip", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.motion = false;
        // Search opens over the title and narrows the list.
        u.act(Search)?;
        assert!(u.searching, "search opens");
        u.set(0, "of");
        u.z = 1.;
        capture_frame("day-search", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.set(0, "");
        u.act(Search)?;
        assert!(!u.searching, "and closes when empty");
        u.act(Theme)?;
        capture(&mut u, Home, "kela-night", 858, 660)?;
        u.act(Theme)?;
        // Dragging the first account down one row: it follows the pointer, the next moves up.
        u.drag = Some(0);
        u.dragging = true;
        u.drag_at = (300, 360);
        capture_frame("day-drag", 858, 660, |dc| u.paint(dc, 858, 660))?;
        assert_eq!(u.drop_at, Some(1), "it would land in the second place");
        (u.drag, u.dragging) = (None, false);
        // Many accounts: the list scrolls under a fixed Default row, with a scroll bar.
        {
            let extra: Vec<Profile> = (0..5)
                .map(|k| {
                    let mut p = Profile::new(&format!("Extra {k}"), "Local").unwrap();
                    p.port = 8080;
                    p.choose(vec![Model {
                        id: "qwen-x".into(),
                        levels: vec![],
                    }])
                    .unwrap();
                    p
                })
                .collect();
            u.app.db.lock().unwrap().data.profiles.extend(extra);
        }
        u.scroll = 130;
        capture_frame("day-scroll", 858, 660, |dc| u.paint(dc, 858, 660))?;
        assert!(u.scroll == 130, "scrolled part way");
        u.scroll = 99_999;
        capture_frame("day-scroll-end", 858, 660, |dc| u.paint(dc, 858, 660))?;
        assert!(u.scroll < 99_999 && u.scroll > 0, "clamped to the end");
        for h in &u.hits {
            if let Select(_) = h.cmd {
                assert!(
                    h.bounds[1] >= u.view.0 && h.bounds[1] + h.bounds[3] <= u.view.1,
                    "rows answer clicks only inside the list"
                );
            }
        }
        u.app.db.lock().unwrap().data.profiles.truncate(3);
        u.scroll = 0;
        u.act(Menu)?;
        assert!(u.menu, "Add account opens its menu");
        capture_frame("day-menu", 858, 660, |dc| u.paint(dc, 858, 660))?;
        assert!(u.hits[0].cmd == Go(Plan), "menu rows come first");
        u.act(Menu)?;
        assert!(!u.menu, "and closes again");
        capture(&mut u, Home, "day-narrow", 670, 560)?;
        u.act(Theme)?;
        capture(&mut u, Home, "night-home", 858, 660)?;
        // Adding and connecting open as popups over the list.
        capture(&mut u, Setup, "desktop", 740, 560)?;
        capture(&mut u, Plan, "sheet-plan", 858, 660)?;
        ensure!(
            u.hits.last().map(|h| h.cmd) == Some(Outside),
            "beside a popup closes it, nothing under it answers"
        );
        capture(&mut u, Api, "sheet-api", 740, 560)?;
        capture(&mut u, Local, "sheet-local", 740, 560)?;
        u.go(Api);
        u.motion = true;
        u.opened = Instant::now() - Duration::from_millis(110);
        capture_frame("sheet-half", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.motion = false;
        u.go(Local);
        u.set(0, "Manual");
        u.set(1, "8077");
        u.set(3, "a,b");
        u.act(Save)?;
        assert_eq!(u.profile()?.models.len(), 2);
        ensure!(u.page == Home, "saving closes the popup");
        let i = {
            let db = u.app.db.lock().unwrap();
            db.data
                .profiles
                .iter()
                .position(|p| p.id == u.selected)
                .context("saved")?
        };
        u.act(Edit(i))?;
        u.set(0, "Renamed");
        u.act(RenameOk)?;
        assert_eq!(u.profile()?.name, "Renamed");
        u.go(Basalt);
        let preset = |id: &str| Model {
            id: id.into(),
            levels: vec![],
        };
        u.basalt = vec![
            (
                "Qwen4 35B".into(),
                ["qwen", "qwen-low", "qwen-high"].map(preset).into(),
            ),
            ("Inkling 2 Mini".into(), vec![preset("inkling")]),
        ];
        capture(&mut u, Basalt, "sheet-basalt", 858, 660)?;
        u.act(Pick(0))?;
        assert!(u.profile()?.models.len() >= 3);
        // Switching tabs: the pill glides and the list slides in.
        u.motion = true;
        u.go(Twins);
        u.tab_at = Instant::now() - Duration::from_millis(120);
        capture_frame("tab-switch", 858, 660, |dc| u.paint(dc, 858, 660))?;
        u.motion = false;
        u.go(Home);
        u.act(Theme)?;
        u.app.db.lock().unwrap().data.profiles.clear();
        capture(&mut u, Home, "start", 858, 660)?;
        DestroyWindow(h);
        DeleteObject(u.font);
    }
    println!("Native UI checks OK");
    Ok(())
}
