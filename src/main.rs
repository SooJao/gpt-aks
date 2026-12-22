#![windows_subsystem = "windows"]
mod anchor;
mod auth;
mod bridge;
mod chooser;
mod desktop;
mod fx;
mod intro;
mod location;
mod location_bar;
mod mark;
mod picker;
mod relay;
mod tray;
mod twins;
mod ui;
mod uninstall;
mod usage;
mod vault;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use vault::*;
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
type Shared = Arc<App>;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn open(s: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let ok = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide(s).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        ok as usize > 32,
        "Windows could not open the link. Check your default app."
    );
    Ok(())
}
/// Windows' own PowerShell. By name alone, a `powershell.exe` put beside this app would run instead.
fn powershell() -> std::process::Command {
    let root = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    std::process::Command::new(
        PathBuf::from(root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"),
    )
}
#[test]
fn powershell_is_windows_own() {
    assert!(Path::new(powershell().get_program()).is_file());
}
/// The app's name where a person reads it.
const NAME: &str = "GPT AKS \u{639}\u{6a9}\u{633}";
/// The app's ID: its process and its Start menu shortcut carry it.
const APP_ID: &str = "GptAks.App";
fn main() {
    if env::args().nth(1).as_deref() == Some("--twin") {
        // A copy's shortcut (or the window's list): open that copy and keep its window named while
        // it runs, without GPT AKS's window.
        if let Err(e) = twins::watch(&env::args().nth(2).unwrap_or_default()) {
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    wide(&format!("{e:#}")).as_ptr(),
                    wide(NAME).as_ptr(),
                    MB_ICONERROR,
                );
            }
        }
        return;
    }
    if env::args().nth(1).as_deref() == Some("--relay-status") {
        println!(
            "{}",
            relay::status().unwrap_or_else(|_| "GPT AKS unavailable".into())
        );
        return;
    }
    if env::args().nth(1).as_deref() == Some("--check-anchor") {
        if let Err(e) = anchor::probe() {
            println!("{e}");
        }
        return;
    }
    if env::args().nth(1).as_deref() == Some("--usage") {
        // A window app has no console: the report goes to the file named after the flag.
        let report = usage::cli().unwrap_or_else(|e| format!("{e:#}"));
        if let Some(file) = env::args().nth(2) {
            let _ = fs::write(file, report);
        }
        return;
    }
    if env::args().nth(1).as_deref() == Some("--hook") {
        picker::hook();
        return;
    }
    if env::args().nth(1).as_deref() == Some("--credential") {
        if desktop::credential().is_err() {
            std::process::exit(1)
        }
        return;
    }
    if env::args().nth(1).as_deref() == Some("--uninstall") {
        if let Err(e) = uninstall::run() {
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    wide(&format!("GPT AKS was not uninstalled.\n\n{e:#}")).as_ptr(),
                    wide(NAME).as_ptr(),
                    MB_ICONERROR,
                );
            }
        }
        return;
    }
    // The app's own ID: its window groups and shows as GPT AKS, whatever Windows cached
    // for this exe while copies of ChatGPT pointed back at it.
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            wide(APP_ID).as_ptr(),
        );
    }
    if let Err(e) = run() {
        // The background relay has no visible desktop: a message box there would wait forever.
        if env::args().nth(1).as_deref() == Some("--relay") {
            std::process::exit(1);
        }
        if env::args().nth(1).as_deref() == Some("--relay-trial") {
            println!("Trial stopped: {e}");
            std::process::exit(1);
        }
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(&format!("{e:#}")).as_ptr(),
                wide(NAME).as_ptr(),
                MB_ICONERROR,
            );
        }
    }
}
fn run() -> Result<()> {
    let mode = env::args().nth(1).unwrap_or_default();
    if mode == "--restore-default" {
        return relay::restore();
    }
    let root = vault::folder()?;
    fs::create_dir_all(&root)?;
    let _guard = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("active.lock"))?;
    let headless = mode == "--relay";
    // A normal launch runs the relay too, so account switching survives GPT AKS restarts.
    let relay_mode = mode.is_empty() || mode == "--relay-test" || headless;
    if _guard.try_lock().is_err() {
        if headless {
            return Ok(());
        }
        // Only a background relay (window closed) waits on the handover event.
        let mut locked = false;
        if relay::ask_handover() {
            let end = Instant::now() + Duration::from_secs(20);
            while !locked && Instant::now() < end {
                thread::sleep(Duration::from_millis(100));
                locked = _guard.try_lock().is_ok();
            }
        }
        ensure!(locked, "GPT AKS is already open. Use its existing window.");
    }
    // A crash during a sign-in could leave its login file here; the lock says nobody uses it now.
    let _ = fs::remove_dir_all(root.join("login"));
    let keep = relay_mode && relay::hook_ready();
    if relay_mode && !keep {
        relay::restore()?;
    }
    let mut store = Vault::load(root)?;
    vault::import_basalt(&mut store);
    let listener = std::net::TcpListener::bind(("127.0.0.1", store.data.port))
        .context("The GPT AKS local port is busy. Close the other copy first.")?;
    let (send, recv) = mpsc::channel();
    let app = Arc::new(App {
        db: Mutex::new(store),
        send,
        win: Default::default(),
        stop_login: AtomicBool::new(false),
        session: auth::random()?,
        refresh: Mutex::new(()),
        active: Default::default(),
        picker: Default::default(),
    });
    app.db.lock().unwrap().save()?;
    desktop::publish(&app)?;
    bridge::start(listener, app.clone());
    if !headless && mode != "--relay-trial" {
        let a = app.clone();
        std::thread::spawn(move || auth::refresh_all(&a));
    }
    if mode == "--relay-trial" {
        let url = relay::enable(&app)?;
        return desktop::live(&app, &url);
    }
    if !relay_mode {
        return ui::run(app, recv);
    }
    let installed = if keep {
        relay::install_kept(&app)
    } else {
        relay::install(&app)
    };
    if let Err(e) = installed {
        app.db.lock().unwrap().data.relay = None;
        if headless {
            return Err(e);
        }
        app.post(Event::Alert(format!("Account switching is off: {e}")));
        return ui::run(app, recv);
    }
    let result = if headless {
        drop(recv);
        Ok(())
    } else {
        ui::run(app.clone(), recv)
    };
    // Asked again: the hook may have been trusted while the window was open.
    if keep || relay::hook_ready() {
        // The line stays, so the window can open later in a running Codex.
        // Chats keep the accounts they already had.
        app.db.lock().unwrap().data.background = true;
        tray::show();
        relay::background(&app);
        tray::hide();
    } else {
        relay::restore()?;
    }
    result
}
struct App {
    picker: Mutex<()>,
    db: Mutex<Vault>,
    send: mpsc::Sender<Event>,
    win: std::sync::atomic::AtomicIsize,
    stop_login: AtomicBool,
    session: String,
    refresh: Mutex<()>,
    active: std::sync::atomic::AtomicUsize,
}
enum Event {
    Done(Result<String>),
    Alert(String),
    /// Routine relay log (a request went through): printed in trials, never shown in the window.
    Trace(String),
    /// Something shown in the window changed (plan limits).
    Redraw,
}
impl App {
    fn post(&self, event: Event) {
        if env::args().nth(1).as_deref() == Some("--relay-trial")
            && let Event::Alert(t) | Event::Trace(t) = &event
        {
            if t.starts_with("Default") {
                println!("Native HTTPS {}", t.split_whitespace().last().unwrap_or(""));
            } else if t.starts_with("Accepted") {
                println!("Plan HTTPS 200");
            } else {
                println!("Plan notice");
            }
        }
        let _ = self.send.send(event);
        let h = self.win.load(Ordering::Acquire);
        if h != 0 {
            unsafe {
                PostMessageW(h as HWND, WM_APP + 1, 0, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests;
