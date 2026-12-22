//! Aks: more copies of Codex, each with its own data folder and its own sign-in.
//!
//! Codex reads `CODEX_ELECTRON_USER_DATA_PATH` (its window data) and `CODEX_HOME` (its login,
//! chats and settings) from the environment. Started through its execution alias, Codex keeps
//! its package identity and our environment, and its single-instance lock is per data folder,
//! so each copy runs beside the main Codex. The folders live outside AppData: a packaged app's
//! AppData writes land in its private copy.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use windows_sys::Win32::System::{ProcessStatus::EnumProcesses, Threading::*};

use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Twin {
    pub id: String,
    pub name: String,
}
/// Key of a copy's limits and plan in the shared maps.
pub fn key(id: &str) -> String {
    format!("twin:{id}")
}
pub fn root() -> Result<PathBuf> {
    Ok(
        PathBuf::from(env::var_os("USERPROFILE").context("Missing Windows profile")?)
            .join(".gpt-aks"),
    )
}
/// A copy's folder; the id comes from a shortcut's command line, so only GPT AKS's own ids pass.
pub fn dir(id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Not an Aks copy."
    );
    Ok(root()?.join(id))
}
pub fn new(name: &str) -> Result<Twin> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 36 && !name.chars().any(char::is_control),
        "Enter a name up to 36 characters."
    );
    let t = Twin {
        id: Uuid::new_v4().simple().to_string(),
        name: name.into(),
    };
    let d = dir(&t.id)?;
    fs::create_dir_all(d.join("home"))?;
    fs::create_dir_all(d.join("data"))?;
    set_name(&t);
    Ok(t)
}
fn alias() -> Result<PathBuf> {
    let p = PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing Windows profile")?)
        .join("Microsoft\\WindowsApps\\chatgpt-desktop.exe");
    ensure!(
        fs::symlink_metadata(&p).is_ok(),
        "Install the ChatGPT (Codex) app from the Microsoft Store first."
    );
    Ok(p)
}
/// Opens a copy, or brings it to the front if it already runs (Codex hands a second start on
/// the same data folder to the running one).
pub fn open(id: &str) -> Result<()> {
    let d = dir(id)?;
    ensure!(d.is_dir(), "This Aks copy was removed.");
    let (home, data) = (d.join("home"), d.join("data"));
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&data)?;
    std::process::Command::new(alias()?)
        .arg(format!("--user-data-dir={}", data.display()))
        .env("CODEX_HOME", &home)
        .env("CODEX_ELECTRON_USER_DATA_PATH", &data)
        .env_remove("CODEX_ACCESS_TOKEN")
        .spawn()
        .context("Codex did not start")?;
    Ok(())
}
/// Opens a copy through its helper, which keeps the copy's windows named while it runs.
pub fn launch(id: &str) -> Result<()> {
    dir(id)?;
    if cfg!(test) {
        return Ok(());
    }
    std::process::Command::new(env::current_exe()?)
        .args(["--twin", id])
        .spawn()
        .context("Aks did not start")?;
    Ok(())
}
/// The copy's own Codex login (access token, account id), read from its login file each time:
/// Codex refreshes it there. Memory only; never saved, logged or shown.
pub fn login(id: &str) -> Option<(String, String)> {
    let f = dir(id).ok()?.join("home").join("auth.json");
    if fs::metadata(&f).ok()?.len() > 1 << 20 {
        return None;
    }
    let v: V = serde_json::from_slice(&fs::read(f).ok()?).ok()?;
    let t = &v["tokens"];
    let token = t["access_token"].as_str()?.to_owned();
    let account = t["account_id"].as_str()?.to_owned();
    (!token.is_empty() && !account.is_empty()).then_some((token, account))
}
/// A process's command line (empty when it cannot be read).
pub unsafe fn command_line(pid: u32) -> String {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            h: HANDLE,
            class: u32,
            buf: *mut u8,
            len: u32,
            ret: *mut u32,
        ) -> i32;
    }
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return String::new();
    }
    let mut buf = vec![0u8; 8192];
    let mut ret = 0;
    // 60: ProcessCommandLineInformation, a UNICODE_STRING followed by its text.
    let ok = NtQueryInformationProcess(h, 60, buf.as_mut_ptr(), buf.len() as u32, &mut ret) >= 0;
    CloseHandle(h);
    if !ok {
        return String::new();
    }
    let len = u16::from_le_bytes([buf[0], buf[1]]) as usize / 2;
    let ptr = usize::from_le_bytes(buf[8..16].try_into().unwrap()) as *const u16;
    let base = buf.as_ptr() as usize;
    if (ptr as usize) < base || ptr as usize + len * 2 > base + buf.len() {
        return String::new();
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}
/// The processes of a copy's Codex and of the tools it started there.
fn processes(id: &str) -> Vec<u32> {
    let Ok(d) = dir(id) else { return vec![] };
    // Its Codex and the tools it started (git in its home) name the copy's folder.
    let needle = d.to_string_lossy().to_lowercase();
    let mut pids = vec![0u32; 4096];
    let mut got = 0;
    unsafe {
        if EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut got) == 0 {
            return vec![];
        }
        pids.truncate(got as usize / 4);
        pids.into_iter()
            .filter(|&p| p != 0 && command_line(p).to_lowercase().contains(&needle))
            .collect()
    }
}
/// Ends a copy's Codex (it keeps running in the tray after its window closes).
fn stop(id: &str) {
    for pid in processes(id) {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 0);
                CloseHandle(h);
            }
        }
    }
    let end = Instant::now() + Duration::from_secs(5);
    while !processes(id).is_empty() && Instant::now() < end {
        thread::sleep(Duration::from_millis(200));
    }
}
/// A file name from a copy's name: no characters Windows forbids.
fn file_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !r#"\/:*?"<>|"#.contains(*c) && !c.is_control())
        .collect();
    let s = s.trim().trim_end_matches('.').trim().to_owned();
    if s.is_empty() { "Aks".into() } else { s }
}
/// Desktop and Start menu shortcuts for a copy (`make`), or their removal. Only a shortcut
/// that opens this copy is ever removed. Values travel in the environment, never in the script.
pub fn shortcuts(t: &Twin, make: bool) -> Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let exe = env::current_exe()?;
    let ico = icon();
    let script = r#"
$s = New-Object -ComObject WScript.Shell
foreach ($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
  foreach ($f in Get-ChildItem -LiteralPath $d -Filter '*.lnk' -ErrorAction SilentlyContinue) {
    $l = $s.CreateShortcut($f.FullName)
    if ($l.Arguments -eq ('--twin ' + $env:HZ_ID)) { Remove-Item -LiteralPath $f.FullName -Force }
  }
  if ($env:HZ_MAKE -eq '1') {
    $l = $s.CreateShortcut((Join-Path $d ($env:HZ_FILE + '.lnk')))
    $l.TargetPath = $env:HZ_EXE
    $l.Arguments = '--twin ' + $env:HZ_ID
    $l.WorkingDirectory = Split-Path -Parent $env:HZ_EXE
    $l.IconLocation = $env:HZ_ICO
    $l.Description = 'GPT AKS: ' + $env:HZ_FILE
    $l.Save()
    $l.FullName
  }
}
"#;
    use std::os::windows::process::CommandExt;
    let out = crate::powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HZ_ID", &t.id)
        .env("HZ_FILE", file_name(&t.name))
        .env("HZ_EXE", &exe)
        .env("HZ_ICO", &ico)
        .env("HZ_MAKE", if make { "1" } else { "0" })
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()?;
    ensure!(
        out.status.success(),
        "Windows could not update the shortcut."
    );
    // Each copy's shortcut gets its own app ID: without one Windows names the app itself
    // after this shortcut (Task Manager showed the app as "Aks 1" with ChatGPT's logo).
    for lnk in String::from_utf8_lossy(&out.stdout).lines() {
        let lnk = lnk.trim();
        if lnk.ends_with(".lnk") {
            unsafe { link_id(Path::new(lnk), &format!("GptAks.Copy.{}", t.id)) }
                .context("Windows could not update the shortcut.")?;
        }
    }
    // The desktop shows a removed shortcut until told that its icons changed.
    unsafe {
        use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
    Ok(())
}
/// The app's own Start menu shortcut, carrying the app ID its process uses: Windows then
/// takes the name and logo for its window (taskbar, Task Manager) from it, not from a cache.
fn app_shortcut(exe: &Path) -> Result<()> {
    // Its own file: Windows keeps showing the old logo for an icon taken from a changed exe.
    // shortcut: a new logo needs a new file name here, or Windows shows the cached one.
    let ico = root()?.join("gpt-aks-cat.ico");
    let _ = fs::remove_file(root()?.join("gpt-aks.ico"));
    fs::create_dir_all(root()?)?;
    fs::write(&ico, crate::mark::aks_ico())?;
    let script = r#"
$s = New-Object -ComObject WScript.Shell
$d = [Environment]::GetFolderPath('Programs')
$l = $s.CreateShortcut((Join-Path $d 'GPT AKS.lnk'))
$l.TargetPath = $env:HZ_EXE
$l.WorkingDirectory = Split-Path -Parent $env:HZ_EXE
$l.IconLocation = $env:HZ_ICO
$l.Description = 'GPT AKS'
$l.Save()
$l.FullName
"#;
    use std::os::windows::process::CommandExt;
    let out = crate::powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HZ_EXE", exe)
        .env("HZ_ICO", &ico)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()?;
    let lnk = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    ensure!(
        out.status.success() && lnk.ends_with(".lnk"),
        "Windows could not make the shortcut."
    );
    unsafe { link_id(Path::new(&lnk), crate::APP_ID) }?;
    Ok(())
}
/// Sets a shortcut's System.AppUserModel.ID.
unsafe fn link_id(lnk: &Path, id: &str) -> windows::core::Result<()> {
    use windows::Win32::{
        Foundation::PROPERTYKEY,
        System::{Com::StructuredStorage::*, Com::*, Variant::VT_LPWSTR},
        UI::Shell::{IShellLinkW, PropertiesSystem::IPropertyStore, ShellLink},
    };
    use windows::core::{Interface, PCWSTR, PWSTR};
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let file: IPersistFile = link.cast()?;
    let path = wide(&lnk.to_string_lossy());
    file.Load(PCWSTR(path.as_ptr()), STGM_READWRITE)?;
    let store: IPropertyStore = link.cast()?;
    let mut text = wide(id);
    let mut pv = PROPVARIANT::default();
    let inner = &mut *pv.Anonymous.Anonymous;
    inner.vt = VT_LPWSTR;
    inner.Anonymous.pwszVal = PWSTR(text.as_mut_ptr());
    // The store copies the text; `text` stays ours, so the variant must not free it.
    let pv = std::mem::ManuallyDrop::new(pv);
    let key = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    store.SetValue(&key, &*pv)?;
    store.Commit()?;
    file.Save(PCWSTR::null(), true)
}
/// Removes a copy (the X's countdown is the confirmation): its Codex is ended, its shortcuts
/// go and its folder goes to the Recycle Bin.
pub fn remove(t: &Twin) -> Result<()> {
    stop(&t.id);
    shortcuts(t, false)?;
    recycle(&dir(&t.id)?)
}
/// Sends a folder to the Recycle Bin.
pub fn recycle(d: &Path) -> Result<()> {
    if d.exists() {
        use windows_sys::Win32::UI::Shell::*;
        let from: Vec<u16> = d.as_os_str().encode_wide().chain([0, 0]).collect();
        // Codex's own helper lets go of its files a moment after Codex ends: a few tries.
        for _ in 0..8 {
            let mut op = SHFILEOPSTRUCTW {
                wFunc: FO_DELETE,
                pFrom: from.as_ptr(),
                fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
                ..unsafe { std::mem::zeroed() }
            };
            let r = unsafe { SHFileOperationW(&mut op) };
            if (r == 0 && op.fAnyOperationsAborted == 0) || !d.exists() {
                break;
            }
            thread::sleep(Duration::from_secs(1));
        }
        ensure!(
            !d.exists(),
            "Windows could not remove the folder. Try again in a moment."
        );
    }
    Ok(())
}
use std::os::windows::ffi::OsStrExt;

/// ChatGPT's own app icon (`path,0`) for a copy's shortcuts: a copy of the
/// installed ChatGPT's `icon-chatgpt.ico`, kept here so a ChatGPT update cannot move it.
/// ChatGPT's own app icon for the taskbar's theme (black knot on light, white on dark), so a
/// copy's shortcut looks like the real ChatGPT's.
fn icon() -> String {
    let name = if light_taskbar() {
        "chatgpt-app-light.ico"
    } else {
        "chatgpt-app-dark.ico"
    };
    let file = root().map(|r| r.join(name));
    if let Ok(f) = &file
        && (f.exists() || copy_icon(f).is_some())
    {
        return format!("{},0", f.display());
    }
    let exe = env::current_exe().unwrap_or_default();
    format!("{},0", exe.display())
}
fn copy_icon(file: &Path) -> Option<()> {
    let from = crate::desktop::codex_exe()
        .ok()?
        .parent()?
        .join(file.file_name()?);
    fs::create_dir_all(file.parent()?).ok()?;
    fs::copy(from, file).ok()?;
    // Icon files of earlier versions.
    for old in [
        "chatgpt-app.ico",
        "chatgpt.ico",
        "chatgpt-light.ico",
        "chatgpt-tile.ico",
    ] {
        let _ = fs::remove_file(file.with_file_name(old));
    }
    Some(())
}
fn light_taskbar() -> bool {
    light_theme("SystemUsesLightTheme") == Some(true)
}
/// A Windows light/dark setting: is it light? None when it was never set.
pub fn light_theme(name: &str) -> Option<bool> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let key = crate::wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val = crate::wide(name);
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut v as *mut u32).cast(),
            &mut n,
        )
    };
    (r == 0).then_some(v == 1)
}
/// Makes every copy's shortcuts again when the app's path, name or icon changed since they were
/// made (remembered in `shortcuts.txt`).
pub fn refresh_shortcuts(list: &[Twin]) {
    let (Ok(r), Ok(exe)) = (root(), env::current_exe()) else {
        return;
    };
    let stamp = format!("{}|{}|aks-cat", exe.display(), icon());
    let f = r.join("shortcuts.txt");
    if fs::read_to_string(&f).ok().as_deref() == Some(stamp.as_str()) {
        return;
    }
    if app_shortcut(&exe).is_ok() && list.iter().all(|t| shortcuts(t, true).is_ok()) {
        let _ = fs::write(f, stamp);
    }
}
/// The copy's name for its windows, beside its folder: the shortcut's helper reads it there
/// (GPT AKS's own list is encrypted).
pub fn set_name(t: &Twin) {
    if let Ok(d) = dir(&t.id) {
        let f = d.join("name.txt");
        if fs::read_to_string(&f).ok().as_deref() != Some(t.name.as_str()) {
            let _ = fs::write(f, &t.name);
        }
    }
}
fn name_of(id: &str) -> String {
    dir(id)
        .ok()
        .and_then(|d| fs::read_to_string(d.join("name.txt")).ok())
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(36)
                .collect::<String>()
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Aks".into())
}
/// The copy's Codex itself (the process that owns its windows), not its helpers.
fn main_pid(id: &str) -> Option<u32> {
    processes(id)
        .into_iter()
        .find(|&p| unsafe { !command_line(p).contains("--type=") })
}
/// A running process.
struct Proc {
    pid: u32,
    parent: u32,
    skydive: bool,
    chatgpt: bool,
}
fn all_processes() -> Vec<Proc> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut found = vec![];
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..std::mem::zeroed()
        };
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            found.push(Proc {
                pid: e.th32ProcessID,
                parent: e.th32ParentProcessID,
                skydive: name.eq_ignore_ascii_case("skydive.exe"),
                chatgpt: name.eq_ignore_ascii_case("chatgpt.exe"),
            });
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    found
}
/// Every running Skydive: its process and the ChatGPT that opened it.
fn skydives() -> Vec<(u32, u32)> {
    all_processes()
        .iter()
        .filter(|p| p.skydive)
        .map(|p| (p.pid, p.parent))
        .collect()
}
/// `root` and every process below it, leaving out Skydive and what Skydive started.
fn without_skydive(all: &[Proc], root: u32) -> Vec<u32> {
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        for p in all {
            if p.parent == found[i] && !p.skydive && !found.contains(&p.pid) {
                found.push(p.pid)
            }
        }
        i += 1
    }
    found
}
/// Every running ChatGPT itself, not the processes it started.
fn chatgpts(all: &[Proc]) -> Vec<u32> {
    let is = |pid| all.iter().any(|p| p.chatgpt && p.pid == pid);
    all.iter()
        .filter(|p| p.chatgpt && !is(p.parent))
        .map(|p| p.pid)
        .collect()
}
/// What a ChatGPT did since the last look.
#[derive(Default)]
struct Idle {
    pid: u32,
    /// Processor time it and its processes had used, in 100 ns.
    cpu: u64,
    /// It was hidden at the last look too, so `cpu` covers hidden time only.
    hidden: bool,
    /// Looks left before its memory is taken again.
    wait: u32,
}
impl Idle {
    /// Whether to take its memory back now: hidden and nearly still since the last look (a
    /// hidden ChatGPT at rest uses about 0.15 s in 30 s; a task or a build far more).
    fn due(&mut self, cpu: u64, hidden: bool, answering: bool) -> bool {
        const STILL: u64 = 10_000_000; // 1 s
        let still = cpu.saturating_sub(self.cpu) < STILL && !answering;
        let rest = hidden && self.hidden && still;
        (self.cpu, self.hidden) = (cpu, hidden);
        self.wait = if hidden {
            self.wait.saturating_sub(1)
        } else {
            0
        };
        if !rest || self.wait > 0 {
            return false;
        }
        self.wait = 10;
        true
    }
}
/// Processor time a process has used, in 100 ns (0 when it cannot be read).
unsafe fn cpu_time(pid: u32) -> u64 {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return 0;
    }
    let mut t = [windows_sys::Win32::Foundation::FILETIME::default(); 4];
    let [a, b, kernel, user] = &mut t;
    let ok = GetProcessTimes(h, a, b, kernel, user) != 0;
    CloseHandle(h);
    if !ok {
        return 0;
    }
    [t[2], t[3]]
        .iter()
        .map(|f| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64)
        .sum()
}
/// A ChatGPT whose window is closed or minimized and that has nothing to do keeps hundreds of
/// MB: Windows takes the idle part back and nothing is ended (it fetches back what it uses).
/// Runs 30-60 s after it went idle, then every 5 minutes while it stays so. Skydive's own
/// memory is left alone. `answering`: a chat is being answered through the relay.
pub fn save_memory(answering: impl Fn() -> bool) {
    use windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet;
    let mut seen: Vec<Idle> = vec![];
    loop {
        thread::sleep(Duration::from_secs(30));
        let all = all_processes();
        let roots = chatgpts(&all);
        seen.retain(|s| roots.contains(&s.pid));
        for root in roots {
            let tree = without_skydive(&all, root);
            let cpu = tree.iter().map(|&p| unsafe { cpu_time(p) }).sum();
            let on_screen = |&h: &HWND| unsafe { IsIconic(h) == 0 };
            let hidden = !unsafe { app_windows(root) }.iter().any(on_screen);
            let Some(s) = seen.iter_mut().find(|s| s.pid == root) else {
                seen.push(Idle {
                    pid: root,
                    cpu,
                    hidden,
                    wait: 0,
                });
                continue;
            };
            if !s.due(cpu, hidden, answering()) {
                continue;
            }
            for pid in tree {
                unsafe {
                    let h = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                        0,
                        pid,
                    );
                    if !h.is_null() {
                        EmptyWorkingSet(h);
                        CloseHandle(h);
                    }
                }
            }
        }
    }
}
/// Whether this ChatGPT runs a Skydive.
fn skydive_of(pid: u32) -> bool {
    skydives().iter().any(|s| s.1 == pid)
}
unsafe fn app_windows(pid: u32) -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, l: isize) -> i32 {
        let (pid, out) = &mut *(l as *mut (u32, Vec<HWND>));
        let mut p = 0;
        GetWindowThreadProcessId(h, &mut p);
        if p == *pid && app_window(h) {
            out.push(h)
        }
        1
    }
    let mut st = (pid, Vec::new());
    EnumWindows(Some(each), &mut st as *mut _ as isize);
    st.1
}
unsafe fn app_window(h: HWND) -> bool {
    IsWindowVisible(h) != 0
        && GetWindow(h, GW_OWNER).is_null()
        && GetAncestor(h, GA_ROOT) == h
        && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0
}
/// Puts the copy's name on its window (Codex sets "ChatGPT"). The window keeps ChatGPT's own
/// app identity, so on the taskbar and in Task Manager it stays with ChatGPT.
unsafe fn dress(h: HWND, name: &str) {
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), 128);
    if String::from_utf16_lossy(&buf[..n.max(0) as usize]) != name {
        let mut r = 0;
        SendMessageTimeoutW(
            h,
            WM_SETTEXT,
            0,
            wide(name).as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            500,
            &mut r,
        );
    }
}
/// After a rename: the running copy's windows take the new name.
pub fn retitle(t: &Twin) {
    set_name(t);
    if let Some(pid) = main_pid(&t.id) {
        unsafe {
            for h in app_windows(pid) {
                dress(h, &t.name)
            }
        }
    }
}
/// What the helper watching a copy needs inside its window-event callback.
struct Watch {
    id: String,
    pid: u32,
    /// When each window's title was last put back (Codex may set its own again).
    fixed: Vec<(isize, Instant)>,
}
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
unsafe extern "system" fn window_event(
    _: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
    _: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != 0 || child != 0 || !app_window(h) {
        return;
    }
    let mut w = WATCH.lock().unwrap();
    let Some(w) = w.as_mut() else { return };
    let mut p = 0;
    GetWindowThreadProcessId(h, &mut p);
    if p != w.pid {
        return;
    }
    // A Codex that rewrites its title as fast as it is put back would make a loop: once a
    // quarter second at most (the 2-second check catches the rest).
    w.fixed
        .retain(|(_, at)| at.elapsed() < Duration::from_secs(2));
    if w.fixed
        .iter()
        .any(|(x, at)| *x == h as isize && at.elapsed() < Duration::from_millis(250))
    {
        return;
    }
    w.fixed.push((h as isize, Instant::now()));
    dress(h, &name_of(&w.id));
}
/// The shortcut's helper: opens the copy, then stays (asleep) while it runs to keep its window
/// named, and ends the copy when its window and its Skydive are closed. One helper
/// per copy; it ends with the copy.
pub fn watch(id: &str) -> Result<()> {
    use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
    dir(id)?;
    let lock = unsafe {
        let m = CreateMutexW(
            null(),
            0,
            wide(&format!("Local\\GptAks.Copy.{id}")).as_ptr(),
        );
        if !m.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(m);
            // Another helper watches this copy: just bring it up.
            return open(id);
        }
        m
    };
    open(id)?;
    let end = Instant::now() + Duration::from_secs(90);
    let pid = loop {
        if let Some(p) = main_pid(id) {
            break p;
        }
        ensure!(Instant::now() < end, "This Aks did not open.");
        thread::sleep(Duration::from_millis(400));
    };
    unsafe {
        *WATCH.lock().unwrap() = Some(Watch {
            id: id.into(),
            pid,
            fixed: vec![],
        });
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        ensure!(!process.is_null(), "This Aks closed.");
        // Events from this copy alone: a window shown, a title changed.
        let hooks = [EVENT_OBJECT_SHOW, EVENT_OBJECT_NAMECHANGE].map(|e| {
            SetWinEventHook(
                e,
                e,
                null_mut(),
                Some(window_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        });
        for h in app_windows(pid) {
            dress(h, &name_of(id))
        }
        // Titles Codex puts back faster than the hooks may answer (see `window_event`).
        SetTimer(null_mut(), 0, 2000, None);
        // Asleep from here on: give back the memory starting up used.
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        let mut msg = MSG::default();
        // Codex stays in the tray after its window closes; a copy is ended instead, once it had a
        // window or a Skydive and two checks in a row (2-4 s) find neither.
        let (mut seen, mut gone) = (false, 0);
        loop {
            let r = MsgWaitForMultipleObjects(1, &process, 0, INFINITE, QS_ALLINPUT);
            if r == WAIT_OBJECT_0 {
                break;
            }
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_TIMER {
                    // Windows shown before the hooks, or titles put back by Codex.
                    let name = name_of(id);
                    let wins = app_windows(pid);
                    for &h in &wins {
                        dress(h, &name)
                    }
                    let used = !wins.is_empty() || skydive_of(pid);
                    seen |= used;
                    gone = if used { 0 } else { gone + 1 };
                    if seen && gone >= 2 {
                        stop(id);
                    }
                }
                DispatchMessageW(&msg);
            }
        }
        for h in hooks {
            UnhookWinEvent(h);
        }
        CloseHandle(process);
        CloseHandle(lock);
    }
    Ok(())
}

#[test]
fn copy_ids_and_names_are_checked() {
    assert!(
        dir("../../windows").is_err(),
        "a path from a shortcut is refused"
    );
    assert!(dir("0123456789abcdef0123456789abcdef").is_ok());
    assert_eq!(file_name("My: \"copy\"?"), "My copy");
    assert_eq!(file_name("..."), "Aks");
    assert!(new("").is_err(), "a copy needs a name");
}
#[test]
fn memory_is_taken_only_from_an_idle_hidden_chatgpt() {
    let p = |pid, parent, name: &str| Proc {
        pid,
        parent,
        skydive: name == "skydive",
        chatgpt: name == "chatgpt",
    };
    // 1 ChatGPT: 2 its page, 3 below that; 4 Skydive with its own helper 5; 6 another app;
    // 7 a copy's ChatGPT, opened by that app.
    let all = [
        p(1, 0, "chatgpt"),
        p(2, 1, "chatgpt"),
        p(3, 2, "codex"),
        p(4, 1, "skydive"),
        p(5, 4, "codex"),
        p(6, 0, "copies"),
        p(7, 6, "chatgpt"),
    ];
    assert_eq!(chatgpts(&all), [1, 7]);
    assert_eq!(without_skydive(&all, 1), [1, 2, 3]);

    let sec = 10_000_000;
    let mut s = Idle::default();
    assert!(!s.due(0, false, false), "on screen");
    assert!(!s.due(0, true, false), "only just hidden");
    assert!(!s.due(5 * sec, true, false), "working");
    assert!(!s.due(5 * sec, true, true), "a chat is being answered");
    assert!(s.due(5 * sec + 1, true, false), "idle");
    for _ in 0..9 {
        assert!(!s.due(5 * sec + 1, true, false), "not again at once");
    }
    assert!(s.due(5 * sec + 1, true, false), "again after 5 minutes");
    s.due(5 * sec + 1, false, false);
    s.due(5 * sec + 1, true, false);
    assert!(s.due(5 * sec + 1, true, false), "used, then hidden again");
}
