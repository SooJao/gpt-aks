//! A single anchored, dismissible list. Account changes only return a route, never a thread.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use crate::fx;
use crate::location_bar::{effort_name, model_name};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*},
};

pub struct Placement {
    /// Right edge of the account button: the card opens right-aligned to it, like Codex's.
    pub x: i32,
    pub top: i32,
    pub bottom: i32,
    pub dpi: i32,
    pub effort: String,
}
struct Entry {
    name: String,
    kind: String,
    /// Shown as a tag: the plan (PRO, PLUS, ...), API or LOCAL.
    tag: String,
    /// The model and level last picked for this account; a new chat starts with them.
    preferred: usize,
    level: String,
    models: Vec<(String, String, Vec<String>)>,
}
#[derive(Clone, PartialEq, Debug)]
enum Action {
    Close,
    Disabled,
    Choose(String, String),
    Models,
    /// The card's ↺ button: back to the model's default level.
    Reset,
    Back,
}
struct Row {
    label: String,
    detail: String,
    active: bool,
    action: Action,
}
#[derive(PartialEq, Debug)]
enum Page {
    /// Codex-style card: reasoning title, model button, slider. Reasoning is set only here.
    Card,
    /// Only the accounts; the model list opens from the card's model button.
    Accounts,
    Models,
}
struct Menu {
    entries: Vec<Entry>,
    current: Option<(usize, usize)>,
    native_model: String,
    /// Tag of the official Codex login's plan.
    default_tag: String,
    /// Codex's own levels when its level is known, for the locked Default slider.
    native_levels: Vec<String>,
    effort: String,
    official: bool,
    relay: bool,
    new: bool,
    dark: bool,
    page: Page,
    rows: Vec<Row>,
    focus: Option<usize>,
    dpi: i32,
    /// List viewport height and scroll position in device pixels; `scroll` glides to `target`.
    view: i32,
    /// Window width in 96-DPI units: Codex's 255, the account list only as wide as it needs.
    width: i32,
    scroll: f32,
    target: i32,
    /// Scrollbar thumb drag: pointer offset inside the thumb.
    grab: Option<i32>,
    /// Card state: knob position in stops (animated), drag in progress, unsaved change.
    knob: f32,
    drag: bool,
    dirty: bool,
    /// The user chose the model or level here (not just an account): remembered for new chats.
    picked: bool,
    /// Open animation, 0..=1.
    shown: f32,
    /// Card animation clock (waves and surfer).
    born: Instant,
    /// Card model button: left and right edge (logical), known once drawn; pointer over it.
    button: std::cell::Cell<(i32, i32)>,
    hover: bool,
    /// Radial account menu: each slice's petal growth (0..1), where the eyes look, when it
    /// opened, and whether the window is in per-pixel alpha mode for its round shape.
    grow: Vec<f32>,
    look: (f32, f32),
    spun: Instant,
}
// Measured on Codex's own reasoning popover at 144 DPI (382 x 145 px), in 96-DPI units.
const WIDTH: i32 = 255;
const CARD_H: i32 = 97;
const TRACK: [i32; 4] = [12, 61, 243, 85];
const KNOB: i32 = 28;
const BUTTON: [i32; 2] = [9, 47];
// Codex's model list at 144 DPI: header 32, rows 28.6 (tenths here), at most 321 tall.
const HEADER: i32 = 32;
const ROW10: i32 = 286;
const LIST_MAX: i32 = 321;
// Radial account menu, 96-DPI units: window, centre, disc, outer wedges, inner petals, face,
// label radius and the name pill's top.
const RW: i32 = 252;
const RH: i32 = 290;
const CX: f32 = 126.;
const W_IN: f32 = 58.;
const W_OUT: f32 = 116.;
const P_IN: f32 = 31.;
const P_OUT: f32 = 54.;
const CORE: f32 = 26.;
const LABEL_R: f32 = 87.;
const PILL_Y: f32 = 258.;
const HIT: u32 = WM_APP + 63;
/// 0xRRGGBB to a GDI colour.
/// The box round a ring slice (radii `a`..`b`, centred on angle `mid`, half-width `half`).
fn sector_box(cx: f32, cy: f32, a: f32, b: f32, mid: f32, half: f32) -> [f32; 4] {
    let mut bx = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for i in 0..=16 {
        let ang = mid - half + 2. * half * i as f32 / 16.;
        for r in [a, b] {
            let (x, y) = (cx + r * ang.cos(), cy + r * ang.sin());
            bx = [bx[0].min(x), bx[1].min(y), bx[2].max(x), bx[3].max(y)];
        }
    }
    [bx[0] - 3., bx[1] - 3., bx[2] + 3., bx[3] + 3.]
}
fn swap(c: u32) -> u32 {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}
const DISMISS: u32 = WM_APP + 64;
/// Where a name sits across: its middle and half its width, for a label at (x, y) from the
/// wheel's centre. It keeps clear of the inner petal and of the wheel's edge.
fn label_span(x: f32, y: f32, room: f32) -> (f32, f32) {
    let across = |r: f32, y: f32| (r * r - y * y).max(0.).sqrt();
    let outer = across(W_OUT, y.abs() + 19.);
    let half = (room / 2.).min((outer - x.abs()).max(22.));
    // The name takes the upper part of the label; the short tag under it needs no room.
    let inner = across(P_OUT + 2., 0f32.clamp(y - 19., y + 5.));
    if inner > 0. && x.abs() - half < inner && outer - inner > 40. {
        let mid = (inner + outer) / 2.;
        return (mid.copysign(x), half.min((outer - inner) / 2.));
    }
    (x, half)
}
#[test]
fn wheel_names_stay_clear_of_the_petals() {
    for n in 2..=10 {
        for i in 0..n {
            let a = std::f32::consts::TAU * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
            let (x, y) = (a.cos() * (LABEL_R - 4.), a.sin() * (LABEL_R - 4.));
            let (mid, half) = label_span(x, y, 60.);
            assert!(half >= 20., "{n}/{i}: {half}");
            if n == 7 && i == 1 {
                assert_eq!(mid, x, "nothing in the way: stays in the middle");
            }
            // The name's own line, level with the wheel's middle: the tightest place.
            if y.abs() < 19. {
                assert!(mid.abs() - half >= P_OUT, "{n}/{i}: over the petal");
                assert!(mid.abs() + half <= W_OUT, "{n}/{i}: past the edge");
            }
        }
    }
}
// Not exported by windows-sys in the features this build enables.
const WM_MOUSELEAVE: u32 = 0x02A3;
impl Menu {
    fn build(s: &Store, req: &picker::Request, place: &Placement) -> Self {
        let new = req.action == "new";
        let official = req.action == "official";
        // "repick": the chip on Codex's new-chat page. It works like a relay chat whose route
        // is the waiting "+" pick: the same card, slider, model list and account list.
        let repick = req.action == "repick";
        let relay = repick || (req.action == "relay" && s.routed(&req.tid));
        let route = if repick {
            s.pending.as_ref().map(|p| &p.0)
        } else if relay {
            s.native.get(&req.tid)
        } else {
            s.routes.get(&req.tid).filter(|x| x.native == req.model)
        };
        let selected = route.map_or(&req.model, |x| &x.target);
        let profiles: Vec<_> = s.profiles.iter().filter(|x| x.ready()).collect();
        let entries: Vec<_> = profiles
            .iter()
            .map(|p| Entry {
                name: p.name.clone(),
                preferred: p.models.iter().position(|m| m.id == p.model).unwrap_or(0),
                level: p.effort.clone(),
                kind: match p.kind.as_str() {
                    "Plan" => "Plan",
                    "API" => "API",
                    _ => "Local",
                }
                .into(),
                tag: match p.kind.as_str() {
                    "Plan" => plan_tag(
                        &auth::plan_type(&p.token)
                            .or_else(|| auth::plan_type(&p.identity))
                            .unwrap_or_default(),
                    ),
                    "API" => "API".into(),
                    _ => "LOCAL".into(),
                },
                models: p
                    .models
                    .iter()
                    .map(|m| (m.id.clone(), p.alias(&m.id), m.levels.clone()))
                    .collect(),
            })
            .collect();
        let current = if new || official {
            None
        } else {
            entries.iter().enumerate().find_map(|(i, e)| {
                e.models
                    .iter()
                    .position(|x| x.1 == *selected)
                    .map(|j| (i, j))
            })
        };
        let effort = if new {
            String::new()
        } else {
            route.map_or(&place.effort, |r| &r.effort).clone()
        };
        let mut menu = Self {
            entries,
            current,
            native_model: req.model.clone(),
            default_tag: plan_tag(&s.default_plan),
            native_levels: vec![],
            effort,
            official,
            relay,
            new,
            dark: s.chat_dark,
            page: Page::Accounts,
            rows: vec![],
            focus: None,
            dpi: place.dpi,
            view: 0,
            width: WIDTH,
            scroll: 0.,
            target: 0,
            grab: None,
            knob: 0.,
            drag: false,
            dirty: false,
            picked: false,
            shown: 0.,
            button: Default::default(),
            hover: false,
            born: Instant::now(),
            grow: vec![],
            look: (0., 0.),
            spun: Instant::now(),
        };
        if auth::CODEX_LEVELS.contains(&menu.effort.as_str()) {
            menu.native_levels = auth::CODEX_LEVELS.map(String::from).to_vec();
        }
        if menu.card_ok() {
            menu.page = Page::Card;
            menu.knob = menu.stop() as f32;
        }
        menu.populate();
        menu
    }
    fn populate(&mut self) {
        self.target = 0;
        self.focus = None;
        self.hover = false;
        self.rows.clear();
        let selected = self.current.map(|(i, j)| &self.entries[i].models[j]);
        // OpenAI models list their own levels (as Codex shows them); only local models get Auto.
        let fit = |levels: &[String], openai: bool, effort: &str| -> String {
            if levels.iter().any(|l| l == effort) || (effort.is_empty() && !openai) {
                effort.into()
            } else if !openai {
                String::new()
            } else if levels.iter().any(|l| l == "medium") {
                "medium".into()
            } else {
                levels.first().cloned().unwrap_or_default()
            }
        };
        let current_openai = self
            .current
            .is_some_and(|(i, _)| self.entries[i].kind != "Local");
        let mut add = |label: &str, detail: &str, active: bool, action: Action| {
            self.rows.push(Row {
                label: label.into(),
                detail: detail.into(),
                active,
                action,
            })
        };
        match self.page {
            Page::Card => {}
            Page::Accounts => {
                if self.new {
                    // A normal Codex chat on its own login.
                    let tag = self.default_tag.clone();
                    add(
                        "Default",
                        &tag,
                        false,
                        Action::Choose(String::new(), String::new()),
                    );
                } else {
                    let tag = self.default_tag.clone();
                    add(
                        "Default",
                        &tag,
                        self.official || (self.relay && self.current.is_none()),
                        if self.relay {
                            Action::Choose(String::new(), String::new())
                        } else if self.official {
                            Action::Close
                        } else {
                            Action::Disabled
                        },
                    );
                }
                for (i, e) in self.entries.iter().enumerate() {
                    let active = self.current.is_some_and(|(a, _)| a == i);
                    let model = e
                        .models
                        .iter()
                        .find(|m| {
                            selected.map_or(self.relay && self.native_model == m.0, |s| s.0 == m.0)
                        })
                        .unwrap_or(&e.models[e.preferred]);
                    let level = if self.new { &e.level } else { &self.effort };
                    let effort = fit(&model.2, e.kind != "Local", level);
                    let action = if self.official {
                        Action::Disabled
                    } else {
                        Action::Choose(model.1.clone(), effort)
                    };
                    add(&e.name, &e.tag, active, action);
                }
            }
            Page::Models => {
                if let Some((i, j)) = self.current {
                    for (k, m) in self.entries[i].models.iter().enumerate() {
                        let level = fit(&m.2, current_openai, &self.effort);
                        add(
                            &model_name(&m.0),
                            "",
                            k == j,
                            Action::Choose(m.1.clone(), level),
                        );
                    }
                }
            }
        }
        self.grow = vec![0.; self.rows.len()];
        self.spun = Instant::now();
        self.width = self.fit_width();
        self.fit_view(self.px(LIST_MAX));
    }
    /// Account list: name, tag and check with Codex's padding, between 190 and 255 wide.
    fn fit_width(&self) -> i32 {
        if self.page == Page::Accounts {
            return RW;
        }
        if self.page != Page::Accounts {
            return WIDTH;
        }
        unsafe {
            let dc = GetDC(null_mut());
            let measure = |f: HFONT, v: &str| {
                let o = SelectObject(dc, f);
                let mut sz = SIZE::default();
                let data = wide(v);
                GetTextExtentPoint32W(dc, data.as_ptr(), data.len() as i32 - 1, &mut sz);
                SelectObject(dc, o);
                sz.cx
            };
            let (name_f, tag_f) = (
                font(self.px(13), 600, "Segoe UI"),
                font(self.px(10), 600, "Segoe UI"),
            );
            let name = self
                .rows
                .iter()
                .map(|r| measure(name_f, &r.label))
                .max()
                .unwrap_or(0);
            let tag = self
                .rows
                .iter()
                .filter(|r| !r.detail.is_empty())
                .map(|r| measure(tag_f, &r.detail) + self.px(12))
                .max()
                .unwrap_or(0);
            let head = measure(name_f, "Select account") + self.px(26);
            DeleteObject(name_f);
            DeleteObject(tag_f);
            ReleaseDC(null_mut(), dc);
            let need = (self.px(13) + name + self.px(16) + tag + self.px(36)).max(head);
            (need * 96 / self.dpi).clamp(190, WIDTH)
        }
    }
    fn px(&self, n: i32) -> i32 {
        n * self.dpi / 96
    }
    fn row_h(&self) -> i32 {
        (self.dpi * ROW10 + 480) / 960
    }
    fn head_h(&self) -> i32 {
        self.px(HEADER)
    }
    fn foot_h(&self) -> i32 {
        self.px(6)
    }
    fn content(&self) -> i32 {
        self.rows.len() as i32 * self.row_h()
    }
    fn max_scroll(&self) -> i32 {
        (self.content() - self.view).max(0)
    }
    fn height(&self) -> i32 {
        if self.page == Page::Card {
            return self.px(CARD_H);
        }
        if self.page == Page::Accounts {
            return self.px(RH);
        }
        self.head_h() + self.view + self.foot_h()
    }
    /// Size the list to `room` (whole window, device pixels) and bring the ticked row into view.
    fn fit_view(&mut self, room: i32) {
        let fixed = self.head_h() + self.foot_h();
        self.view = self.content().min((room - fixed).max(self.row_h()));
        self.target = self.target.clamp(0, self.max_scroll());
        if let Some(i) = self.rows.iter().position(|r| r.active) {
            self.show_row(i)
        }
        self.scroll = self.target as f32;
    }
    fn show_row(&mut self, i: usize) {
        let (top, h) = (i as i32 * self.row_h(), self.row_h());
        if top < self.target {
            self.target = top
        } else if top + h > self.target + self.view {
            self.target = top + h - self.view
        }
        self.target = self.target.clamp(0, self.max_scroll());
    }
    fn scroll_by(&mut self, d: i32) {
        self.target = (self.target + d).clamp(0, self.max_scroll());
    }
    /// The scrollbar column, when the list scrolls.
    fn on_bar(&self, x: i32) -> bool {
        self.page != Page::Accounts && self.max_scroll() > 0 && x >= self.px(self.width - 13)
    }
    /// Scrollbar in device pixels: track top and bottom (between the arrows), thumb top and length.
    fn bar(&self) -> (i32, i32, i32, i32) {
        let (t0, t1) = (self.px(16), self.head_h() + self.view - self.px(10));
        let span = (t1 - t0).max(1);
        let len = (span * self.view / self.content().max(1)).clamp(self.px(20).min(span), span);
        let max = self.max_scroll().max(1) as f32;
        let pos = t0 + ((span - len) as f32 * self.scroll / max).round() as i32;
        (t0, t1, pos, len)
    }
    /// The card needs a chat whose answer GPT AKS can route: not the new-chat list.
    fn card_ok(&self) -> bool {
        !self.new && (self.current.is_some() || self.official || self.relay)
    }
    fn levels(&self) -> &[String] {
        self.current
            .map_or(&[][..], |(i, j)| &self.entries[i].models[j].2)
    }
    /// What the slider shows: the chosen model's levels, or on Default Codex's own level,
    /// shown but locked (it is changed with Codex's own button).
    fn shown(&self) -> &[String] {
        if self.locked() {
            &self.native_levels
        } else {
            self.levels()
        }
    }
    fn locked(&self) -> bool {
        self.current.is_none() && !self.new
    }
    fn stop(&self) -> usize {
        self.shown()
            .iter()
            .position(|l| *l == self.effort)
            .unwrap_or(0)
    }
    /// 0 at the lowest level, 1 at the highest, following the knob as it moves.
    fn mood(&self) -> f32 {
        (self.knob / (self.shown().len().max(2) as f32 - 1.)).clamp(0., 1.)
    }
    fn knob_x(&self) -> f32 {
        let n = self.shown().len().max(2) as f32 - 1.;
        let (a, b) = ((TRACK[0] + KNOB / 2) as f32, (TRACK[2] - KNOB / 2) as f32);
        a + (b - a) * self.knob / n
    }
    fn stop_x(&self, i: f32) -> i32 {
        let n = self.shown().len().max(2) as f32 - 1.;
        let (a, b) = (TRACK[0] + KNOB / 2, TRACK[2] - KNOB / 2);
        a + ((b - a) as f32 * i / n).round() as i32
    }
    fn set_stop(&mut self, i: usize) {
        if let Some(level) = self.levels().get(i).cloned()
            && level != self.effort
        {
            self.effort = level;
            self.dirty = true;
            self.picked = true;
        }
    }
    /// Stop nearest to a logical x on the track.
    fn stop_at(&self, x: i32) -> usize {
        let n = self.levels().len();
        (0..n)
            .min_by_key(|&i| (self.stop_x(i as f32) - x).abs())
            .unwrap_or(0)
    }
    /// Reset: Codex's default level for the model (medium), else the first listed.
    fn reset(&mut self) {
        let levels = self.levels();
        let level = if levels.iter().any(|l| l == "medium") {
            "medium".to_owned()
        } else {
            levels.first().cloned().unwrap_or_default()
        };
        if let Some(i) = self.levels().iter().position(|l| *l == level) {
            self.set_stop(i)
        }
    }
    /// A pick from a list: on the card it becomes the pending selection.
    fn pick(&mut self, target: &str, level: &str) -> bool {
        let Some(found) = self
            .entries
            .iter()
            .enumerate()
            .find_map(|(i, e)| e.models.iter().position(|m| m.1 == target).map(|j| (i, j)))
        else {
            return false;
        };
        self.dirty |= self.current != Some(found) || self.effort != level;
        self.picked = self.page == Page::Models;
        self.current = Some(found);
        self.effort = level.into();
        self.knob = self.stop() as f32;
        self.page = Page::Card;
        true
    }
    /// The chip label for what the card shows now (as `location_bar::selection` writes it),
    /// so a picked account and every slider move show under the card at once.
    fn chip(&self) -> Option<String> {
        let (i, j) = self.current?;
        let e = &self.entries[i];
        let (id, _, levels) = &e.models[j];
        let name = format!(
            "{}{}\t{}\t",
            if e.kind == "API" { "API  " } else { "" },
            e.name,
            location_bar::model_name(id)
        );
        if levels.is_empty() {
            return Some(name);
        }
        let pct = (self.mood() * 100.).round();
        Some(format!(
            "{name}{}\t{pct}",
            location_bar::effort_name(&self.effort)
        ))
    }
    fn result(&self) -> Option<(String, String)> {
        let (i, j) = self.current.filter(|_| self.dirty)?;
        Some((self.entries[i].models[j].1.clone(), self.effort.clone()))
    }
    /// Card hit test in logical units.
    fn card_hit(&self, x: i32, y: i32) -> Option<Action> {
        if y < 40 && x < 36 {
            return Some(Action::Back);
        }
        if y < 40 && x > WIDTH - 36 && !self.levels().is_empty() {
            return Some(Action::Reset);
        }
        // Like Codex, the model button opens the model list; on Default it opens the accounts.
        // Default's model and level are Codex's own: shown, not changed here.
        (self.on_button(x, y) && !self.locked()).then_some(Action::Models)
    }
    fn on_button(&self, x: i32, y: i32) -> bool {
        let (l, r) = self.button.get();
        (BUTTON[0]..=BUTTON[1]).contains(&y) && (l..=r).contains(&x)
    }
    /// List row under a device-pixel point.
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if self.page == Page::Accounts {
            return self.slice_at(x, y);
        }
        let top = self.head_h();
        if y < top || y >= top + self.view || self.on_bar(x) {
            return None;
        }
        let i = ((y - top + self.scroll.round() as i32) / self.row_h()) as usize;
        self.rows.get(i).map(|_| i)
    }
    fn move_focus(&mut self, back: bool) {
        let n = self.rows.len();
        let mut i = self
            .focus
            .unwrap_or(if back { 0 } else { n.saturating_sub(1) });
        for _ in 0..n {
            i = if back { (i + n - 1) % n } else { (i + 1) % n };
            if self.rows[i].action != Action::Disabled {
                self.focus = Some(i);
                self.show_row(i);
                break;
            }
        }
    }
    /// Angle (radians, 0 = right, clockwise) at the middle of slice `i`; slice 0 is at the top.
    fn slice_mid(&self, i: usize) -> f32 {
        let n = self.rows.len().max(1) as f32;
        -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n
    }
    /// The slice under a device-pixel point; None in the middle (the face) or outside.
    fn slice_at(&self, x: i32, y: i32) -> Option<usize> {
        let k = self.dpi as f32 / 96.;
        let (dx, dy) = (x as f32 / k - CX, y as f32 / k - CX);
        let r = dx.hypot(dy);
        if !(P_IN - 2. ..=W_OUT + 2.).contains(&r) || self.rows.is_empty() {
            return None;
        }
        let n = self.rows.len() as f32;
        let a = dy.atan2(dx) + std::f32::consts::FRAC_PI_2 + std::f32::consts::PI / n;
        let i = (a.rem_euclid(std::f32::consts::TAU) / (std::f32::consts::TAU / n)) as usize;
        Some(i.min(self.rows.len() - 1))
    }
    fn on_face(&self, x: i32, y: i32) -> bool {
        let k = self.dpi as f32 / 96.;
        (x as f32 / k - CX).hypot(y as f32 / k - CX) < P_IN - 2.
    }
    /// The radial account menu as a premultiplied bitmap (device pixels) in a memory DC.
    /// Returns (dc, bitmap, previous object); the caller blends it and frees them.
    unsafe fn radial(&self) -> (HDC, HBITMAP, HGDIOBJ) {
        let k = self.dpi as f32 / 96.;
        let (w, h) = (self.px(RW), self.px(RH));
        let mut c = fx::Canvas::new(w, h);
        let dark = self.dark;
        // Night: a dark disc with light petals; day: the same shape inverted.
        let (disc, edge, wedge, petal, fill, hot_ink, ink, sub, face) = if dark {
            (
                0x121214, 0x2c2c30, 0x222226, 0xe7e7ea, 0xf4f4f6, 0x111113, 0xf5f5f7, 0x9a9aa2,
                0x0a0a0b,
            )
        } else {
            (
                0xffffff, 0xdcdce0, 0xf0f0f3, 0x1e1e21, 0x1e1e21, 0xffffff, 0x18181b, 0x77777f,
                0x1e1e21,
            )
        };
        let accent = if dark { 0x75c7fa } else { 0x0677d9 };
        let (cx, cy) = (CX * k, CX * k);
        let t = self.spun.elapsed().as_secs_f32();
        let open = fx::spring(t / 0.26);
        let n = self.rows.len().max(1);
        let half = std::f32::consts::PI / n as f32;
        let gap = |r: f32| (2.2 * k / r).min(half * 0.4);
        // Each shape is painted only over its own box (a frame stays a few milliseconds).
        let around = |x: f32, y: f32, r: f32| [x - r, y - r, x + r, y + r];
        // Nothing to see behind the slices, but the gaps still belong to the menu: at 1/255 the
        // pointer does not fall through them.
        let dr = W_OUT * k;
        c.paint(
            around(cx, cy, dr),
            |x, y| fx::circle(x, y, cx, cy, dr),
            |_, _| 0,
            0.005,
        );
        let mut labels = vec![];
        for i in 0..self.rows.len() {
            // Slices pop out one after another as the menu opens.
            let s = fx::spring((t - 0.075 * i as f32 / n.saturating_sub(1).max(1) as f32) / 0.22);
            if s <= 0.01 {
                continue;
            }
            let mid = self.slice_mid(i);
            let g = self.grow.get(i).copied().unwrap_or(0.);
            let row = &self.rows[i];
            let off = row.action == Action::Disabled;
            let (win, wout) = (W_IN * k * s, W_OUT * k * s);
            let (pin, pout) = (
                P_IN * k * s,
                (P_OUT + (W_OUT - P_OUT) * fx::ease(g)) * k * s,
            );
            let wd = |x: f32, y: f32| {
                fx::sector(
                    x,
                    y,
                    cx,
                    cy,
                    win,
                    wout,
                    mid,
                    half - gap(win.max(1.)),
                    9. * k,
                )
            };
            let pd = |x: f32, y: f32| {
                fx::sector(
                    x,
                    y,
                    cx,
                    cy,
                    pin,
                    pout,
                    mid,
                    half - gap(pin.max(1.)),
                    7. * k,
                )
            };
            let wb = sector_box(cx, cy, win, wout, mid, half);
            c.glow(wb, wd, 0x000000, 5. * k, 0.16, |_, _| 1.);
            c.paint(wb, wd, |_, _| wedge, 1.);
            c.paint(wb, |x, y| wd(x, y).abs() - 0.5 * k, |_, _| edge, 1.);
            let pc = if row.active {
                fx::mix(petal, accent, 0.55)
            } else {
                fx::mix(petal, fill, g)
            };
            c.paint(
                sector_box(cx, cy, pin, pout, mid, half),
                pd,
                |_, _| pc,
                if off { 0.35 } else { 1. },
            );

            labels.push((i, mid, s, g));
        }
        // The face: two eyes that look toward the slice under the pointer.
        let fr = CORE * k * open;
        c.paint(
            around(cx, cy, fr + 2.),
            |x, y| fx::circle(x, y, cx, cy, fr),
            |_, _| face,
            1.,
        );
        if open > 0.6 {
            for side in [-1., 1.] {
                let (ex, ey) = (cx + side * 7.5 * k, cy - 1. * k);
                let eye = |x: f32, y: f32| {
                    let (dx, dy) = ((x - ex) / (5.2 * k), (y - ey) / (6.6 * k));
                    (dx.hypot(dy) - 1.) * 5.2 * k
                };
                c.paint(around(ex, ey, 8. * k), eye, |_, _| 0xffffff, 1.);
                let (px, py) = (ex + self.look.0 * 2.6 * k, ey + self.look.1 * 3.4 * k);
                c.paint(
                    around(px, py, 4. * k),
                    |x, y| fx::circle(x, y, px, py, 2.6 * k),
                    |_, _| 0x111113,
                    1.,
                );
                c.paint(
                    around(px, py, 4. * k),
                    |x, y| fx::circle(x, y, px + 0.9 * k, py - 1. * k, 0.8 * k),
                    |_, _| 0xffffff,
                    0.9,
                );
            }
        }
        // Label pill under the disc: the slice under the pointer, else the chosen one.
        let shown = self
            .focus
            .or_else(|| self.rows.iter().position(|r| r.active));
        let pill = shown.map(|i| {
            let r = &self.rows[i];
            if r.detail.is_empty() {
                r.label.clone()
            } else {
                format!("{}  ·  {}", r.label, r.detail)
            }
        });
        let pill = pill.unwrap_or_else(|| "Select account".into());
        let pf = font(self.px(12), 600, "Segoe UI");
        let mem = CreateCompatibleDC(null_mut());
        let tw = {
            let o = SelectObject(mem, pf);
            let mut sz = SIZE::default();
            let d = wide(&pill);
            GetTextExtentPoint32W(mem, d.as_ptr(), d.len() as i32 - 1, &mut sz);
            SelectObject(mem, o);
            sz.cx.min(self.px(RW - 20))
        };
        let (pw, ph) = (tw as f32 + 28. * k, 26. * k);
        let (px0, py0) = ((w as f32 - pw) / 2., PILL_Y * k);
        if open > 0.3 {
            let pd = |x: f32, y: f32| fx::rrect(x, y, px0, py0, pw, ph, ph / 2.);
            let pb = [px0 - 2., py0 - 2., px0 + pw + 2., py0 + ph + 2.];
            c.glow(pb, pd, 0x000000, 6. * k, 0.18, |_, _| 1.);
            c.paint(pb, pd, |_, _| disc, 1.);
            c.paint(pb, |x, y| pd(x, y).abs() - 0.5 * k, |_, _| edge, 1.);
        }
        // To a DIB, then text on top (GDI clears alpha under text, so it is restored after).
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old = SelectObject(mem, bmp);
        if bmp.is_null() {
            DeleteObject(pf);
            return (mem, bmp, old);
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
        c.write(px);
        let alpha: Vec<u8> = px.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
        SetBkMode(mem, TRANSPARENT as i32);
        let put = |text: &str, f: HFONT, colour: u32, r: [i32; 4]| {
            let o = SelectObject(mem, f);
            SetTextColor(mem, swap(colour));
            let mut rc = RECT {
                left: r[0],
                top: r[1],
                right: r[2],
                bottom: r[3],
            };
            DrawTextW(
                mem,
                wide(text).as_mut_ptr(),
                -1,
                &mut rc,
                DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(mem, o);
        };
        if open > 0.3 {
            put(
                &pill,
                pf,
                ink,
                [px0 as i32, py0 as i32, (px0 + pw) as i32, (py0 + ph) as i32],
            );
        }
        DeleteObject(pf);
        // Names inside the outer wedges, sized to the room each slice has.
        let room = if n == 1 {
            104.
        } else {
            (2. * LABEL_R * half.min(std::f32::consts::FRAC_PI_2).sin() - 14.).clamp(30., 104.)
        };
        let size = if room < 52. { 10 } else { 11 };
        let (nf, tf) = (
            font(self.px(size), 700, "Segoe UI"),
            font(self.px(size - 2), 600, "Segoe UI"),
        );
        for (i, mid, s, g) in labels {
            if s < 0.85 {
                continue;
            }
            let row = &self.rows[i];
            let (lx, ly) = (
                cx + mid.cos() * (LABEL_R - 4.) * k,
                cy + mid.sin() * (LABEL_R - 4.) * k,
            );
            let (mx, half_w) = label_span((lx - cx) / k, (ly - cy) / k, room);
            let (lx, half_w) = (cx + mx * k, half_w * k);
            let colour = if g > 0.5 { hot_ink } else { ink };
            let soft = if g > 0.5 { hot_ink } else { sub };
            let (x0, x1) = ((lx - half_w) as i32, (lx + half_w) as i32);
            // A long name wraps onto a second line (then ends in "…") instead of running out.
            let o = SelectObject(mem, nf);
            let flags = DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX;
            let mut m = RECT {
                left: x0,
                top: 0,
                right: x1,
                bottom: 0,
            };
            DrawTextW(
                mem,
                wide(&row.label).as_mut_ptr(),
                -1,
                &mut m,
                flags | DT_CALCRECT,
            );
            let line = self.px(size + 4);
            let name_h = (m.bottom - m.top).clamp(line, 2 * line);
            let tag_h = if row.detail.is_empty() {
                0
            } else {
                self.px(13)
            };
            let top = ly as i32 - (name_h + tag_h) / 2;
            SetTextColor(mem, swap(colour));
            let mut rc = RECT {
                left: x0,
                top,
                right: x1,
                bottom: top + name_h,
            };
            DrawTextW(mem, wide(&row.label).as_mut_ptr(), -1, &mut rc, flags);
            SelectObject(mem, o);
            if tag_h > 0 {
                put(
                    &row.detail,
                    tf,
                    soft,
                    [x0, top + name_h, x1, top + name_h + tag_h],
                );
            }
        }
        DeleteObject(nf);
        DeleteObject(tf);
        GdiFlush();
        // Text sits only on opaque shapes: put their alpha back.
        for (p, a) in px.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
            p[3] = a;
        }
        (mem, bmp, old)
    }
    /// Shows the radial menu on its per-pixel-alpha window.
    unsafe fn present(&self, h: HWND) {
        let (mem, bmp, old) = self.radial();
        let mut r = RECT::default();
        GetWindowRect(h, &mut r);
        let size = SIZE {
            cx: self.px(RW),
            cy: self.px(RH),
        };
        let at = POINT {
            x: r.left,
            y: r.top,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (self.shown.clamp(0., 1.) * 255.) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(h, null_mut(), &at, &size, mem, &src, 0, &blend, ULW_ALPHA);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
    /// Redraw: every page is a picture with its own alpha, so its edges are smooth.
    unsafe fn refresh(&self, h: HWND) {
        if self.page == Page::Accounts {
            return self.present(h);
        }
        let size = [self.px(self.width), self.height()];
        fx::present(h, size, self.px(16) as f32, self.shown, |dc| {
            self.render(dc)
        });
    }
    unsafe fn render(&self, target: HDC) {
        if self.page == Page::Card {
            return self.render_card(target);
        }
        if self.page == Page::Accounts {
            // Captures: the radial menu over Codex's own background.
            let (mem, bmp, old) = self.radial();
            let (w, h) = (self.px(RW), self.px(RH));
            let r = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            SetDCBrushColor(target, swap(if self.dark { 0x181818 } else { 0xf4f4f4 }));
            FillRect(target, &r, GetStockObject(DC_BRUSH));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(target, 0, 0, w, h, mem, 0, 0, w, h, blend);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            return;
        }
        let (w, h) = (self.px(self.width), self.height());
        // Colours read from Codex's model list (dark); light follows Codex's light surfaces.
        let (bg, edge, ink, head, dim, hover, check, thumb) = if self.dark {
            (
                0x2b2a2a, 0x4c4b4b, 0xfafafa, 0x969494, 0x7a7a7a, 0x3c3b3b, 0x75c7fa, 0x6c6b6b,
            )
        } else {
            (
                0xffffff, 0xdedede, 0x0d0d0d, 0x8f8f8f, 0xa0a0a0, 0xf0f0f0, 0x0069b4, 0xc1c1c1,
            )
        };
        let (top, row, view) = (self.head_h(), self.row_h(), self.view);
        let off = self.scroll.round() as i32;
        let rows = (off / row) as usize..self.rows.len();
        let visible = rows.take_while(|i| *i as i32 * row - off < view);
        let bars = self.max_scroll() > 0;
        // Shapes drawn 2x and scaled down so the rounded hover and border stay smooth.
        const S: i32 = 2;
        let dc = CreateCompatibleDC(target);
        let bmp = CreateCompatibleBitmap(target, w, h);
        let old = SelectObject(dc, bmp);
        let big = CreateCompatibleDC(target);
        let bbmp = CreateCompatibleBitmap(target, w * S, h * S);
        let bold = SelectObject(big, bbmp);
        let shape = |b: [i32; 4], fill: u32, pen: u32, rad: i32| {
            let br = CreateSolidBrush(fill);
            let pn = CreatePen(PS_SOLID, S, pen);
            let (op, ob) = (SelectObject(big, pn), SelectObject(big, br));
            RoundRect(
                big,
                b[0] * S,
                b[1] * S,
                b[2] * S,
                b[3] * S,
                rad * S,
                rad * S,
            );
            SelectObject(big, op);
            SelectObject(big, ob);
            DeleteObject(pn);
            DeleteObject(br);
        };
        let font = |size: i32, weight: i32, face: &str| {
            CreateFontW(
                -self.px(size),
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
                wide(face).as_ptr(),
            )
        };
        let (text_f, bold_f, icon_f) = (
            font(13, 400, "Segoe UI"),
            font(13, 600, "Segoe UI"),
            font(15, 400, ui::icon_face()),
        );
        shape([0, 0, w, h], bg, bg, 0);
        shape([0, 0, w - 1, h - 1], bg, edge, self.px(32));
        // The chosen row: a soft lift, an amber bar at its left and an amber name; hover is Codex's grey.
        let (pick, pick_hover, accent) = if self.dark {
            (0x383637, 0x42403f, 0x75c7fa)
        } else {
            (0xf4f3f3, 0xebe9e8, 0x0677d9)
        };
        let right = self.px(if bars {
            self.width - 14
        } else {
            self.width - 5
        });
        let tag_f = font(10, 600, "Segoe UI");
        let pills = |i: usize, y: i32| -> Option<[i32; 4]> {
            let tag = &self.rows[i].detail;
            (!tag.is_empty()).then(|| {
                let o = SelectObject(dc, tag_f);
                let mut sz = SIZE::default();
                let data = wide(tag);
                GetTextExtentPoint32W(dc, data.as_ptr(), data.len() as i32 - 1, &mut sz);
                SelectObject(dc, o);
                let (r, half) = (self.px(self.width - 36), self.px(17) / 2);
                [
                    r - sz.cx - self.px(12),
                    y + row / 2 - half,
                    r,
                    y + row / 2 + half,
                ]
            })
        };
        IntersectClipRect(big, 0, top * S, w * S, (top + view) * S);
        for i in visible.clone() {
            let y = top + i as i32 * row - off;
            let r = &self.rows[i];
            let focused = self.focus == Some(i) && r.action != Action::Disabled;
            let fill = match (r.active, focused) {
                (true, true) => Some(pick_hover),
                (true, false) => Some(pick),
                (false, true) => Some(hover),
                _ => None,
            };
            if let Some(c) = fill {
                // A little air between rows, so a chosen and a hovered row never touch.
                let gap = self.px(2);
                shape(
                    [self.px(5), y + gap, right, y + row - gap],
                    c,
                    c,
                    self.px(20),
                );
            }
            if r.active {
                let (a, b) = (self.px(8), self.px(11));
                shape(
                    [a, y + self.px(8), b, y + row - self.px(8)],
                    accent,
                    accent,
                    b - a,
                );
            }
            if let Some(b) = pills(i, y) {
                let (c, _) = tag_colours(&r.detail, self.dark);
                shape(b, c, c, b[3] - b[1]);
            }
        }
        SelectClipRgn(big, null_mut());
        if bars {
            let (t0, t1, pos, len) = self.bar();
            let (l, r) = (w - self.px(9), w - self.px(3));
            shape([l, pos, r, pos + len], thumb, thumb, 0);
            // Chromium's small arrows at both ends of the track.
            let mid = (l + r) / 2;
            let (a, b) = (self.px(3), self.px(2));
            for (tip, base) in [
                (t0 - self.px(7), t0 - self.px(7) + b * 2),
                (t1 + self.px(7), t1 + self.px(7) - b * 2),
            ] {
                let pts = [
                    POINT {
                        x: mid * S,
                        y: tip * S,
                    },
                    POINT {
                        x: (mid + a) * S,
                        y: base * S,
                    },
                    POINT {
                        x: (mid - a) * S,
                        y: base * S,
                    },
                ];
                let br = CreateSolidBrush(thumb);
                let pn = CreatePen(PS_SOLID, 1, thumb);
                let (op, ob) = (SelectObject(big, pn), SelectObject(big, br));
                Polygon(big, pts.as_ptr(), 3);
                SelectObject(big, op);
                SelectObject(big, ob);
                DeleteObject(pn);
                DeleteObject(br);
            }
        }
        SetStretchBltMode(dc, HALFTONE);
        StretchBlt(dc, 0, 0, w, h, big, 0, 0, w * S, h * S, SRCCOPY);
        SelectObject(big, bold);
        DeleteObject(bbmp);
        DeleteDC(big);
        SetBkMode(dc, TRANSPARENT as i32);
        let old_f = SelectObject(dc, text_f);
        let put = |v: &str, f: HFONT, col: u32, b: [i32; 4], flags: u32| {
            SelectObject(dc, f);
            SetTextColor(dc, col);
            let mut r = RECT {
                left: b[0],
                top: b[1],
                right: b[2],
                bottom: b[3],
            };
            DrawTextW(
                dc,
                wide(v).as_mut_ptr(),
                -1,
                &mut r,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | flags,
            );
        };
        let header = match self.page {
            Page::Models => "Select model",
            _ => "Select account",
        };
        put(
            header,
            text_f,
            head,
            [self.px(13), 0, w - self.px(13), top],
            DT_LEFT,
        );
        IntersectClipRect(dc, 0, top, w, top + view);
        for i in visible {
            let r = &self.rows[i];
            let y = top + i as i32 * row - off;
            let col = |c| if r.action == Action::Disabled { dim } else { c };
            let pill = pills(i, y);
            let end = pill.map_or(self.px(self.width - 32), |b| b[0] - self.px(8));
            let (face, name) = if r.active {
                (bold_f, accent)
            } else {
                (text_f, col(ink))
            };
            put(
                &r.label,
                face,
                name,
                [self.px(13), y, end, y + row],
                DT_LEFT,
            );
            if let Some(b) = pill {
                let (_, c) = tag_colours(&r.detail, self.dark);
                put(&r.detail, tag_f, col(c), b, DT_CENTER);
            }
            if r.active {
                let b = [
                    self.px(self.width - 30),
                    y,
                    self.px(self.width - 12),
                    y + row,
                ];
                put("\u{E73E}", icon_f, check, b, DT_CENTER | DT_NOCLIP);
            }
        }
        SelectClipRgn(dc, null_mut());
        SelectObject(dc, old_f);
        for f in [text_f, bold_f, tag_f, icon_f] {
            DeleteObject(f);
        }
        BitBlt(target, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
    }
}

impl Menu {
    unsafe fn render_card(&self, target: HDC) {
        let (w, h) = (self.px(WIDTH), self.px(CARD_H));
        let (bg, edge, title, sub, track, dot, icon, lit) = if self.dark {
            (
                0x2b2a2a, 0x4c4b4b, 0x75c7fa, 0xadacac, 0x444242, 0x8e8c8c, 0xa2a0a0, 0x3c3b3b,
            )
        } else {
            (
                0xffffff, 0xdedede, 0x0069b4, 0x5d5d5d, 0xececec, 0xa0a0a0, 0x777777, 0xf0f0f0,
            )
        };
        // Shapes are drawn 3x and scaled down, so the circles and pill are smooth like Codex's.
        const S: i32 = 3;
        let dc = CreateCompatibleDC(target);
        let bmp = CreateCompatibleBitmap(target, w, h);
        let old = SelectObject(dc, bmp);
        let big = CreateCompatibleDC(target);
        let bbmp = CreateCompatibleBitmap(target, w * S, h * S);
        let bold = SelectObject(big, bbmp);
        let q = |v: i32| self.px(v) * S;
        let shape = |b: [i32; 4], fill: u32, pen: u32, rad: i32, round: bool| {
            let br = CreateSolidBrush(fill);
            let pn = CreatePen(PS_SOLID, S, pen);
            let (op, ob) = (SelectObject(big, pn), SelectObject(big, br));
            if round {
                Ellipse(big, b[0], b[1], b[2], b[3]);
            } else {
                RoundRect(big, b[0], b[1], b[2], b[3], rad, rad);
            }
            SelectObject(big, op);
            SelectObject(big, ob);
            DeleteObject(pn);
            DeleteObject(br);
        };
        shape([0, 0, w * S, h * S], bg, bg, 0, false);
        shape([0, 0, w * S - 1, h * S - 1], bg, edge, q(32), false);
        if self.hover {
            // Codex lights the model button under the pointer; its edges come from the last frame.
            let (l, r) = self.button.get();
            shape(
                [q(l), q(BUTTON[0]), q(r), q(BUTTON[1])],
                lit,
                lit,
                q(12),
                false,
            );
        }
        let slider = !self.shown().is_empty();
        let locked = self.locked();
        let (fill, foam) = if locked {
            // Locked: the same slider in grey and still.
            if self.dark {
                (0x5c5c5c, 0x8a8a8a)
            } else {
                (0xc4c4c4, 0xe2e2e2)
            }
        } else {
            level_colour(self.mood(), self.dark)
        };
        if slider {
            // Water fills the track up to a little surfer; colour, waves and spray grow with the level.
            let g = |v: f32| (v * self.dpi as f32 / 96. * S as f32).round() as i32;
            let mood = self.mood();
            let time = if locked {
                0.
            } else {
                self.born.elapsed().as_secs_f32()
            };
            let speed = 2.2 + 4.5 * mood;
            let t = TRACK.map(q);
            shape(t, track, track, t[3] - t[1], false);
            let x = self.knob_x();
            let cy = (TRACK[1] + TRACK[3]) as f32 / 2.;
            let rgn = CreateRoundRectRgn(t[0], t[1], t[2] + 1, t[3] + 1, t[3] - t[1], t[3] - t[1]);
            SelectClipRgn(big, rgn);
            let amp = 1.2 + 2.6 * mood;
            let surface = |px: f32| {
                TRACK[1] as f32 + 3.5 + amp * 0.5 * (1. + (px * 0.32 - time * speed).sin())
            };
            let mut water = vec![POINT { x: t[0], y: t[3] }];
            let mut at = TRACK[0] as f32;
            while at < x + 6. {
                water.push(POINT {
                    x: g(at),
                    y: g(surface(at)),
                });
                at += 1.5;
            }
            water.push(POINT {
                x: g(x + 6.),
                y: t[3],
            });
            let poly = |pts: &[POINT], col: u32| {
                let br = CreateSolidBrush(col);
                let pn = CreatePen(PS_SOLID, 1, col);
                let (op, ob) = (SelectObject(big, pn), SelectObject(big, br));
                Polygon(big, pts.as_ptr(), pts.len() as i32);
                SelectObject(big, op);
                SelectObject(big, ob);
                DeleteObject(pn);
                DeleteObject(br);
            };
            let deep: Vec<POINT> = water
                .iter()
                .map(|p| POINT {
                    x: p.x,
                    y: if p.y == t[3] {
                        p.y
                    } else {
                        p.y - g(1.2)
                            + (g(amp) as f32
                                * ((p.x as f32 / g(1.) as f32) * 0.21 + time * speed * 0.7).sin()
                                * 0.5) as i32
                    },
                })
                .collect();
            let shade = |c: u32| {
                let ch = |s: u32| ((c >> s & 255) as f32 * 0.72) as u32;
                ch(0) | ch(8) << 8 | ch(16) << 16
            };
            poly(&deep, shade(fill));
            poly(&water, fill);
            // Foam along the surface.
            let pn = CreatePen(PS_SOLID, g(1.3), foam);
            let op = SelectObject(big, pn);
            Polyline(
                big,
                water[1..water.len() - 1].as_ptr(),
                water.len() as i32 - 2,
            );
            SelectObject(big, op);
            DeleteObject(pn);
            for i in 0..self.shown().len() {
                let d = self.stop_x(i as f32) as f32;
                let c = if d < x { foam } else { dot };
                shape(
                    [g(d - 2.), g(cy - 2.), g(d + 2.), g(cy + 2.)],
                    c,
                    c,
                    0,
                    true,
                );
            }
            SelectClipRgn(big, null_mut());
            DeleteObject(rgn);
            // Spray behind the board, more of it at higher levels.
            let drops = (mood * 6.).round() as i32;
            for i in 0..drops {
                let p = (time * 1.7 + i as f32 / drops as f32).fract();
                let (dx, dy) = (-9. - p * 15., 7. - p * 9. + p * p * 9.);
                let r = 1.8 * (1. - p) + 0.4;
                shape(
                    [g(x + dx - r), g(cy + dy - r), g(x + dx + r), g(cy + dy + r)],
                    foam,
                    foam,
                    0,
                    true,
                );
            }
            // The surfer bobs on the wave and leans forward as the level rises.
            let bob = 1.1 * (time * speed * 0.8).sin();
            let lean = 0.1 * mood + 0.09 * (time * speed * 0.55).sin();
            let y0 = cy - 1. + bob;
            let (sx, sy) = (g(x) as f32, g(y0 + 6.) as f32);
            let (sin, cos) = lean.sin_cos();
            SetGraphicsMode(big, GM_ADVANCED);
            let turn = XFORM {
                eM11: cos,
                eM12: sin,
                eM21: -sin,
                eM22: cos,
                eDx: sx - sx * cos + sy * sin,
                eDy: sy - sx * sin - sy * cos,
            };
            SetWorldTransform(big, &turn);
            let (body, outline) = if self.dark {
                (0xffffff, 0xffffff)
            } else {
                (0xffffff, 0xbdbdbd)
            };
            let ink = 0x262626;
            let line = |pts: &[(f32, f32)], col: u32, width: f32| {
                let pts: Vec<POINT> = pts
                    .iter()
                    .map(|&(a, b)| POINT { x: g(a), y: g(b) })
                    .collect();
                let pn = CreatePen(PS_SOLID, g(width), col);
                let op = SelectObject(big, pn);
                Polyline(big, pts.as_ptr(), pts.len() as i32);
                SelectObject(big, op);
                DeleteObject(pn);
            };
            // Headband tails flutter behind, faster at higher levels.
            let flap = (time * (6. + 10. * mood)).sin();
            line(
                &[
                    (x - 6., y0 - 7.),
                    (x - 11., y0 - 8. + flap),
                    (x - 15., y0 - 6. - flap),
                ],
                fill,
                1.6,
            );
            // Arms out for balance.
            line(
                &[(x - 7., y0 - 1.), (x - 12., y0 - 4. + bob * 0.6)],
                outline,
                1.8,
            );
            line(
                &[(x + 7., y0 - 1.), (x + 12., y0 + 1. - bob * 0.6)],
                outline,
                1.8,
            );
            // Board: white with a stripe in the level colour.
            shape(
                [g(x - 15.), g(y0 + 7.), g(x + 14.), g(y0 + 12.)],
                body,
                outline,
                g(5.),
                false,
            );
            shape(
                [g(x - 11.), g(y0 + 9.), g(x + 10.), g(y0 + 10.2)],
                fill,
                fill,
                0,
                false,
            );
            shape(
                [g(x - 8.5), g(y0 - 10.), g(x + 8.5), g(y0 + 7.)],
                body,
                outline,
                0,
                true,
            );
            shape(
                [g(x - 8.2), g(y0 - 7.8), g(x + 8.2), g(y0 - 5.6)],
                fill,
                fill,
                0,
                false,
            );
            // Eyes look ahead; a soft blush; the mouth opens wider as the level rises.
            for ex in [0.8, 5.] {
                shape(
                    [g(x + ex - 1.4), g(y0 - 3.8), g(x + ex + 1.4), g(y0 - 0.6)],
                    ink,
                    ink,
                    0,
                    true,
                );
                shape(
                    [g(x + ex - 0.2), g(y0 - 3.4), g(x + ex + 0.7), g(y0 - 2.5)],
                    body,
                    body,
                    0,
                    true,
                );
            }
            let blush = 0xc9b8ff;
            for bx in [-2.6, 7.4] {
                shape(
                    [g(x + bx - 1.3), g(y0 + 0.4), g(x + bx + 1.3), g(y0 + 1.8)],
                    blush,
                    blush,
                    0,
                    true,
                );
            }
            if mood > 0.85 {
                shape(
                    [g(x + 1.5), g(y0 + 0.8), g(x + 4.3), g(y0 + 4.)],
                    ink,
                    ink,
                    0,
                    true,
                );
            } else {
                let curve = 0.7 + 1.6 * mood;
                let mouth: Vec<(f32, f32)> = (0..=6)
                    .map(|k| {
                        let u = k as f32 / 6. * 2. - 1.;
                        (x + 2.9 + u * 2.2, y0 + 1.2 + curve * (1. - u * u))
                    })
                    .collect();
                line(&mouth, ink, 0.9);
            }
            ModifyWorldTransform(big, null(), MWT_IDENTITY);
            SetGraphicsMode(big, GM_COMPATIBLE);
        }
        SetStretchBltMode(dc, HALFTONE);
        StretchBlt(dc, 0, 0, w, h, big, 0, 0, w * S, h * S, SRCCOPY);
        SelectObject(big, bold);
        DeleteObject(bbmp);
        DeleteDC(big);
        SetBkMode(dc, TRANSPARENT as i32);
        let text = |v: &str, b: [i32; 4], size: i32, weight: i32, col: u32, face: &str| {
            let mut r = RECT {
                left: self.px(b[0]),
                top: self.px(b[1]),
                right: self.px(b[2]),
                bottom: self.px(b[3]),
            };
            let f = CreateFontW(
                -self.px(size),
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
                wide(face).as_ptr(),
            );
            let o = SelectObject(dc, f);
            SetTextColor(dc, col);
            DrawTextW(
                dc,
                wide(v).as_mut_ptr(),
                -1,
                &mut r,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let mut sz = SIZE::default();
            let data = wide(v);
            GetTextExtentPoint32W(dc, data.as_ptr(), data.len() as i32 - 1, &mut sz);
            SelectObject(dc, o);
            DeleteObject(f);
            sz.cx * 96 / self.dpi
        };
        let icons = ui::icon_face();
        text("\u{E77B}", [4, 5, 32, 36], 15, 400, icon, icons);
        let (head, head_col, line) = match self.current {
            Some((i, j)) => {
                let level = if slider {
                    effort_name(&self.effort)
                } else {
                    "Default"
                };
                (
                    level,
                    if slider { fill } else { title },
                    format!("{} ›", model_name(&self.entries[i].models[j].0)),
                )
            }
            None => (
                if slider {
                    effort_name(&self.effort)
                } else {
                    "Default"
                },
                sub,
                if self.native_model.is_empty() {
                    "Codex login".to_owned()
                } else {
                    model_name(&self.native_model)
                },
            ),
        };
        if slider && !locked {
            text(
                "\u{E777}",
                [WIDTH - 33, 5, WIDTH - 5, 36],
                14,
                400,
                icon,
                icons,
            );
        }
        let top = text(head, [36, 9, WIDTH - 36, 33], 15, 600, head_col, "Segoe UI");
        let full = text(&line, [40, 29, WIDTH - 40, 51], 13, 400, sub, "Segoe UI");
        let left = ((WIDTH - top.max(full) - 24) / 2).max(40);
        self.button.set((left, WIDTH - left));
        BitBlt(target, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
    }
    /// One animation frame: fade and rise on open, knob glides to its stop. True while moving.
    unsafe fn tick(&mut self, h: HWND) -> bool {
        let target = self.stop() as f32;
        let mut moving = false;
        if (self.knob - target).abs() > 0.01 && !self.drag {
            self.knob += (target - self.knob) * 0.45;
            if (self.knob - target).abs() < 0.03 {
                self.knob = target;
            }
            moving = true;
        }
        let goal = self.target as f32;
        if (self.scroll - goal).abs() > 0.5 {
            self.scroll += (goal - self.scroll) * 0.35;
            moving = true;
        } else {
            self.scroll = goal;
        }
        if self.shown < 1. {
            self.shown = (self.shown + 0.16).min(1.);
            moving = true;
        }
        if self.page == Page::Accounts {
            // Petals grow toward the slice under the pointer; the eyes follow it.
            for (i, g) in self.grow.iter_mut().enumerate() {
                let goal = if self.focus == Some(i) { 1. } else { 0. };
                if (*g - goal).abs() > 0.01 {
                    *g += (goal - *g) * 0.3;
                    moving = true;
                } else {
                    *g = goal;
                }
            }
            let goal = self.focus.map_or((0., 0.), |i| {
                let a = self.slice_mid(i);
                (a.cos(), a.sin())
            });
            let (dx, dy) = (goal.0 - self.look.0, goal.1 - self.look.1);
            if dx.abs() + dy.abs() > 0.01 {
                self.look = (self.look.0 + dx * 0.3, self.look.1 + dy * 0.3);
                moving = true;
            }
            if self.spun.elapsed().as_millis() < 300 {
                moving = true;
            }
        }
        self.refresh(h);
        if self.page == Page::Card {
            location_bar::preview(self.chip());
        }
        // The surfer keeps riding at 30 fps while the card is open; nothing runs once it closes.
        if !moving && self.page == Page::Card && !self.levels().is_empty() {
            SetTimer(h, ANIMATE, 33, None);
            return true;
        }
        moving
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Menu;
    match msg {
        WM_ERASEBKGND => 1,
        WM_ACTIVATE if w & 65535 == 0 => {
            PostMessageW(h, DISMISS, 0, 0);
            0
        }
        WM_TIMER if w == ANIMATE => {
            if p.is_null() || !(*p).tick(h) {
                KillTimer(h, ANIMATE);
            }
            0
        }
        WM_CLOSE | WM_TIMER => {
            PostMessageW(h, DISMISS, 0, 0);
            0
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEWHEEL
        | WM_KEYDOWN => {
            if msg == WM_MOUSEMOVE {
                // Hover clears when the pointer leaves, like Codex's.
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
            PostMessageW(
                h,
                HIT,
                msg as usize,
                if matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP) {
                    l
                } else {
                    w as isize
                },
            );
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}

const ANIMATE: usize = 2;
unsafe fn place(h: HWND, m: &mut Menu, p: &Placement, area: RECT) {
    let w = m.px(m.width);
    let above = p.top - area.top - m.px(12);
    let below = area.bottom - p.bottom - m.px(12);
    if m.page != Page::Card {
        m.fit_view(above.max(below).min(m.px(LIST_MAX)));
    }
    let ht = m.height();
    let left = (p.x - w).min(area.right - w).max(area.left);
    let top = if above >= ht || above >= below {
        p.top - ht - m.px(7)
    } else {
        p.bottom + m.px(7)
    };
    SetWindowPos(
        h,
        HWND_TOPMOST,
        left,
        top.max(area.top),
        w,
        ht,
        SWP_NOACTIVATE,
    );
    m.refresh(h);
}
pub fn show(
    a: &Shared,
    req: &picker::Request,
    placement: Option<Placement>,
) -> Result<Option<(String, String)>> {
    unsafe {
        let foreground = GetForegroundWindow();
        let pos = placement.unwrap_or_else(|| {
            let mut r = RECT::default();
            GetWindowRect(foreground, &mut r);
            let dpi = GetDpiForWindow(foreground).max(96) as i32;
            let top = r.bottom - 135 * dpi / 96;
            Placement {
                x: (r.left + r.right + WIDTH * dpi / 96) / 2,
                top,
                bottom: top,
                dpi,
                effort: String::new(),
            }
        });
        let mut area = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        ensure!(
            GetMonitorInfoW(
                MonitorFromPoint(
                    POINT {
                        x: pos.x,
                        y: pos.top
                    },
                    MONITOR_DEFAULTTONEAREST
                ),
                &mut area
            ) != 0,
            "Monitor unavailable."
        );
        let mut m = {
            let mut db = a.db.lock().unwrap();
            db.data.chat_dark = desktop::chatgpt_dark();
            Menu::build(&db.data, req, &pos)
        };
        let class = wide("GptAks.AccountDropdown");
        let inst = GetModuleHandleW(null_mut());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        });
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            class.as_ptr(),
            wide("GPT AKS accounts").as_ptr(),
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
        ensure!(!h.is_null(), "Account list unavailable");
        SetWindowLongPtrW(h, GWLP_USERDATA, (&mut m as *mut Menu) as isize);
        place(h, &mut m, &pos, area.rcWork);
        SetTimer(h, 1, 110000, None);
        SetTimer(h, ANIMATE, 15, None);
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
        SetFocus(h);
        let mut message = MSG::default();
        let mut result = None;
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if (message.hwnd == h && message.message == DISMISS)
                || message.message == location_bar::CLICK
            {
                break;
            }
            if message.hwnd != h || message.message != HIT {
                TranslateMessage(&message);
                DispatchMessageW(&message);
                continue;
            }
            let mouse = matches!(
                message.wParam as u32,
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP
            );
            if message.wParam as u32 == WM_MOUSELEAVE && m.grab.is_some() {
                continue;
            }
            let (x, y) = if mouse {
                (
                    message.lParam as i16 as i32,
                    (message.lParam >> 16) as i16 as i32,
                )
            } else {
                (0, message.lParam as i32)
            };
            let (lx, ly) = (x * 96 / m.dpi, y * 96 / m.dpi);
            let mut chosen = None;
            let on_track = !m.levels().is_empty()
                && (TRACK[1] - 6..=TRACK[3] + 6).contains(&ly)
                && (TRACK[0]..=TRACK[2]).contains(&lx);
            match message.wParam as u32 {
                WM_LBUTTONDOWN if m.page == Page::Card && on_track => {
                    m.drag = true;
                    SetCapture(h);
                    let i = m.stop_at(lx);
                    m.knob = i as f32;
                    m.set_stop(i);
                }
                WM_MOUSEMOVE if m.page == Page::Card && m.drag => {
                    // The knob follows the pointer, then snaps to the nearest stop on release.
                    let n = m.levels().len().max(2) as f32 - 1.;
                    let (a, b) = (TRACK[0] + KNOB / 2, TRACK[2] - KNOB / 2);
                    m.knob = ((lx - a) as f32 / (b - a) as f32 * n).clamp(0., n);
                    let i = m.stop_at(lx);
                    m.set_stop(i);
                }
                WM_LBUTTONUP if m.page == Page::Card && m.drag => {
                    m.drag = false;
                    ReleaseCapture();
                    SetTimer(h, ANIMATE, 15, None);
                }
                WM_LBUTTONUP if m.page == Page::Card => match m.card_hit(lx, ly) {
                    Some(Action::Reset) => {
                        m.reset();
                        SetTimer(h, ANIMATE, 15, None);
                    }
                    other => chosen = other,
                },
                WM_MOUSEMOVE if m.page == Page::Card => {
                    let on = m.on_button(lx, ly) && !m.locked();
                    if on == m.hover {
                        continue;
                    }
                    m.hover = on;
                }
                WM_MOUSELEAVE => {
                    m.hover = false;
                    m.focus = None;
                    SetTimer(h, ANIMATE, 15, None);
                }
                WM_LBUTTONDOWN if m.on_bar(x) => {
                    let (t0, t1, pos, len) = m.bar();
                    if (pos..pos + len).contains(&y) {
                        m.grab = Some(y - pos);
                        SetCapture(h);
                    } else if y < t0 || y > t1 {
                        m.scroll_by(if y < t0 { -m.row_h() } else { m.row_h() });
                    } else {
                        m.scroll_by(if y < pos { -m.view } else { m.view });
                    }
                    SetTimer(h, ANIMATE, 15, None);
                }
                WM_MOUSEMOVE if m.grab.is_some() => {
                    let (t0, t1, _, len) = m.bar();
                    let span = (t1 - t0 - len).max(1);
                    let at = y - m.grab.unwrap_or(0) - t0;
                    m.target = (at * m.max_scroll() / span).clamp(0, m.max_scroll());
                    m.scroll = m.target as f32;
                }
                WM_LBUTTONUP if m.grab.is_some() => {
                    m.grab = None;
                    ReleaseCapture();
                }
                WM_KEYDOWN if m.page == Page::Card => match y as u16 {
                    VK_ESCAPE | VK_RETURN => break,
                    VK_LEFT | VK_RIGHT if !m.levels().is_empty() => {
                        let i = m.stop();
                        let n = m.levels().len() - 1;
                        m.set_stop(if y as u16 == VK_LEFT {
                            i.saturating_sub(1)
                        } else {
                            (i + 1).min(n)
                        });
                        SetTimer(h, ANIMATE, 15, None);
                    }
                    VK_TAB | VK_DOWN => chosen = Some(Action::Back),
                    _ => {}
                },
                WM_MOUSEMOVE => {
                    let hit = m.hit(x, y);
                    if hit == m.focus {
                        continue;
                    }
                    m.focus = hit;
                    // The radial menu's petal and eyes move to the new slice.
                    SetTimer(h, ANIMATE, 15, None);
                }
                WM_MOUSEWHEEL => {
                    // About 100 px a notch, as Chromium scrolls Codex's list.
                    m.scroll_by(-((y >> 16) as i16 as i32) * m.px(100) / 120);
                    m.focus = None;
                    SetTimer(h, ANIMATE, 15, None);
                }
                WM_LBUTTONUP if m.page == Page::Accounts => {
                    if m.on_face(x, y) {
                        chosen = Some(if m.card_ok() {
                            Action::Back
                        } else {
                            Action::Close
                        })
                    } else if let Some(i) = m.hit(x, y) {
                        chosen = Some(m.rows[i].action.clone())
                    }
                }
                WM_LBUTTONUP => {
                    if y < m.head_h() && (m.page != Page::Accounts || m.card_ok()) {
                        chosen = Some(Action::Back)
                    } else if let Some(i) = m.hit(x, y) {
                        chosen = Some(m.rows[i].action.clone())
                    }
                }
                WM_KEYDOWN => match y as u16 {
                    VK_ESCAPE if m.card_ok() => chosen = Some(Action::Back),
                    VK_ESCAPE => break,
                    VK_UP | VK_DOWN | VK_TAB => {
                        m.move_focus(y as u16 == VK_UP);
                        SetTimer(h, ANIMATE, 15, None);
                    }
                    VK_LEFT | VK_BACK => chosen = Some(Action::Back),
                    VK_RETURN | VK_SPACE | VK_RIGHT => {
                        if let Some(i) = m.focus {
                            chosen = Some(m.rows[i].action.clone())
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            if let Some(action) = chosen {
                match action {
                    Action::Close => break,
                    Action::Disabled => continue,
                    // On the card a list pick only changes the pending selection; Default
                    // (empty target) and the new-chat list apply at once.
                    Action::Choose(target, level) => {
                        if !(m.card_ok() && m.pick(&target, &level)) {
                            result = Some((target, level));
                            break;
                        }
                    }
                    Action::Back => {
                        m.page = match m.page {
                            Page::Card => Page::Accounts,
                            _ if m.card_ok() => Page::Card,
                            _ => Page::Accounts,
                        }
                    }
                    Action::Models => m.page = Page::Models,
                    Action::Reset => {}
                }
                m.populate();
                place(h, &mut m, &pos, area.rcWork);
                // Each view change fades in, like Codex switching its popover view.
                m.shown = m.shown.min(0.55);
                SetTimer(h, ANIMATE, 15, None);
            }
            m.refresh(h);
        }
        // Like Codex: a change made on the card stays when the card closes.
        if result.is_none() {
            result = m.result();
            if m.picked
                && let Some((target, level)) = &result
            {
                // Only a convenience: the pick itself still counts if saving fails.
                let _ = a.db.lock().unwrap().remember(target, level);
            }
        }
        if GetForegroundWindow() == h && !foreground.is_null() {
            SetForegroundWindow(foreground);
        }
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        DestroyWindow(h);
        location_bar::preview(None);
        Ok(result)
    }
}
#[test]
fn dropdown_routes_are_scoped() {
    let mut s = Store::default();
    for name in ["Main", "Second"] {
        let mut p = Profile::new(name, "Plan").unwrap();
        p.token = "fixture".into();
        p.account = format!("account-{}", p.name);
        p.choose(vec![
            Model {
                id: "astra".into(),
                levels: vec!["low".into(), "high".into()],
            },
            Model {
                id: "sol".into(),
                levels: vec!["low".into()],
            },
        ])
        .unwrap();
        s.profiles.push(p);
    }
    let mut req = picker::Request {
        action: "official".into(),
        model: "astra".into(),
        tid: Uuid::new_v4(),
        cwd: String::new(),
    };
    let pos = Placement {
        x: 1,
        top: 50,
        bottom: 80,
        dpi: 144,
        effort: "high".into(),
    };
    s.chat_dark = true;
    s.main = s.profiles[0].id.clone();
    let capture = |m: &Menu, name: &str| unsafe {
        fs::create_dir_all(".phase0").unwrap();
        ui::capture_frame(name, m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
    };
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(m.page, Page::Card, "the Codex-style card opens first");
    capture(&m, "card-default");
    m.page = Page::Accounts;
    m.populate();
    capture(&m, "dropdown-default");
    assert!(m.rows[0].active);
    assert_eq!(m.rows[0].action, Action::Close);
    assert!(m.rows[1..].iter().all(|r| r.action == Action::Disabled));
    s.relay = Some("/fixture".into());
    s.seen.insert(req.tid);
    req.action = "relay".into();
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(m.page, Page::Card, "the Codex-style card opens first");
    capture(&m, "card-relay-default");
    m.page = Page::Accounts;
    m.populate();
    assert!(m.rows[0].active);
    assert_eq!(m.rows[0].action, Action::Choose("".into(), "".into()));
    let second = s.profiles[1].alias("astra");
    assert_eq!(
        m.rows[2].action,
        Action::Choose(second.clone(), "high".into())
    );
    // Local models and API keys answer normal Codex chats too.
    {
        let mut s = s.clone();
        for kind in ["Local", "API"] {
            let mut p = Profile::new(kind, kind).unwrap();
            p.port = 8080;
            p.token = "fixture".into();
            p.choose(vec![Model {
                id: "qwen-x".into(),
                levels: vec![],
            }])
            .unwrap();
            s.profiles.push(p);
        }
        let mut m = Menu::build(&s, &req, &pos);
        m.page = Page::Accounts;
        m.populate();
        let names: Vec<_> = m.rows.iter().map(|r| r.label.as_str()).collect();
        assert!(
            names.contains(&"Local") && names.contains(&"API"),
            "{names:?}"
        );
    }
    s.native.insert(
        req.tid,
        Route {
            native: "astra".into(),
            target: second,
            effort: "low".into(),
        },
    );
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(m.page, Page::Card, "the Codex-style card opens first");
    capture(&m, "card-live");
    m.page = Page::Accounts;
    m.populate();
    assert!(m.rows[2].active && !m.rows[0].active);
    assert_eq!(m.effort, "low");
    assert_eq!(
        m.rows.len(),
        3,
        "the account list holds only Default and the accounts"
    );
    capture(&m, "dropdown-live");
    let saved = serde_json::to_value(&s).unwrap();
    assert!(
        saved.get("native").is_none()
            && saved.get("relay").is_none()
            && saved.get("seen").is_none()
    );
    req.action = "switch".into();
    req.model = s.profiles[0].alias("astra");
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(m.page, Page::Card, "the Codex-style card opens first");
    capture(&m, "card-account");
    m.page = Page::Accounts;
    m.populate();
    assert_eq!(m.rows[0].action, Action::Disabled);
    assert_eq!(
        m.rows[2].action,
        Action::Choose(s.profiles[1].alias("astra"), "high".into())
    );
    m.move_focus(false);
    assert_eq!(m.focus, Some(1));
    m.move_focus(false);
    assert_eq!(m.focus, Some(2));
    capture(&m, "dropdown-account");
    m.page = Page::Models;
    m.populate();
    assert_eq!(
        m.rows[1].action,
        Action::Choose(s.profiles[0].alias("sol"), "low".into()),
        "a plan never gets Auto: an unsupported level falls back to a real one"
    );
    assert_eq!(m.hit(m.px(20), m.head_h() + m.row_h() + 3), Some(1));
    req.action = "new".into();
    s.profiles[0].model = "sol".into();
    let m = Menu::build(&s, &req, &pos);
    assert_eq!(m.rows.len(), 3, "the new-chat list starts with Default");
    assert_eq!(m.rows[0].action, Action::Choose("".into(), "".into()));
    assert_eq!(
        m.rows[1].action,
        Action::Choose(s.profiles[0].alias("sol"), "low".into())
    );
}

#[test]
fn card_slider_and_lists() {
    let mut s = Store::default();
    let mut p = Profile::new("Second", "Plan").unwrap();
    p.token = "fixture".into();
    p.account = format!("account-{}", p.name);
    p.choose(vec![
        Model {
            id: "astra".into(),
            levels: vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
                "max".into(),
            ],
        },
        Model {
            id: "sol".into(),
            levels: vec!["low".into(), "high".into()],
        },
    ])
    .unwrap();
    s.profiles.push(p);
    s.relay = Some("/fixture".into());
    let req = picker::Request {
        tid: Uuid::new_v4(),
        model: "native".into(),
        action: "relay".into(),
        cwd: String::new(),
    };
    s.seen.insert(req.tid);
    s.native.insert(
        req.tid,
        Route {
            native: "native".into(),
            target: s.profiles[0].alias("astra"),
            effort: "low".into(),
        },
    );
    let pos = Placement {
        x: 600,
        top: 500,
        bottom: 530,
        dpi: 144,
        effort: String::new(),
    };
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(
        (m.page == Page::Card, m.stop(), m.result()),
        (true, 0, None),
        "opens on the card, nothing to apply yet"
    );
    assert_eq!(m.height(), m.px(CARD_H));
    // Five stops spread over the track; the end stops sit a knob radius inside it.
    assert_eq!(m.stop_x(0.), TRACK[0] + KNOB / 2);
    assert_eq!(m.stop_x(4.), TRACK[2] - KNOB / 2);
    let i = m.stop_at(m.stop_x(3.) + 5);
    m.set_stop(i);
    assert_eq!(
        m.result(),
        Some((s.profiles[0].alias("astra"), "xhigh".into())),
        "a slider move is kept on close"
    );
    m.reset();
    assert_eq!(m.effort, "medium", "reset returns to Codex's default level");
    // Icons and the account part of the line open the account list; the model part opens models.
    let render = |m: &Menu| unsafe {
        ui::capture_frame("card-test", m.px(m.width), m.height(), |dc| m.render(dc)).unwrap()
    };
    render(&m);
    assert_eq!(
        m.card_hit(10, 10),
        Some(Action::Back),
        "account icon opens accounts"
    );
    assert_eq!(m.card_hit(WIDTH - 10, 10), Some(Action::Reset));
    assert_eq!(
        m.card_hit(WIDTH / 2, 40),
        Some(Action::Models),
        "the model button opens models"
    );
    assert_eq!(m.card_hit(45, 40), None, "outside the model button");
    m.hover = true;
    render(&m);
    // Picking a model from the list returns to the card with a fitting level.
    assert!(m.pick(&s.profiles[0].alias("sol"), "high"));
    assert_eq!(
        (m.page == Page::Card, m.levels().len(), m.stop()),
        (true, 2, 1)
    );
    // Default (no GPT AKS account) shows no slider and Default is applied at once.
    assert!(!m.pick("", ""));
}

#[test]
fn new_chat_starts_with_the_last_picked_model() {
    let mut p = Profile::new("Key", "API").unwrap();
    p.token = "fixture".into();
    let levels: Vec<String> = ["low", "medium", "high"].map(String::from).to_vec();
    let list = ["astra", "luna"].map(|id| Model {
        id: id.into(),
        levels: levels.clone(),
    });
    p.choose(list.to_vec()).unwrap();
    let (astra, luna) = (p.alias("astra"), p.alias("luna"));
    let id = p.id.clone();
    let root = std::env::temp_dir().join(format!("aks-pick-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&root).unwrap();
    let mut db = Vault::load(root.clone()).unwrap();
    db.put(p).unwrap();
    let mut req = picker::Request {
        tid: Uuid::new_v4(),
        model: "native".into(),
        action: "new".into(),
        cwd: String::new(),
    };
    let pos = Placement {
        x: 1,
        top: 50,
        bottom: 80,
        dpi: 96,
        effort: String::new(),
    };
    let start = |s: &Store, req: &picker::Request| Menu::build(s, req, &pos).rows[1].action.clone();
    assert_eq!(
        start(&db.data, &req),
        Action::Choose(astra.clone(), "medium".into()),
        "nothing picked yet"
    );
    // An account from the wheel carries the chat's model along; that is not a pick of a model.
    req.action = "repick".into();
    let mut m = Menu::build(&db.data, &req, &pos);
    m.page = Page::Accounts;
    assert!(m.pick(&astra, "medium") && !m.picked);
    m.page = Page::Models;
    assert!(m.pick(&luna, "medium") && m.picked);
    m.picked = false;
    m.set_stop(0);
    assert!(m.picked);
    let (target, level) = m.result().unwrap();
    db.remember(&target, &level).unwrap();
    drop(db);
    // Kept after the app is closed, and after the model list is loaded again.
    let mut db = Vault::load(root.clone()).unwrap();
    let mut p = db.get(&id).unwrap();
    p.choose(list.to_vec()).unwrap();
    db.put(p).unwrap();
    req.action = "new".into();
    assert_eq!(start(&db.data, &req), Action::Choose(luna, "low".into()));
    // A model that is gone falls back to the list's first; the level stays.
    let mut p = db.get(&id).unwrap();
    p.choose(list[..1].to_vec()).unwrap();
    db.put(p).unwrap();
    assert_eq!(start(&db.data, &req), Action::Choose(astra, "low".into()));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_list_scrolls_like_codex() {
    let mut s = Store::default();
    let mut p = Profile::new("Second", "Plan").unwrap();
    p.token = "fixture".into();
    p.account = "account-second".into();
    let names = (0..14).map(|i| format!("gpt-6.{i}-astra"));
    p.choose(
        names
            .map(|id| Model {
                id,
                levels: vec!["low".into(), "high".into()],
            })
            .collect(),
    )
    .unwrap();
    s.profiles.push(p);
    s.relay = Some("/fixture".into());
    let req = picker::Request {
        tid: Uuid::new_v4(),
        model: "native".into(),
        action: "relay".into(),
        cwd: String::new(),
    };
    s.seen.insert(req.tid);
    s.native.insert(
        req.tid,
        Route {
            native: "native".into(),
            target: s.profiles[0].alias("gpt-6.12-astra"),
            effort: "low".into(),
        },
    );
    let pos = Placement {
        x: 600,
        top: 900,
        bottom: 930,
        dpi: 144,
        effort: String::new(),
    };
    for dark in [true, false] {
        s.chat_dark = dark;
        let mut m = Menu::build(&s, &req, &pos);
        m.page = Page::Models;
        m.populate();
        assert!(m.height() <= m.px(LIST_MAX), "no taller than Codex's list");
        assert!(m.max_scroll() > 0, "14 models scroll");
        let row = m.rows.iter().position(|r| r.active).unwrap();
        assert_eq!(row, 12);
        assert!(
            m.hit(m.px(20), m.head_h() + m.view - 1) >= Some(row),
            "the ticked model is in view"
        );
        assert_eq!(
            m.hit(m.px(WIDTH - 5), m.head_h() + 5),
            None,
            "scrollbar is not a row"
        );
        m.scroll_by(-100_000);
        m.scroll = m.target as f32;
        let (t0, _, pos0, _) = m.bar();
        assert_eq!((m.target, pos0), (0, t0), "thumb at the top");
        m.scroll_by(100_000);
        m.scroll = m.target as f32;
        m.focus = Some(10);
        let name = if dark { "list-dark" } else { "list-light" };
        unsafe {
            ui::capture_frame(name, m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
        }
        let (_, t1, pos1, len) = m.bar();
        assert_eq!(
            (m.target, pos1 + len),
            (m.max_scroll(), t1),
            "thumb at the bottom"
        );
        assert_eq!(
            m.hit(m.px(20), m.head_h() + m.view - 1),
            Some(13),
            "last row reachable"
        );
        m.page = Page::Accounts;
        m.populate();
        let name = if dark {
            "accounts-dark"
        } else {
            "accounts-light"
        };
        unsafe {
            ui::capture_frame(name, m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
        }
        m.page = Page::Card;
        m.populate();
        unsafe {
            ui::capture_frame("card-probe", m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
        }
        m.hover = true;
        let name = if dark {
            "card-hover-dark"
        } else {
            "card-hover-light"
        };
        unsafe {
            ui::capture_frame(name, m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
        }
    }
}

/// Calm blue at the lowest level, through green and amber, to hot pink at the highest. (fill, foam)
pub(crate) fn level_colour(t: f32, dark: bool) -> (u32, u32) {
    let stops: [[f32; 3]; 4] = if dark {
        [
            [56., 189., 248.],
            [74., 222., 128.],
            [245., 158., 11.],
            [244., 63., 94.],
        ]
    } else {
        [
            [14., 165., 233.],
            [22., 163., 74.],
            [217., 119., 6.],
            [225., 29., 72.],
        ]
    };
    let p = t.clamp(0., 1.) * 3.;
    let i = (p as usize).min(2);
    let f = p - i as f32;
    let c = [0, 1, 2].map(|k| stops[i][k] + (stops[i + 1][k] - stops[i][k]) * f);
    let bgr = |c: [f32; 3]| {
        c[0].round() as u32 | (c[1].round() as u32) << 8 | (c[2].round() as u32) << 16
    };
    (bgr(c), bgr(c.map(|v| v + (255. - v) * 0.55)))
}

/// "plus" -> "PLUS"; an unknown plan still reads as a plan.
pub(crate) fn plan_tag(plan: &str) -> String {
    if plan.is_empty() {
        return "PLAN".into();
    }
    plan.replace('_', " ").to_uppercase()
}
/// Tag colours (fill, text) as GDI BGR: gold PRO, green PLUS, blue API, violet for teams, grey else.
pub(crate) fn tag_colours(tag: &str, dark: bool) -> (u32, u32) {
    let bgr = |r: u32, g: u32, b: u32| r | g << 8 | b << 16;
    let pick = |d: (u32, u32), l: (u32, u32)| if dark { d } else { l };
    match tag {
        "PRO" => pick(
            (bgr(66, 52, 22), bgr(245, 196, 81)),
            (bgr(253, 241, 216), bgr(154, 103, 0)),
        ),
        "PLUS" => pick(
            (bgr(23, 58, 42), bgr(74, 222, 128)),
            (bgr(220, 252, 231), bgr(21, 128, 61)),
        ),
        "API" => pick(
            (bgr(23, 48, 74), bgr(96, 165, 250)),
            (bgr(219, 234, 254), bgr(29, 78, 216)),
        ),
        "TEAM" | "BUSINESS" | "ENTERPRISE" | "EDU" => pick(
            (bgr(46, 36, 72), bgr(167, 139, 250)),
            (bgr(237, 233, 254), bgr(109, 40, 217)),
        ),
        _ => pick(
            (bgr(58, 58, 58), bgr(189, 189, 189)),
            (bgr(237, 237, 237), bgr(85, 85, 85)),
        ),
    }
}

#[test]
fn surfer_card_and_plan_tags() {
    use base64::prelude::{BASE64_URL_SAFE_NO_PAD as B64, Engine};
    let jwt = |plan: &str| {
        let body = json!({"https://api.openai.com/auth": {"chatgpt_plan_type": plan}});
        format!("e30.{}.sig", B64.encode(body.to_string()))
    };
    assert_eq!(auth::plan_type(&jwt("pro")).as_deref(), Some("pro"));
    assert_eq!(
        auth::plan_type(&jwt("Pro<script>")),
        None,
        "only plain plan names"
    );
    assert_eq!(auth::plan_type("not a token"), None);
    let mut s = Store::default();
    for (name, kind, token) in [
        ("Account", "Plan", jwt("pro")),
        ("Work", "API", String::new()),
    ] {
        let mut p = Profile::new(name, kind).unwrap();
        p.token = if token.is_empty() {
            "fixture".into()
        } else {
            token
        };
        p.account = format!("account-{name}");
        p.choose(vec![Model {
            id: "gpt-6.3-astra".into(),
            levels: ["low", "medium", "high", "xhigh"]
                .map(String::from)
                .to_vec(),
        }])
        .unwrap();
        s.profiles.push(p);
    }
    s.default_plan = "plus".into();
    s.relay = Some("/fixture".into());
    let req = picker::Request {
        tid: Uuid::new_v4(),
        model: "native".into(),
        action: "relay".into(),
        cwd: String::new(),
    };
    s.seen.insert(req.tid);
    s.native.insert(
        req.tid,
        Route {
            native: "native".into(),
            target: s.profiles[0].alias("gpt-6.3-astra"),
            effort: "high".into(),
        },
    );
    let pos = Placement {
        x: 600,
        top: 900,
        bottom: 930,
        dpi: 144,
        effort: String::new(),
    };
    for dark in [true, false] {
        s.chat_dark = dark;
        let mut m = Menu::build(&s, &req, &pos);
        m.page = Page::Accounts;
        m.populate();
        let tags: Vec<_> = m.rows.iter().map(|r| r.detail.as_str()).collect();
        assert_eq!(tags, ["PLUS", "PRO", "API"], "every kind shows its tag");
        for r in &m.rows[1..] {
            assert!(
                matches!(&r.action, Action::Choose(_, level) if !level.is_empty()),
                "{}: an OpenAI account opens on a real level",
                r.detail
            );
        }
        assert_eq!(m.height(), m.px(RH), "the radial menu's own size");
        // Slice 0 sits at the top, the others follow clockwise; the face is not a slice.
        let k = |v: f32| (v * m.dpi as f32 / 96.) as i32;
        assert_eq!(m.slice_at(k(CX), k(CX - 80.)), Some(0));
        for i in 1..3 {
            let (sin, cos) = m.slice_mid(i).sin_cos();
            assert_eq!(m.slice_at(k(CX + 80. * cos), k(CX + 80. * sin)), Some(i));
        }
        assert_eq!(m.slice_at(k(CX), k(CX)), None);
        assert!(m.on_face(k(CX), k(CX)));
        m.focus = Some(0);
        m.grow[0] = 1.;
        m.look = (0., -1.);
        m.spun = Instant::now() - std::time::Duration::from_secs(2);
        let theme = if dark { "dark" } else { "light" };
        unsafe {
            ui::capture_frame(
                &format!("accounts-{theme}"),
                m.px(m.width),
                m.height(),
                |dc| m.render(dc),
            )
            .unwrap();
        }
        // Six accounts: narrower slices, one petal half grown toward the pointer.
        for name in [
            "Office",
            "Qwen4 35B A3B NVFP4",
            "Inkling 2 Mini NVFP4 MX8",
            "Work",
        ] {
            m.rows.push(Row {
                label: name.into(),
                detail: "LOCAL".into(),
                active: false,
                action: Action::Disabled,
            });
        }
        m.grow = vec![0.; m.rows.len()];
        m.focus = Some(2);
        m.grow[2] = 0.6;
        m.look = (m.slice_mid(2).cos(), m.slice_mid(2).sin());
        unsafe {
            ui::capture_frame(
                &format!("accounts-many-{theme}"),
                m.px(m.width),
                m.height(),
                |dc| m.render(dc),
            )
            .unwrap();
        }
        m.page = Page::Card;
        m.populate();
        for i in 0..4 {
            m.knob = i as f32;
            unsafe {
                ui::capture_frame(
                    &format!("surf-{theme}-{i}"),
                    m.px(m.width),
                    m.height(),
                    |dc| m.render(dc),
                )
                .unwrap();
            }
        }
    }
    // Default: Codex's own model and level, shown on a grey slider that cannot be moved.
    s.native.remove(&req.tid);
    for dark in [true, false] {
        s.chat_dark = dark;
        let pos = Placement {
            effort: "low".into(),
            ..Placement {
                x: 600,
                top: 900,
                bottom: 930,
                dpi: 144,
                effort: String::new(),
            }
        };
        let req = picker::Request {
            model: "gpt-6.3-astra".into(),
            tid: req.tid,
            action: req.action.clone(),
            cwd: String::new(),
        };
        let m = Menu::build(&s, &req, &pos);
        assert!(m.locked() && m.levels().is_empty() && m.shown().len() == 4);
        unsafe {
            let theme = if dark { "dark" } else { "light" };
            ui::capture_frame(
                &format!("card-default-{theme}"),
                m.px(m.width),
                m.height(),
                |dc| m.render(dc),
            )
            .unwrap();
        }
        assert_eq!(
            m.card_hit(WIDTH / 2, 40),
            None,
            "Default's model button is locked"
        );
        assert_eq!(m.card_hit(WIDTH - 10, 10), None, "no reset on Default");
        assert_eq!(
            m.card_hit(10, 10),
            Some(Action::Back),
            "the account icon still switches"
        );
    }
    let req = picker::Request {
        action: "new".into(),
        ..req
    };
    let m = Menu::build(&s, &req, &pos);
    let tags: Vec<_> = m.rows.iter().map(|r| r.detail.as_str()).collect();
    assert_eq!(
        tags,
        ["PLUS", "PRO", "API"],
        "Default first; API keys get the API tag"
    );
}

/// Cost of one animated card frame; the card animates only while it is open.
#[test]
#[ignore = "timing"]
fn surfer_frame_cost() {
    let mut s = Store::default();
    let mut p = Profile::new("Second", "Plan").unwrap();
    p.token = "fixture".into();
    p.account = "a".into();
    p.choose(vec![Model {
        id: "astra".into(),
        levels: ["low", "medium", "high", "xhigh"]
            .map(String::from)
            .to_vec(),
    }])
    .unwrap();
    s.profiles.push(p);
    s.relay = Some("/f".into());
    let req = picker::Request {
        tid: Uuid::new_v4(),
        model: "n".into(),
        action: "relay".into(),
        cwd: String::new(),
    };
    s.seen.insert(req.tid);
    s.native.insert(
        req.tid,
        Route {
            native: "n".into(),
            target: s.profiles[0].alias("astra"),
            effort: "xhigh".into(),
        },
    );
    let pos = Placement {
        x: 600,
        top: 900,
        bottom: 930,
        dpi: 144,
        effort: String::new(),
    };
    let m = Menu::build(&s, &req, &pos);
    unsafe {
        let screen = GetDC(null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, m.px(m.width), m.height());
        let old = SelectObject(dc, bmp);
        let start = Instant::now();
        for _ in 0..200 {
            m.render(dc);
        }
        let per = start.elapsed().as_secs_f64() * 1000. / 200.;
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);
        println!("card frame: {per:.2} ms");
    }
}

unsafe fn font(size_px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -size_px,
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
        wide(face).as_ptr(),
    )
}

#[test]
fn new_chat_chip_opens_the_full_card() {
    let mut s = Store::default();
    let mut p = Profile::new("Account", "Plan").unwrap();
    p.token = "fixture".into();
    p.account = "a".into();
    p.choose(vec![Model {
        id: "gpt-6.3-astra".into(),
        levels: ["low", "medium", "high", "xhigh"]
            .map(String::from)
            .to_vec(),
    }])
    .unwrap();
    s.profiles.push(p);
    s.relay = Some("/f".into());
    let target = s.profiles[0].alias("gpt-6.3-astra");
    s.pending = Some((
        Route {
            native: String::new(),
            target: target.clone(),
            effort: "medium".into(),
        },
        s.profiles[0].id.clone(),
        0,
    ));
    let req = picker::Request {
        tid: Uuid::nil(),
        model: String::new(),
        action: "repick".into(),
        cwd: String::new(),
    };
    let pos = Placement {
        x: 600,
        top: 900,
        bottom: 930,
        dpi: 144,
        effort: String::new(),
    };
    let mut m = Menu::build(&s, &req, &pos);
    assert_eq!(m.page, Page::Card, "the chip opens the card");
    assert_eq!(
        (m.effort.as_str(), m.levels().len()),
        ("medium", 4),
        "slider on the pick"
    );
    assert_eq!(
        m.card_hit(WIDTH / 2, 40),
        None,
        "button edges are known once drawn"
    );
    unsafe {
        ui::capture_frame("card-repick", m.px(m.width), m.height(), |dc| m.render(dc)).unwrap();
    }
    assert_eq!(m.card_hit(WIDTH / 2, 40), Some(Action::Models));
    m.set_stop(3);
    assert_eq!(
        m.result(),
        Some((target, "xhigh".into())),
        "a slider move changes the pick"
    );
    m.page = Page::Accounts;
    m.populate();
    assert_eq!(
        m.rows[0].action,
        Action::Choose("".into(), "".into()),
        "Default clears it"
    );
    assert!(m.rows[1].active, "the picked account is ticked");
}
