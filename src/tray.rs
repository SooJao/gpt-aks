//! The tray icon while the window is closed and the app keeps relaying for Codex: a click opens
//! the window again, its menu can also quit for good.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::*;

/// Set by the menu's Quit: the background relay ends.
pub static QUIT: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
const CALLBACK: u32 = WM_APP + 7;
const OPEN: usize = 1;
const EXIT: usize = 2;

pub fn show() {
    thread::spawn(|| unsafe { run() });
}
/// Takes the icon away (before the process ends, or it lingers until hovered).
pub fn hide() {
    let h = WINDOW.swap(0, Ordering::AcqRel);
    if h != 0 {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &icon(h as HWND));
        }
    }
}
unsafe fn icon(h: HWND) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = std::mem::zeroed();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = h;
    n.uID = 1;
    n
}
unsafe fn run() {
    let inst = GetModuleHandleW(null());
    let class = wide("GptAks.Tray");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst,
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    });
    // A hidden popup (never shown): the menu needs a window that can come to the front.
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        inst,
        null(),
    );
    if h.is_null() {
        return;
    }
    let mut n = icon(h);
    n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    n.uCallbackMessage = CALLBACK;
    n.hIcon = LoadIconW(inst, 1usize as _);
    let tip = wide("GPT AKS is running for ChatGPT. Click to open.");
    n.szTip[..tip.len().min(127)].copy_from_slice(&tip[..tip.len().min(127)]);
    if Shell_NotifyIconW(NIM_ADD, &n) == 0 {
        DestroyWindow(h);
        return;
    }
    WINDOW.store(h as isize, Ordering::Release);
    let mut msg = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        DispatchMessageW(&msg);
    }
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    if m == CALLBACK {
        match (l & 0xffff) as u32 {
            WM_LBUTTONUP => open(),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, OPEN, wide("Open GPT AKS").as_ptr());
                AppendMenuW(menu, MF_STRING, EXIT, wide("Quit").as_ptr());
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                SetForegroundWindow(h);
                let pick = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    p.x,
                    p.y,
                    0,
                    h,
                    null(),
                );
                DestroyMenu(menu);
                match pick as usize {
                    OPEN => open(),
                    EXIT => {
                        hide();
                        QUIT.store(true, Ordering::Release);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        return 0;
    }
    DefWindowProcW(h, m, w, l)
}
/// A normal launch: it asks this background relay to hand over and opens the window.
fn open() {
    if let Ok(exe) = env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
}
