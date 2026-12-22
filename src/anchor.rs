#![allow(unsafe_op_in_unsafe_fn, non_upper_case_globals)]
use super::*;
use windows::Win32::{
    System::{Com::*, Variant::VARIANT},
    UI::Accessibility::*,
};
use windows_sys::Win32::System::Threading::*;
pub unsafe fn host(h: HWND) -> bool {
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc.is_null() {
        return false;
    }
    let mut buf = [0; 1024];
    let mut len = 1024;
    let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(proc);
    if ok == 0 {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
    path.contains("\\windowsapps\\openai.codex_")
        && (path.ends_with("\\app\\chatgpt.exe") || path.ends_with("\\app\\codex.exe"))
        && !twin_window(pid)
}
/// An Aks copy's window (started on its own data folder): it has its own sign-in and never
/// goes through the relay, so the account chip stays off it. Remembered per process.
unsafe fn twin_window(pid: u32) -> bool {
    static SEEN: Mutex<Vec<(u32, bool)>> = Mutex::new(vec![]);
    if let Some(&(_, twin)) = SEEN.lock().unwrap().iter().find(|(p, _)| *p == pid) {
        return twin;
    }
    let twin = crate::twins::command_line(pid).contains("--user-data-dir");
    let mut seen = SEEN.lock().unwrap();
    if seen.len() > 64 {
        seen.clear()
    }
    seen.push((pid, twin));
    twin
}
pub unsafe fn create() -> Result<IUIAutomation> {
    CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    Ok(CoCreateInstance(
        &CUIAutomation,
        None,
        CLSCTX_INPROC_SERVER,
    )?)
}
unsafe fn elements(
    u: &IUIAutomation,
    root: &IUIAutomationElement,
    ty: UIA_CONTROLTYPE_ID,
) -> Result<IUIAutomationElementArray> {
    let cond = u.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(ty.0))?;
    Ok(root.FindAll(TreeScope_Descendants, &cond)?)
}

type Bounds = windows::Win32::Foundation::RECT;
pub struct Area {
    pub editor: Option<Bounds>,
    pub header: Bounds,
    pub panel: Option<Bounds>,
    /// Empty stretch of the composer's own button row (between permissions and model).
    pub gap: Option<Bounds>,
}
pub struct Anchor {
    editor: Option<IUIAutomationElement>,
    row: Option<(IUIAutomationElement, IUIAutomationElement)>,
    panel: Option<Bounds>,
    bar: IUIAutomationElement,
    title: IUIAutomationElement,
}
impl Anchor {
    pub fn read(&self) -> Result<(Area, String)> {
        unsafe {
            let header = self.bar.CurrentBoundingRectangle()?;
            ensure!(
                header.right > header.left
                    && header.bottom > header.top
                    && !self.bar.CurrentIsOffscreen()?.as_bool(),
                "Hidden toolbar"
            );
            let editor = if let Some(el) = &self.editor {
                let r = el.CurrentBoundingRectangle()?;
                ensure!(
                    r.right - r.left > 175
                        && r.bottom > r.top
                        && !el.CurrentIsOffscreen()?.as_bool()
                        // Under the title and overlapping it; a narrow window widens the
                        // composer past the title's left edge.
                        && r.left < header.right
                        && r.right > header.left
                        && r.top >= header.bottom,
                    "Composer hidden"
                );
                Some(r)
            } else {
                None
            };
            let gap = match (&self.row, editor) {
                (Some((l, r)), Some(ed)) => {
                    // Stale buttons (re-rendered row) fail here, so the anchor is located again.
                    let (a, b) = (l.CurrentBoundingRectangle()?, r.CurrentBoundingRectangle()?);
                    ensure!(
                        a.top >= ed.bottom - 4 && b.top >= ed.bottom - 4,
                        "Row moved"
                    );
                    (b.left > a.right).then_some(Bounds {
                        left: a.right,
                        right: b.left,
                        top: a.top.min(b.top),
                        bottom: a.bottom.max(b.bottom),
                    })
                }
                _ => None,
            };
            Ok((
                Area {
                    editor,
                    header,
                    panel: self.panel,
                    gap,
                },
                self.title.CurrentName()?.to_string(),
            ))
        }
    }
}
impl Anchor {
    /// Text typed in the composer. Read only when the user picks "+" to carry it to a new chat.
    pub fn draft(&self) -> Option<String> {
        text_of(self.editor.as_ref()?)
    }
}
fn text_of(el: &IUIAutomationElement) -> Option<String> {
    {
        unsafe {
            if let Ok(v) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(s) = v.CurrentValue()
                && !s.to_string().trim().is_empty()
            {
                return Some(s.to_string());
            }
            let t = el
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()?;
            let text = t.DocumentRange().ok()?.GetText(-1).ok()?.to_string();
            // An empty composer may expose its placeholder (its name, e.g. "Do anything").
            let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            (text.trim() != name.trim()).then_some(text)
        }
    }
}
pub fn locate(u: &IUIAutomation, h: HWND) -> Result<Anchor> {
    unsafe {
        let root = u.ElementFromHandle(windows::Win32::Foundation::HWND(h))?;
        let edits = elements(u, &root, UIA_EditControlTypeId)?;
        let mut visible = Vec::new();
        for i in 0..edits.Length()? {
            let el = edits.GetElement(i)?;
            if !el
                .CurrentClassName()?
                .to_string()
                .split_whitespace()
                .any(|x| x == "ProseMirror")
                || el.CurrentIsOffscreen()?.as_bool()
            {
                continue;
            }
            let r = el.CurrentBoundingRectangle()?;
            if r.right - r.left > 175 && r.bottom > r.top {
                visible.push((r, el));
            }
        }
        // For cards with two fields, or with no editor, bind only to the uniquely
        // titled toolbar. Never bind an answer field or rely on a previous chat.
        let mut panel: Option<Bounds> = None;
        if visible.len() > 1 {
            // UIA exposes nested answer and composer fields. Include their surrounding
            // cards, not just the editable rectangles. Do not read the contents.
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(h) as i32;
            let walk = u.RawViewWalker()?;
            for (r, el) in &visible {
                let mut node = el.clone();
                let mut outside = *r;
                for _ in 0..12 {
                    let Ok(parent) = walk.GetParentElement(&node) else {
                        break;
                    };
                    let b = parent.CurrentBoundingRectangle()?;
                    if b.left <= r.left
                        && b.right >= r.right
                        && b.top <= r.top
                        && b.bottom >= r.bottom
                    {
                        outside = b;
                        if b.right - b.left >= 720 * dpi / 96 || b.bottom - b.top > 178 * dpi / 96 {
                            break;
                        }
                    }
                    node = parent;
                }
                let total = panel.get_or_insert(outside);
                total.left = total.left.min(outside.left).min(r.left - 48 * dpi / 96);
                total.right = total.right.max(outside.right).max(r.right + 118 * dpi / 96);
                total.top = total.top.min(outside.top);
                total.bottom = total.bottom.max(outside.bottom);
            }
        }
        let single = if visible.len() == 1 {
            visible.pop()
        } else {
            None
        };
        let row = match &single {
            Some((r, el)) => composer_row(u, el, *r).unwrap_or(None),
            None => None,
        };
        let expected = if single.is_none() {
            Some(location::current().context("No local thread")?.name)
        } else {
            None
        };
        let mut frame = RECT::default();
        GetWindowRect(h, &mut frame);
        let bars = elements(u, &root, UIA_ToolBarControlTypeId)?;
        let condition = u.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_ButtonControlTypeId.0),
        )?;
        let mut found = None;
        for i in 0..bars.Length()? {
            let bar = bars.GetElement(i)?;
            let b = bar.CurrentBoundingRectangle()?;
            if b.top - frame.top > 160 || b.right <= b.left || bar.CurrentIsOffscreen()?.as_bool() {
                continue;
            }
            // Above the composer and over it. A narrow window widens the composer past the
            // title's left edge, so the title need not start left of it; of several such
            // toolbars (title, share icons) the leftmost is the title.
            if let Some((r, _)) = &single
                && (b.bottom > r.top
                    || b.right <= r.left
                    || b.left >= r.right
                    || found.as_ref().is_some_and(|f: &Anchor| {
                        f.bar
                            .CurrentBoundingRectangle()
                            .is_ok_and(|x| x.left <= b.left)
                    }))
            {
                continue;
            }
            if let Ok(button) = bar.FindFirst(TreeScope_Children, &condition) {
                if let Some(name) = &expected
                    && (name.is_empty() || button.CurrentName()? != name.as_str())
                {
                    continue;
                }
                ensure!(found.is_none() || single.is_some(), "Ambiguous toolbar");
                found = Some(Anchor {
                    row: row.clone(),
                    panel,
                    editor: single.as_ref().map(|(_, el)| el.clone()),
                    bar,
                    title: button,
                });
            }
        }
        found.context("No active thread title")
    }
}
/// Codex's new-chat page has no chat title: just its one composer and the composer's button row.
pub fn composer(u: &IUIAutomation, h: HWND) -> Option<Area> {
    unsafe {
        let root = u
            .ElementFromHandle(windows::Win32::Foundation::HWND(h))
            .ok()?;
        let edits = elements(u, &root, UIA_EditControlTypeId).ok()?;
        let mut found = None;
        for i in 0..edits.Length().ok()? {
            let el = edits.GetElement(i).ok()?;
            let prose = el
                .CurrentClassName()
                .ok()?
                .to_string()
                .split_whitespace()
                .any(|x| x == "ProseMirror");
            let r = el.CurrentBoundingRectangle().ok()?;
            if prose
                && !el.CurrentIsOffscreen().ok()?.as_bool()
                && r.right - r.left > 175
                && r.bottom > r.top
            {
                if found.is_some() {
                    return None;
                }
                found = Some((r, el));
            }
        }
        let (r, el) = found?;
        let (a, b) = composer_row(u, &el, r).ok()??;
        let (a, b) = (
            a.CurrentBoundingRectangle().ok()?,
            b.CurrentBoundingRectangle().ok()?,
        );
        let mut w = RECT::default();
        GetWindowRect(h, &mut w);
        Some(Area {
            editor: Some(r),
            header: Bounds {
                left: w.left,
                top: w.top,
                right: w.right,
                bottom: w.top,
            },
            panel: None,
            gap: (b.left > a.right).then_some(Bounds {
                left: a.right,
                right: b.left,
                top: a.top.min(b.top),
                bottom: a.bottom.max(b.bottom),
            }),
        })
    }
}
/// The composer card's button row under the editor; returns the two buttons around its widest gap.
unsafe fn composer_row(
    u: &IUIAutomation,
    editor: &IUIAutomationElement,
    r: Bounds,
) -> Result<Option<(IUIAutomationElement, IUIAutomationElement)>> {
    let walk = u.RawViewWalker()?;
    let mut card = editor.clone();
    let mut bounds = r;
    for _ in 0..4 {
        card = walk.GetParentElement(&card)?;
        bounds = card.CurrentBoundingRectangle()?;
        if bounds.bottom - r.bottom >= 24 {
            break;
        }
    }
    let buttons = elements(u, &card, UIA_ButtonControlTypeId)?;
    let mut row = Vec::new();
    for i in 0..buttons.Length()? {
        let b = buttons.GetElement(i)?;
        let rc = b.CurrentBoundingRectangle()?;
        if rc.top >= r.bottom - 4 && rc.bottom <= bounds.bottom && rc.right > rc.left {
            row.push((rc, b));
        }
    }
    row.sort_by_key(|(rc, _)| rc.left);
    Ok(row
        .windows(2)
        .max_by_key(|w| w[1].0.left - w[0].0.right)
        .filter(|w| w[1].0.left > w[0].0.right)
        .map(|w| (w[0].1.clone(), w[1].1.clone())))
}
pub fn probe() -> Result<()> {
    unsafe {
        let u = create()?;
        use windows_sys::Win32::UI::HiDpi::*;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let bar = FindWindowW(wide("GptAks.AccountBar").as_ptr(), std::ptr::null());
        if !bar.is_null() {
            let mut rc = RECT::default();
            GetWindowRect(bar, &mut rc);
            println!(
                "Bar visible={} hit={} position={},{} size={}x{}",
                IsWindowVisible(bar),
                WindowFromPoint(POINT {
                    x: (rc.left + rc.right) / 2,
                    y: (rc.top + rc.bottom) / 2
                }) == bar,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top
            )
        }
        let mut h = GetTopWindow(std::ptr::null_mut());
        while !h.is_null() {
            if IsWindowVisible(h) != 0 && host(h) && IsIconic(h) == 0 {
                let now = Instant::now();
                let (area, title) = locate(&u, h)?.read()?;
                if let Some(p) = area.panel {
                    println!("Card exclusion {}..{}", p.left, p.right);
                }
                if let Some(g) = area.gap {
                    println!(
                        "Row gap x {}..{} y {}..{}",
                        g.left, g.right, g.top, g.bottom
                    );
                }
                let b = area.header;
                let mut client = RECT::default();
                GetWindowRect(h, &mut client);
                println!(
                    "pane header {},{} to {},{} bottom={} dpi={} foreground={} composer={}",
                    b.left,
                    b.top,
                    b.right,
                    b.bottom,
                    client.bottom,
                    GetDpiForWindow(h),
                    GetForegroundWindow() == h,
                    area.editor.is_some()
                );
                let r = area.editor.unwrap_or(b);
                let chat = location::current().context("No local chat")?;
                println!(
                    "Matched={} time={:?} left={} top={}",
                    !title.is_empty() && title == chat.name,
                    now.elapsed(),
                    r.left,
                    r.top
                );
                println!(
                    "editor {}x{} header length {} matches={} aks={} nativeAlias={} effort={}",
                    r.right - r.left,
                    r.bottom - r.top,
                    title.len(),
                    chat.name == title,
                    chat.provider == desktop::PROVIDER,
                    chat.model.starts_with("aks-"),
                    chat.effort
                );
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    Ok(())
}

/// Live check against the running Codex window: prints what "+" would carry.
#[test]
#[ignore = "live Codex window"]
fn reads_live_draft() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};
    unsafe extern "system" fn each(h: HWND, out: isize) -> i32 {
        unsafe {
            if IsWindowVisible(h) != 0 && host(h) {
                *(out as *mut HWND) = h;
                return 0;
            }
        }
        1
    }
    unsafe {
        let mut found: HWND = std::ptr::null_mut();
        EnumWindows(Some(each), &mut found as *mut HWND as isize);
        assert!(!found.is_null(), "Codex window");
        let u = create().unwrap();
        let root = u
            .ElementFromHandle(windows::Win32::Foundation::HWND(found))
            .unwrap();
        let edits = elements(&u, &root, UIA_EditControlTypeId).unwrap();
        for i in 0..edits.Length().unwrap() {
            let el = edits.GetElement(i).unwrap();
            if el
                .CurrentClassName()
                .unwrap()
                .to_string()
                .contains("ProseMirror")
            {
                println!(
                    "draft: {:?} name: {:?} help: {:?}",
                    text_of(&el),
                    el.CurrentName().map(|s| s.to_string()),
                    el.CurrentHelpText().map(|s| s.to_string())
                );
            }
        }
    }
}
