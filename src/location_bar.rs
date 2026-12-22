//! A separate no-activate window. It never injects code, edits the draft or sends keystrokes.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use crate::location::Chat;
use std::ptr::{null, null_mut};
use windows::Win32::UI::Accessibility::IUIAutomation;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*},
};

const TICK: usize = 7;
/// Posted to the bar when another window takes the foreground (from a WinEvent, not a hook on input).
const FRONT: u32 = WM_APP + 0x47;
/// Codex covers the bar the moment it is activated; lift the bar right away, not at the next poll.
unsafe extern "system" fn front_changed(
    _: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
    _: u32,
    h: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let bar = BAR.with(|b| b.get()) as HWND;
    if !bar.is_null() {
        PostMessageW(bar, FRONT, h as usize, 0);
    }
}
pub(super) const CLICK: u32 = WM_APP + 39;
#[derive(PartialEq, Eq, Clone)]
struct Frame {
    host: isize,
    chat: Chat,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    text: String,
    dark: bool,
    /// Where the widest label would sit (x, width): room for a live preview to grow into.
    room: (i32, i32),
}
pub fn model_name(id: &str) -> String {
    let Some(tail) = id.strip_prefix("gpt-") else {
        return id.into();
    };
    let (version, family) = tail.split_once('-').unwrap_or((tail, ""));
    if !version.starts_with(|c: char| c.is_ascii_digit()) {
        return id.into();
    }
    let mut name = format!("GPT-{version}");
    for word in family.split('-').filter(|w| !w.is_empty()) {
        name.push(' ');
        name.push_str(match word {
            "astra" => "Astra",
            "sol" => "Sol",
            "terra" => "Terra",
            "luna" => "Luna",
            "codex" => "Codex",
            "pro" => "Pro",
            _ => word,
        });
    }
    name
}
pub fn effort_name(level: &str) -> &str {
    match level {
        "" => "Auto",
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Light",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        other => other,
    }
}
/// Marks the chip shown on Codex's new-chat page for a waiting "+" pick.
const PENDING: &str = "pending";
fn selection(s: &Store, c: &Chat) -> String {
    let route = if c.provider == "openai" {
        match s.native.get(&c.tid) {
            None => return "Default".into(),
            other => other,
        }
    } else {
        s.routes.get(&c.tid).filter(|r| r.native == c.model)
    };
    let (alias, effort) = route.map_or((&c.model, &c.effort), |r| (&r.target, &r.effort));
    label(s, alias, effort).unwrap_or_else(|| "Choose account".into())
}
fn label(s: &Store, alias: &str, effort: &str) -> Option<String> {
    for p in &s.profiles {
        if !p.ready() || !alias.starts_with(&format!("aks-{}-", p.id)) {
            continue;
        }
        if let Some(m) = p.models.iter().find(|m| p.alias(&m.id) == *alias) {
            let label = if p.kind == "API" { "API  " } else { "" };
            if m.levels.is_empty() {
                return Some(format!("{label}{}\t{}\t", p.name, model_name(&m.id)));
            }
            // Fourth field: where the level sits, 0..=100, for the chip's colour (not drawn).
            let at = m.levels.iter().position(|l| l == effort).unwrap_or(0);
            let pct = at * 100 / (m.levels.len().max(2) - 1);
            return Some(format!(
                "{label}{}\t{}\t{}\t{pct}",
                p.name,
                model_name(&m.id),
                effort_name(effort)
            ));
        }
    }
    None
}
fn valid(chat: &Chat, title: &str) -> bool {
    !title.trim().is_empty()
        && title == chat.name
        && (chat.provider == "openai"
            || chat.provider == desktop::PROVIDER && chat.model.starts_with("aks-"))
}
unsafe fn frame(u: &IUIAutomation, a: &Shared, h: HWND) -> Option<Frame> {
    if !anchor::host(h) || IsIconic(h) != 0 {
        return None;
    }
    let chat = (|| {
        let (r, title) = anchor::locate(u, h).ok()?.read().ok()?;
        layout(a, h, r, title, location::current()?)
    })();
    chat.or_else(|| pending_frame(u, a, h))
}
/// Codex's new-chat page after a "+" pick: the chip shows the picked account until the first
/// message is sent (then the chat is routed and shows as usual).
unsafe fn pending_frame(u: &IUIAutomation, a: &Shared, h: HWND) -> Option<Frame> {
    let text = {
        let db = a.db.lock().ok()?;
        let (r, _, since) = db.data.pending.as_ref()?;
        if relay::now_ms() > since + 600_000 {
            return None;
        }
        label(&db.data, &r.target, &r.effort)?
    };
    let chat = Chat {
        tid: Uuid::nil(),
        provider: PENDING.into(),
        model: String::new(),
        name: String::new(),
        effort: String::new(),
        cwd: String::new(),
    };
    place(h, anchor::composer(u, h)?, text, chat)
}
// The Add menu covers the entire editor and extends past both edges.
// Reserve a side gutter outside it. On narrow windows or when the editor is
// replaced by a question/approval card, keep the control by the title.
fn dock(area: &anchor::Area, wanted: i32, dpi: i32, bottom: i32) -> Option<(i32, i32, i32)> {
    let px = |n: i32| n * dpi / 96;
    let b = area.header;
    let inset = px(6);
    let margin = px(26);
    let min = px(110);
    let fit = |w: i32| w.min(wanted);
    // First choice: inside the composer, just left of the model button, like a native chip.
    // Codex's menus open upward from this row, so nothing covers it or is covered by it.
    if let Some(g) = area.gap {
        let room = g.right - g.left - 2 * px(8);
        // Inside the composer it shrinks down to its initials and the plus, never vanishing.
        if room >= px(62) {
            let w = fit(room);
            let y = (g.top + g.bottom) / 2 - px(14);
            return Some((g.right - px(8) - w, y, w));
        }
    }
    if let Some(r) = area.editor {
        let left = r.left - b.left - margin - inset;
        let right = b.right - r.right - margin - inset;
        let y = r.top - px(48);
        if y > b.bottom + inset {
            if left >= min {
                let w = fit(left);
                return Some((r.left - margin - w, y, w));
            }
            if right >= min {
                return Some((r.right + margin, y, fit(right)));
            }
        }
    }
    if let Some(card) = area.panel
        && bottom - b.bottom > px(200)
    {
        let space = px(12);
        let y = bottom - px(147);
        let left = card.left - b.left - inset - space;
        let right = b.right - card.right - inset - space;
        if left >= min {
            let w = fit(left);
            return Some((card.left - space - w, y, w));
        }
        if right >= min {
            return Some((card.right + space, y, fit(right)));
        }
    }
    // No measured gutter: do not estimate a card's position from window width.
    let w = fit(b.right - b.left - 2 * inset);
    (w >= min).then_some((b.left + inset, b.bottom + px(6), w))
}
unsafe fn layout(
    a: &Shared,
    h: HWND,
    area: anchor::Area,
    title: String,
    chat: Chat,
) -> Option<Frame> {
    if !valid(&chat, &title) {
        return None;
    }
    let text = selection(&a.db.lock().ok()?.data, &chat);
    place(h, area, text, chat)
}
unsafe fn place(h: HWND, area: anchor::Area, text: String, chat: Chat) -> Option<Frame> {
    let dark = desktop::chatgpt_dark();
    let scale = |x: i32| x * GetDpiForWindow(h) as i32 / 96;
    // Same height as Codex's own model chip (28 at 96 DPI).
    let height = scale(28);
    let mut rc = RECT::default();
    GetWindowRect(h, &mut rc);
    let (x, y, width) = dock(
        &area,
        label_width(&text, height).clamp(scale(110), scale(350)),
        GetDpiForWindow(h) as i32,
        rc.bottom,
    )?;
    // Never past the work area (a taskbar that stays up); an auto-hide one covers the bar.
    let mut mon = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mon) != 0 {
        let work = mon.rcWork;
        rc.left = rc.left.max(work.left);
        rc.top = rc.top.max(work.top);
        rc.right = rc.right.min(work.right);
        rc.bottom = rc.bottom.min(work.bottom);
    }
    if x < rc.left || y < rc.top || x + width > rc.right || y + height > rc.bottom {
        return None;
    }
    let room = dock(&area, scale(350), GetDpiForWindow(h) as i32, rc.bottom)
        .filter(|&(rx, _, rw)| rx >= rc.left && rx + rw <= rc.right)
        .map_or((x, width), |(rx, _, rw)| (rx, rw));
    Some(Frame {
        host: h as isize,
        chat,
        x,
        y,
        w: width,
        h: height,
        text,
        dark,
        room,
    })
}
// Matches Codex's chip text: semibold name and model, regular muted level, 19 px in a 42 px chip.
unsafe fn label_font(height: i32, weight: i32) -> HFONT {
    CreateFontW(
        -(height * 19) / 42,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide("Segoe UI").as_ptr(),
    )
}
unsafe fn measure(dc: HDC, value: &str) -> i32 {
    let data = wide(value);
    let mut sz = SIZE::default();
    GetTextExtentPoint32W(dc, data.as_ptr(), data.len() as i32 - 1, &mut sz);
    sz.cx
}
unsafe fn label_width(text: &str, height: i32) -> i32 {
    // Cache only the last measurement on the overlay thread.
    thread_local! {static LAST:std::cell::RefCell<(String,i32,i32)>=Default::default();}
    LAST.with(|cache| {
        let mut last = cache.borrow_mut();
        if last.0 == text && last.1 == height {
            return last.2;
        }
        let dc = GetDC(null_mut());
        let font = label_font(height, 600);
        let old = SelectObject(dc, font);
        let width = text
            .split('\t')
            .take(3)
            .map(|t| measure(dc, t))
            .sum::<i32>();
        SelectObject(dc, old);
        DeleteObject(font);
        ReleaseDC(null_mut(), dc);
        let pad = if text.contains('\t') { 64 } else { 50 };
        let value = width + pad * height / 30 + 2;
        *last = (text.into(), height, value);
        value
    })
}
unsafe fn draw_label(dc: HDC, text: &str, w: i32, height: i32, dark: bool, time: f32) {
    let px = |n: i32| n * height / 30;
    // Default stays a plain chip; any other account is tinted so it is seen at a glance.
    let picked = text.contains('\t');
    let (mut bg, primary, secondary, mut account) = match (dark, picked) {
        // Codex's chip at rest has the composer's own colour.
        (true, false) => (0x353434, 0xececec, 0xa0a0a0, 0xececec),
        (false, false) => (0xffffff, 0x232323, 0x666666, 0x232323),
        (true, true) => (0x1f3a4a, 0xf5f5f5, 0xb9c4cc, 0x75c7fa),
        (false, true) => (0xdaeefa, 0x232323, 0x5e6a73, 0x0b4f85),
    };
    let mood = text
        .split('\t')
        .nth(3)
        .and_then(|p| p.parse::<f32>().ok())
        .map(|p| (p / 100.).clamp(0., 1.));
    // With a reasoning level the chip takes the slider's colour and carries its water.
    let mut water = None;
    if let Some(m) = mood {
        let mix = |a: u32, b: u32, t: f32| {
            let ch = |s: u32| {
                let (x, y) = ((a >> s & 255) as f32, (b >> s & 255) as f32);
                ((x * t + y * (1. - t)).round() as u32) << s
            };
            ch(0) | ch(8) | ch(16)
        };
        let (level, foam) = chooser::level_colour(m, dark);
        // Over the composer's own grey, so every level keeps a clean hue.
        let base = if dark { 0x353434 } else { 0xffffff };
        bg = mix(level, base, if dark { 0.24 } else { 0.14 });
        water = Some((mix(level, base, if dark { 0.42 } else { 0.28 }), m));
        account = if dark { foam } else { level };
    }
    // Shapes 2x and scaled down so the wave edge stays smooth.
    const S: i32 = 2;
    let big = CreateCompatibleDC(dc);
    let bbmp = CreateCompatibleBitmap(dc, w * S, height * S);
    let bold = SelectObject(big, bbmp);
    let fill = CreateSolidBrush(bg);
    FillRect(
        big,
        &RECT {
            left: 0,
            top: 0,
            right: w * S,
            bottom: height * S,
        },
        fill,
    );
    DeleteObject(fill);
    if let Some((col, m)) = water {
        let h = (height * S) as f32;
        let (amp, speed) = (h * (0.04 + 0.06 * m), 1.4 + 2.8 * m);
        let mut pts = vec![POINT { x: 0, y: h as i32 }];
        for x in (0..=w * S).step_by(4) {
            let y = h * 0.6 + amp * ((x as f32 / h) * 2.4 - time * speed).sin();
            pts.push(POINT { x, y: y as i32 });
        }
        pts.push(POINT {
            x: w * S,
            y: h as i32,
        });
        let br = CreateSolidBrush(col);
        let pn = CreatePen(PS_SOLID, 1, col);
        let (op, ob) = (SelectObject(big, pn), SelectObject(big, br));
        Polygon(big, pts.as_ptr(), pts.len() as i32);
        SelectObject(big, op);
        SelectObject(big, ob);
        DeleteObject(pn);
        DeleteObject(br);
    }
    SetStretchBltMode(dc, HALFTONE);
    StretchBlt(dc, 0, 0, w, height, big, 0, 0, w * S, height * S, SRCCOPY);
    SelectObject(big, bold);
    DeleteObject(bbmp);
    DeleteDC(big);
    let font = label_font(height, 600);
    let thin = label_font(height, 400);
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    let mut parts = text.split('\t');
    let name = parts.next().unwrap_or_default();
    let model = parts.next().unwrap_or_default();
    let level = parts.next().unwrap_or_default();
    let name_w = measure(dc, name);
    let model_w = measure(dc, model);
    SelectObject(dc, thin);
    let level_w = measure(dc, level);
    let left = height * 13 / 42;
    let end = w - px(34);
    let available = end - left;
    let gap = px(11);
    let space = px(4);
    let details = gap + model_w + if level.is_empty() { 0 } else { space + level_w };
    // Narrower chips drop the model, then the level, and at the smallest show the initials.
    let show_model = !model.is_empty() && name_w.min(px(90)) + details <= available;
    // The full name comes before the level.
    let show_level = !show_model && !level.is_empty() && name_w + gap + level_w <= available;
    let initials = available < px(48);
    let paint = |value: &str, x: i32, right: i32, color: u32, f: HFONT| {
        SelectObject(dc, f);
        let mut rect = RECT {
            left: x,
            top: 0,
            right,
            bottom: height,
        };
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            wide(value).as_mut_ptr(),
            -1,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    };
    let name_end = if show_model {
        end - details
    } else if show_level {
        end - gap - level_w
    } else {
        end
    };
    if initials {
        let short: String = name
            .trim_start_matches("API  ")
            .trim()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .collect::<String>()
            .to_uppercase();
        let d = height - px(8);
        let (x, y) = (px(5), (height - d) / 2);
        let mut disc = crate::fx::Canvas::new(d, d);
        let (r, col) = (d as f32 / 2., account.swap_bytes() >> 8);
        disc.paint(
            [0., 0., d as f32, d as f32],
            |x, y| crate::fx::circle(x, y, r, r, r),
            |_, _| col,
            1.,
        );
        disc.blit(dc, x, y);
        let small = label_font(height * 4 / 5, 700);
        SelectObject(dc, small);
        SetTextColor(dc, bg);
        let mut r = RECT {
            left: x,
            top: y,
            right: x + d,
            bottom: y + d,
        };
        DrawTextW(
            dc,
            wide(&short).as_mut_ptr(),
            -1,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        SelectObject(dc, font);
        DeleteObject(small);
    } else {
        paint(name, left, name_end, account, font);
    }
    if show_level {
        paint(level, left + name_w + gap, end, secondary, thin);
    }
    if show_model {
        let model_x = (left + name_w).min(name_end) + gap;
        paint(model, model_x, model_x + model_w + 1, primary, font);
        if !level.is_empty() {
            paint(level, model_x + model_w + space, end, secondary, thin);
        }
    }
    SelectObject(dc, old);
    DeleteObject(font);
    DeleteObject(thin);
    // Muted plus, with the same independent hit area as before.
    let pen = CreatePen(PS_SOLID, px(1).max(1), secondary);
    let previous = SelectObject(dc, pen);
    let (x, y, r) = (w - px(17), height / 2, px(5));
    MoveToEx(dc, x - r, y, null_mut());
    LineTo(dc, x + r + 1, y);
    MoveToEx(dc, x, y - r, null_mut());
    LineTo(dc, x, y + r + 1);
    SelectObject(dc, previous);
    DeleteObject(pen);
}
unsafe fn paint(h: HWND) {
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    let mut text = [0; 512];
    let count = GetWindowTextW(h, text.as_mut_ptr(), 512);
    let mut label = String::from_utf16_lossy(&text[..count.max(0) as usize]);
    // While the card is open, the chip shows what the card has chosen.
    if let Some(live) = PREVIEW.with(|p| p.borrow().clone()) {
        label = live;
    }
    let dark = GetWindowLongPtrW(h, GWLP_USERDATA) != 0;
    let time = ANIM.with(|a| a.get().0.elapsed().as_secs_f32());
    let (w, ht) = (r.right, r.bottom);
    crate::fx::present(h, [w, ht], ht as f32 / 2., 1., |dc| {
        draw_label(dc, &label, w, ht, dark, time)
    });
}
const WAVE: usize = 8;
// Not exported by windows-sys in the features this build enables.
const WM_MOUSELEAVE: u32 = 0x02A3;
thread_local! {
    /// The bar on this thread, and the card's slider while it is open (0..1, level).
    /// The card runs its loop on this same thread, so the chip repaints live.
    static BAR: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static PREVIEW: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The chip as last placed: x, y, width, height, and the room it may grow into.
    static GEOM: std::cell::Cell<[i32; 6]> = const { std::cell::Cell::new([0; 6]) };
    /// Chip waves: clock start, run until, pointer over the chip.
    static ANIM: std::cell::Cell<(Instant, Instant, bool)> =
        std::cell::Cell::new((Instant::now(), Instant::now(), false));
}
/// The open card's choice (a chip label; None: the card closed). The chip shows it at once,
/// resized like a placed chip, keeping the edge it is docked by.
pub(crate) fn preview(value: Option<String>) {
    let bar = BAR.with(|b| b.get()) as HWND;
    if bar.is_null() || PREVIEW.with(|p| *p.borrow() == value) {
        return;
    }
    let [x, y, w, h, rx, rw] = GEOM.with(|g| g.get());
    unsafe {
        let (mut nx, mut nw) = (x, w);
        if let Some(label) = &value {
            animate(bar, 2);
            nw = label_width(label, h)
                .clamp(h * 110 / 28, h * 350 / 28)
                .min(rw.max(w));
            if rx + rw == x + w {
                nx = x + w - nw;
            }
        }
        PREVIEW.with(|p| *p.borrow_mut() = value);
        if h > 0 {
            SetWindowPos(bar, null_mut(), nx, y, nw, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        paint(bar);
    }
}
/// The waves move for a few seconds after a change and while hovered, at 30 fps; the rest of the
/// time the chip is a still picture and costs nothing.
unsafe fn animate(bar: HWND, secs: u64) {
    ANIM.with(|a| {
        let (start, _, hover) = a.get();
        a.set((start, Instant::now() + Duration::from_secs(secs), hover))
    });
    SetTimer(bar, WAVE, 33, None);
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_TIMER if w == WAVE => {
            let (_, until, hover) = ANIM.with(|a| a.get());
            if !hover && Instant::now() > until {
                KillTimer(h, WAVE);
            }
            paint(h);
            0
        }
        WM_MOUSEMOVE => {
            if !ANIM.with(|a| a.get().2) {
                ANIM.with(|a| {
                    let (s, u, _) = a.get();
                    a.set((s, u, true))
                });
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                animate(h, 1);
            }
            0
        }
        WM_MOUSELEAVE => {
            ANIM.with(|a| {
                let (s, _, _) = a.get();
                a.set((s, Instant::now() + Duration::from_millis(800), false))
            });
            0
        }
        WM_LBUTTONUP => {
            let mut r = RECT::default();
            GetClientRect(h, &mut r);
            let plus = (l as u16 as i32) >= r.right - 34 * r.bottom / 30;
            PostMessageW(h, CLICK, plus as usize, 0);
            0
        }
        WM_CLOSE => {
            DestroyWindow(h);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
unsafe fn update(bar: HWND, f: &Frame) {
    let mut text = [0; 512];
    let count = GetWindowTextW(bar, text.as_mut_ptr(), 512);
    let changed = String::from_utf16_lossy(&text[..count.max(0) as usize]) != f.text;
    if changed || IsWindowVisible(bar) == 0 {
        animate(bar, if changed { 4 } else { 2 });
    }
    SetWindowLongPtrW(bar, GWLP_USERDATA, f.dark as isize);
    GEOM.with(|g| g.set([f.x, f.y, f.w, f.h, f.room.0, f.room.1]));
    SetWindowTextW(bar, wide(&f.text).as_ptr());
    SetWindowPos(
        bar,
        null_mut(),
        f.x,
        f.y,
        f.w,
        f.h,
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    raise(bar, f.host as HWND);
    paint(bar);
}
/// Put the bar just above Codex, never topmost, so the taskbar (also when it slides up) and other
/// topmost windows cover it like Codex's own chip. HWND_TOP alone is ignored for a background
/// process once Codex is the foreground window: topmost, then not, lands it on top of the
/// ordinary windows.
/// With another app in front, the bar sits right under that app's window, like part of Codex.
unsafe fn raise(bar: HWND, host: HWND) {
    let mut w = GetWindow(host, GW_HWNDPREV);
    for _ in 0..4096 {
        if w.is_null() || w == bar {
            break;
        }
        if IsWindowVisible(w) != 0 {
            break;
        }
        w = GetWindow(w, GW_HWNDPREV);
    }
    if w == bar {
        return;
    }
    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    if w.is_null() || GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 {
        SetWindowPos(bar, HWND_TOPMOST, 0, 0, 0, 0, keep);
        SetWindowPos(bar, HWND_NOTOPMOST, 0, 0, 0, 0, keep);
    } else {
        SetWindowPos(bar, w, 0, 0, 0, 0, keep);
    }
}
/// Codex's window as long as it is on screen: open, not minimized, on this virtual desktop.
unsafe fn on_screen(h: HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::*;
    let mut cloaked = 0u32;
    IsWindow(h) != 0
        && IsWindowVisible(h) != 0
        && IsIconic(h) == 0
        && (DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            4,
        ) != 0
            || cloaked == 0)
}
unsafe fn run(a: Shared) -> Result<()> {
    let u = anchor::create()?;
    let inst = GetModuleHandleW(null_mut());
    let class = wide("GptAks.AccountBar");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst,
        hCursor: LoadCursorW(null_mut(), IDC_HAND),
        lpszClassName: class.as_ptr(),
        ..Default::default()
    });
    let bar = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        inst,
        null_mut(),
    );
    ensure!(!bar.is_null(), "Account bar unavailable");
    BAR.with(|b| b.set(bar as isize));
    // Delivered on this thread's message loop; costs nothing between foreground changes.
    let hook = windows_sys::Win32::UI::Accessibility::SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND,
        EVENT_SYSTEM_FOREGROUND,
        null_mut(),
        Some(front_changed),
        0,
        0,
        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
    );
    let mut shown: Option<Frame> = None;
    let mut next = Instant::now();
    let mut cached: Option<anchor::Anchor> = None;
    let mut metadata: Option<(Chat, Instant)> = None;
    let mut owner = 0isize;
    // Codex's window rectangle when the chip was last placed.
    let mut placed = [0i32; 4];
    let mut eligible = false;
    // With no Codex window to follow the tick sleeps; the next foreground change wakes it.
    let mut asleep = false;
    SetTimer(bar, TICK, 180, None);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        if msg.message == WM_TIMER && msg.hwnd == bar && msg.wParam == TICK {
            if a.win.load(Ordering::Acquire) == 0 {
                // GPT AKS's window closed: the relay may keep running, the bar must not.
                if !hook.is_null() {
                    windows_sys::Win32::UI::Accessibility::UnhookWinEvent(hook);
                }
                DestroyWindow(bar);
                return Ok(());
            }
            // The bar stays with the last Codex window while another app is in front.
            let front = GetForegroundWindow();
            let h = if !front.is_null() && anchor::host(front) {
                front
            } else if owner != 0 && on_screen(owner as HWND) {
                owner as HWND
            } else {
                null_mut()
            };
            if h as isize != owner {
                cached = None;
                metadata = None;
                owner = h as isize;
                eligible = !h.is_null() && anchor::host(h);
                next = Instant::now();
                if shown.take().is_some() {
                    ShowWindow(bar, SW_HIDE);
                }
            }
            if h.is_null() && shown.is_none() {
                KillTimer(bar, TICK);
                asleep = true;
                continue;
            }
            if !eligible || Instant::now() < next {
                continue;
            }
            // Behind another app Codex cannot be typed in or navigated: keep the chip as it is
            // (no UI Automation reads, which can fail there and made the chip blink) until Codex
            // moves or resizes or comes back to the front.
            let mut rect = RECT::default();
            GetWindowRect(h, &mut rect);
            let place = [rect.left, rect.top, rect.right, rect.bottom];
            if GetForegroundWindow() != h
                && place == placed
                && shown.as_ref().is_some_and(|f| f.host == h as isize)
            {
                raise(bar, h);
                next = Instant::now() + Duration::from_millis(1000);
                continue;
            }
            // Retain only the editor and header handles. Re-acquire both on navigation.
            let found = (|| {
                if cached.is_none() {
                    cached = anchor::locate(&u, h).ok()
                }
                let (bounds, title) = cached.as_ref()?.read().ok()?;
                if metadata.as_ref().is_none_or(|(c, time)| {
                    c.name != title || time.elapsed() > Duration::from_secs(4)
                }) {
                    metadata = location::current().map(|c| (c, Instant::now()));
                }
                if bounds.editor.is_none() {
                    cached = None;
                }
                let (chat, _) = metadata.as_ref()?;
                layout(&a, h, bounds, title, chat.clone())
            })()
            .or_else(|| pending_frame(&u, &a, h))
            .filter(|_| on_screen(h));
            if found.is_none() {
                cached = None;
                metadata = None;
            }
            if let Some(f) = found.as_ref().filter(|_| found == shown) {
                // Codex came back on top (e.g. after the picker closed): lift the bar again.
                raise(bar, f.host as HWND);
            }
            if found.is_some() {
                placed = place;
            }
            if found != shown {
                if let Some(f) = &found {
                    update(bar, f)
                } else {
                    ShowWindow(bar, SW_HIDE);
                }
                shown = found;
            }
            next = Instant::now()
                + Duration::from_millis(if shown.is_none() {
                    1250
                } else if cached.is_none() {
                    900
                } else if GetForegroundWindow()
                    != shown.as_ref().map_or(null_mut(), |f| f.host as HWND)
                {
                    // Codex behind another app changes little: look less often.
                    1000
                } else {
                    300
                });
        } else if msg.message == FRONT && msg.hwnd == bar {
            if asleep {
                asleep = false;
                SetTimer(bar, TICK, 180, None);
            }
            if let Some(f) = shown.as_ref().filter(|f| f.host == msg.wParam as isize) {
                raise(bar, f.host as HWND);
                next = Instant::now();
            }
        } else if msg.message == CLICK && msg.hwnd == bar {
            cached = None;
            metadata = None;
            let Some(f) = shown.take() else { continue };
            let h = f.host as HWND;
            // A click while another app is in front brings Codex forward first, like its own chip.
            if GetForegroundWindow() != h {
                SetForegroundWindow(h);
            }
            if !on_screen(h) || frame(&u, &a, h).as_ref() != Some(&f) {
                ShowWindow(bar, SW_HIDE);
                continue;
            }
            let action = if msg.wParam != 0 {
                "new"
            } else if f.chat.provider == PENDING {
                "repick"
            } else if f.chat.provider == desktop::PROVIDER {
                "switch"
            } else if a.db.lock().unwrap().data.routed(&f.chat.tid) {
                "relay"
            } else {
                "official"
            };
            let req = picker::Request {
                tid: f.chat.tid,
                model: f.chat.model.clone(),
                action: action.into(),
                cwd: f.chat.cwd.clone(),
            };
            // "+" carries what is typed into the new chat.
            let draft = if msg.wParam != 0 {
                anchor::locate(&u, h)
                    .ok()
                    .and_then(|x| x.draft())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let result = picker::pick_checked(
                &a,
                req,
                Some(chooser::Placement {
                    x: f.x + f.w,
                    top: f.y,
                    bottom: f.y + f.h,
                    dpi: GetDpiForWindow(h) as i32,
                    effort: f.chat.effort.clone(),
                }),
                &draft,
                || frame(&u, &a, h).is_some_and(|v| v.chat == f.chat),
            );
            match result {
                Ok(info) => a.post(Event::Alert(info)),
                Err(e) => a.post(Event::Alert(e.to_string())),
            }
            ShowWindow(bar, SW_HIDE);
            next = Instant::now();
        } else {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}
pub fn start(a: Shared) {
    thread::spawn(move || unsafe {
        if let Err(e) = run(a.clone()) {
            a.post(Event::Alert(e.to_string()))
        }
    });
}

#[cfg(test)]
#[test]
fn label_follows_route_and_does_not_guess() -> Result<()> {
    let mut s = Store::default();
    let mut chat = Chat {
        provider: desktop::PROVIDER.into(),
        model: String::new(),
        tid: Uuid::new_v4(),
        name: "Known".into(),
        effort: "high".into(),
        cwd: String::new(),
    };
    let mut a = Profile::new("Main", "Local")?;
    a.choose(vec![Model {
        id: "astra".into(),
        levels: vec!["low".into(), "high".into()],
    }])?;
    let mut b = Profile::new("Other", "Local")?;
    b.choose(a.models.clone())?;
    chat.model = a.alias("astra");
    s.routes.insert(
        chat.tid,
        Route {
            native: chat.model.clone(),
            target: b.alias("astra"),
            effort: "low".into(),
        },
    );
    s.profiles = vec![a, b];
    assert!(valid(&chat, "Known"));
    assert!(!valid(&chat, "Different"));
    assert_eq!(selection(&s, &chat), "Other\tastra\tLight\t0");
    chat.tid = Uuid::new_v4();
    assert_eq!(selection(&s, &chat), "Main\tastra\tHigh\t100");
    chat.provider = "openai".into();
    assert_eq!(selection(&s, &chat), "Default");
    Ok(())
}

#[cfg(test)]
#[test]
fn native_flyout_is_clear() {
    use windows::Win32::Foundation::RECT;
    for dpi in [96, 120, 144, 192] {
        let px = |n: i32| n * dpi / 96;
        for pad in [16, 185, 290, 420] {
            let header = RECT {
                left: px(280),
                right: px(280 + pad * 2 + 712),
                top: px(10),
                bottom: px(60),
            };
            let editor = RECT {
                left: header.left + px(pad),
                right: header.right - px(pad),
                top: px(900),
                bottom: px(940),
            };
            for visible in [false, true] {
                let area = anchor::Area {
                    panel: None,
                    editor: visible.then_some(editor),
                    header,
                    gap: None,
                };
                let (x, y, w) = dock(&area, px(350), dpi, px(1047)).unwrap();
                assert!(x >= header.left && x + w <= header.right && y > header.bottom);
                assert!(
                    x + w <= editor.left - px(24)
                        || x >= editor.right + px(24)
                        || y + px(30) < editor.top - px(390)
                );
                if !visible && header.right - header.left < px(960) {
                    assert_eq!(y, header.bottom + px(6));
                }
            }
        }
    }
}

#[test]
fn question_and_menu_geometry() {
    use windows::Win32::Foundation::RECT;
    let header = RECT {
        left: 681,
        top: 323,
        right: 2129,
        bottom: 392,
    };
    let editor = RECT {
        left: 903,
        top: 1349,
        right: 1972,
        bottom: 1409,
    };
    let area = anchor::Area {
        editor: Some(editor),
        header,
        panel: None,
        gap: None,
    };
    let (x, y, w) = dock(&area, 214, 144, 1498).unwrap();
    assert_eq!((x, y, w), (690, 1277, 174));
    assert!(x + w + 16 < editor.left - 18);
    // Screenshot: old bar began at x=33, panel at 155, width 1104.
    let card = RECT {
        left: 812,
        top: 1006,
        right: 1916,
        bottom: 1396,
    };
    for right in [1859, 2129, 2444] {
        let header = RECT { right, ..header };
        for panel in [Some(card), None] {
            let area = anchor::Area {
                editor: None,
                header,
                panel,
                gap: None,
            };
            let (x, y, w) = dock(&area, 214, 144, 1498).unwrap();
            assert!(x + w + 16 <= card.left || x >= card.right + 16 || y + 45 + 16 <= card.top);
            if panel.is_none() {
                assert_eq!(y, 401);
            }
            if right == 2444 && panel.is_some() {
                assert_eq!(x, 1934);
            }
        }
    }
}

#[test]
fn display_labels_and_rendering() -> Result<()> {
    assert_eq!(model_name("gpt-6.3-astra"), "GPT-6.3 Astra");
    assert_eq!(model_name("gpt-6.2-sol"), "GPT-6.2 Sol");
    assert_eq!(model_name("Local/Q4"), "Local/Q4");
    assert_eq!(effort_name("low"), "Light");
    assert_eq!(effort_name("high"), "High");
    fs::create_dir_all(".phase0")?;
    let mut shots = vec![
        (
            "bar-small".to_owned(),
            "longaccount\tGPT-6.3 Astra\tHigh\t67".to_owned(),
            174,
            true,
        ),
        ("bar-default".into(), "Default".into(), 165, true),
        (
            "bar-api".into(),
            "API  Work\tGPT-6.3 Astra\t".into(),
            0,
            true,
        ),
    ];
    // Narrow composer rows: every width still shows the account and the plus.
    for w in [93, 130, 190, 260, 340] {
        for dark in [true, false] {
            let theme = if dark { "dark" } else { "light" };
            shots.push((
                format!("bar-fit-{w}-{theme}"),
                "Account\tGPT-6.3 Astra\tHigh\t67".into(),
                w,
                dark,
            ));
        }
    }
    for (i, level) in ["Light", "Medium", "High", "Extra High"].iter().enumerate() {
        for dark in [true, false] {
            let theme = if dark { "dark" } else { "light" };
            let text = format!("Account\tGPT-6.3 Astra\t{level}\t{}", i * 100 / 3);
            shots.push((format!("bar-{theme}-{i}"), text, 0, dark));
        }
    }
    for (file, text, w, dark) in shots {
        unsafe {
            let width = if w == 0 { label_width(&text, 42) } else { w };
            ui::capture_frame(&file, width, 42, |dc| {
                draw_label(dc, &text, width, 42, dark, 1.3)
            })?;
        }
    }
    assert_eq!(
        unsafe { label_width("A\tB\tC\t100", 42) },
        unsafe { label_width("A\tB\tC", 42) },
        "the level position is not drawn"
    );
    Ok(())
}

#[test]
fn sits_inside_the_composer_row() {
    use windows::Win32::Foundation::RECT;
    // Measured at 144 DPI: permissions button ends at 1156, model button starts at 1727.
    let header = RECT {
        left: 673,
        top: 323,
        right: 2301,
        bottom: 392,
    };
    let editor = RECT {
        left: 953,
        top: 1373,
        right: 2021,
        bottom: 1433,
    };
    for (gap_left, fits) in [(1156, true), (1500, true), (1580, true), (1640, false)] {
        let gap = RECT {
            left: gap_left,
            right: 1727,
            top: 1445,
            bottom: 1487,
        };
        let area = anchor::Area {
            editor: Some(editor),
            header,
            panel: None,
            gap: Some(gap),
        };
        let (x, y, w) = dock(&area, 520, 144, 1499).unwrap();
        if fits {
            assert!(
                x >= gap.left + 12 && x + w == gap.right - 12,
                "inside the gap, next to the model"
            );
            assert!(
                y >= editor.bottom && y + 45 <= 1499,
                "within the composer card"
            );
            assert!((93..=520).contains(&w), "down to initials and the plus");
        } else {
            assert!(
                x + w <= editor.left || y + 45 < editor.top,
                "too small: falls back outside"
            );
        }
    }
}

#[test]
fn bar_rises_above_codex_but_not_topmost() {
    unsafe {
        let inst = GetModuleHandleW(null_mut());
        let class = wide("GptAks.ZOrderTest");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: inst,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        });
        // Off screen, never activated: nothing shows on the user's desktop.
        let make = |ex| {
            let h = CreateWindowExW(
                ex,
                class.as_ptr(),
                null(),
                WS_POPUP,
                -32000,
                -32000,
                40,
                20,
                null_mut(),
                null_mut(),
                inst,
                null_mut(),
            );
            ShowWindow(h, SW_SHOWNOACTIVATE);
            h
        };
        let bar = make(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW);
        let host = make(0);
        let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        SetWindowPos(host, HWND_TOP, 0, 0, 0, 0, keep);
        let above = |a: HWND, b: HWND| {
            let mut w = GetWindow(b, GW_HWNDPREV);
            while !w.is_null() {
                if w == a {
                    return true;
                }
                w = GetWindow(w, GW_HWNDPREV);
            }
            false
        };
        assert!(above(host, bar), "Codex came back on top");
        raise(bar, host);
        assert!(above(bar, host), "the bar is lifted above Codex");
        let ex = GetWindowLongPtrW(bar, GWL_EXSTYLE) as u32;
        assert_eq!(
            ex & WS_EX_TOPMOST,
            0,
            "never left topmost, so the taskbar covers it"
        );
        // Another app comes in front of Codex: the bar goes under it, still above Codex.
        let other = make(0);
        SetWindowPos(other, HWND_TOP, 0, 0, 0, 0, keep);
        raise(bar, host);
        assert!(
            above(other, bar) && above(bar, host),
            "between the other app and Codex"
        );
        DestroyWindow(other);
        DestroyWindow(bar);
        DestroyWindow(host);
    }
}

/// Cost of one animated chip frame; it animates only briefly after a change or on hover.
#[test]
#[ignore = "timing"]
fn chip_frame_cost() {
    unsafe {
        let text = "Account\tGPT-6.3 Astra\tExtra High\t100";
        let (w, h) = (label_width(text, 42), 42);
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp);
        let start = Instant::now();
        for i in 0..300 {
            draw_label(dc, text, w, h, true, i as f32 * 0.033);
        }
        println!(
            "chip frame: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000. / 300.
        );
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);
    }
}

#[test]
fn open_card_choice_shows_on_the_chip_live() {
    unsafe {
        let bar = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        BAR.with(|b| b.set(bar as isize));
        // A narrow "Default" chip docked by its right edge at 900, with room up to 350.
        GEOM.with(|g| g.set([790, 500, 110, 28, 550, 350]));
        let label = "Account\tGPT-6.3 Astra\tHigh\t67".to_owned();
        preview(Some(label.clone()));
        let mut r = RECT::default();
        GetWindowRect(bar, &mut r);
        assert_eq!(PREVIEW.with(|p| p.borrow().clone()), Some(label));
        assert!(
            r.right == 900 && r.right - r.left > 110,
            "it grows leftward to fit the account"
        );
        preview(None);
        GetWindowRect(bar, &mut r);
        assert_eq!(
            (r.left, r.right),
            (790, 900),
            "closing the card puts the chip back"
        );
        assert_eq!(PREVIEW.with(|p| p.borrow().clone()), None);
        BAR.with(|b| b.set(0));
        DestroyWindow(bar);
    }
}
