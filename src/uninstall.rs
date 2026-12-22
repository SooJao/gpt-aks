//! GPT AKS in Windows' Installed apps list, and what its Uninstall does. The app is one EXE
//! without an installer, so it writes its own entry when it opens.
use super::*;
use std::os::windows::process::CommandExt;
use windows_sys::Win32::System::{ProcessStatus::EnumProcesses, Registry::*, Threading::*};

const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\GPT AKS";
const PLUGIN: &str = "gpt-aks@gpt-aks-local";
const NO_WINDOW: u32 = 0x0800_0000;

fn command(exe: &Path) -> String {
    format!("\"{}\" --uninstall", exe.display())
}
/// Writes the list entry (for this Windows user only, so no admin rights are needed).
pub fn register() -> Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let exe = env::current_exe()?;
    let icon = twins::root()?.join("gpt-aks-cat.ico");
    let text = |name: &str, value: &str| {
        let v = wide(value);
        set(name, REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2)
    };
    let number = |name: &str, v: u32| set(name, REG_DWORD, (&raw const v).cast(), 4);
    text("DisplayName", NAME)?;
    text("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    text("Publisher", "SooJao")?;
    text("DisplayIcon", &icon.to_string_lossy())?;
    text("URLInfoAbout", "https://github.com/SooJao/gpt-aks")?;
    text("UninstallString", &command(&exe))?;
    number("EstimatedSize", (fs::metadata(&exe)?.len() / 1024) as u32)?;
    number("NoModify", 1)?;
    number("NoRepair", 1)
}
fn set(name: &str, kind: u32, data: *const core::ffi::c_void, len: u32) -> Result<()> {
    let (key, name) = (wide(KEY), wide(name));
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            kind,
            data,
            len,
        )
    };
    ensure!(r == 0, "Windows could not list the app (error {r}).");
    Ok(())
}
/// Removes the entry, unless it belongs to another copy of the EXE.
fn unregister(exe: &Path) {
    let (key, name) = (wide(KEY), wide("UninstallString"));
    let mut buf = [0u16; 1024];
    let mut len = size_of_val(&buf) as u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        );
        let found = String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]);
        if r == 0 && found.trim_end_matches('\0') == command(exe) {
            RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
        }
    }
}
fn say(text: &str, kind: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide(text).as_ptr(),
            wide(NAME).as_ptr(),
            kind | MB_SETFOREGROUND | MB_TOPMOST,
        )
    }
}
/// A debug build can be tried beside the real ChatGPT and GPT AKS without touching them.
fn trial() -> bool {
    cfg!(debug_assertions) && env::var_os("GPT_AKS_TEST_CLOSED").is_some()
}
/// Settings > Apps > GPT AKS > Uninstall.
pub fn run() -> Result<()> {
    if !picker::confirm(
        NAME,
        "Uninstall GPT AKS?\n\nChatGPT goes back to its own settings. Your ChatGPT chats stay.",
    ) {
        return Ok(());
    }
    // An open ChatGPT keeps the relay's address until it restarts: its messages would fail.
    while !trial() && relay::codex_started().is_some() {
        let again = say(
            "Close ChatGPT and its Aks copies first: right-click each ChatGPT icon next to the clock, then Quit.\n\nThen press Retry.",
            MB_RETRYCANCEL | MB_ICONWARNING,
        );
        if again != IDRETRY {
            return Ok(());
        }
    }
    let (data, copies) = (vault::folder()?, twins::root()?);
    let wipe = picker::confirm(
        NAME,
        "Also delete your saved accounts and the Aks copies with their chats?\n\nYes: they go to the Recycle Bin.\nNo: they stay, for when you use GPT AKS again.",
    );
    let exe = env::current_exe()?;
    stop_others(&exe);
    // ChatGPT's settings come first: if they cannot be put back, nothing else is removed.
    let home = desktop::home()?;
    relay::restore()?;
    if desktop::connected() {
        desktop::configure(&home, 0, false, &exe)?;
    }
    remove_plugin(&home)?;
    shortcuts(&exe)?;
    // Without it the next GPT AKS makes its shortcuts again.
    let _ = fs::remove_file(copies.join("shortcuts.txt"));
    let mut left = String::new();
    if wipe {
        for d in [&data, &copies] {
            if twins::recycle(d).is_err() {
                left += &format!("\n\nWindows could not remove {}.", d.display());
            }
        }
    }
    unregister(&exe);
    say(
        &format!("GPT AKS was uninstalled. Its EXE goes to the Recycle Bin.{left}"),
        MB_OK | MB_ICONINFORMATION,
    );
    recycle_exe(&exe)
}
/// Ends this EXE's other processes: its window, the background relay and the copies' helpers.
fn stop_others(exe: &Path) {
    let others = || unsafe {
        let mut pids = vec![0u32; 4096];
        let mut used = 0;
        EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut used);
        pids.truncate(used as usize / 4);
        pids.retain(|&pid| {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() || pid == GetCurrentProcessId() {
                CloseHandle(p);
                return false;
            }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n) != 0;
            CloseHandle(p);
            ok && String::from_utf16_lossy(&buf[..n as usize])
                .eq_ignore_ascii_case(&exe.to_string_lossy())
        });
        pids
    };
    if others().is_empty() {
        return;
    }
    // The background relay ends by itself when asked, and takes its tray icon away.
    if !trial() {
        relay::ask_handover();
    }
    let end = Instant::now() + Duration::from_secs(3);
    while !others().is_empty() && Instant::now() < end {
        thread::sleep(Duration::from_millis(200));
    }
    for pid in others() {
        unsafe {
            let p = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if !p.is_null() {
                TerminateProcess(p, 0);
                WaitForSingleObject(p, 3000);
                CloseHandle(p);
            }
        }
    }
}
/// Codex's own command removes the plugin; the hook's trust stays behind in the settings, and
/// GPT AKS would take it for a working hook if it is used again.
fn remove_plugin(home: &Path) -> Result<()> {
    let path = home.join("config.toml");
    let read = || fs::read_to_string(&path).unwrap_or_default();
    if read().contains(PLUGIN) {
        let codex = desktop::codex_exe()?;
        for args in [
            &["plugin", "remove", PLUGIN][..],
            &["plugin", "marketplace", "remove", "gpt-aks-local"],
        ] {
            // The settings below tell whether it worked.
            let _ = std::process::Command::new(&codex)
                .args(args)
                .creation_flags(NO_WINDOW)
                .output();
        }
    }
    let before = read();
    let after = without_trust(&before);
    if after != before {
        let parse = |t: &str| toml::from_str::<toml::Table>(t.trim_start_matches('\u{feff}'));
        ensure!(
            parse(&after).is_ok(),
            "Could not safely change Codex settings."
        );
        atomic(&path, after.as_bytes())?;
    }
    ensure!(
        !after.contains(&format!("[plugins.\"{PLUGIN}\"]")),
        "Codex could not remove the GPT AKS plugin. Remove it in ChatGPT's settings, then try again."
    );
    Ok(())
}
/// The settings without the trust of GPT AKS's hook.
fn without_trust(config: &str) -> String {
    let mut ours = false;
    config
        .split_inclusive('\n')
        .filter(|line| {
            let l = line.trim();
            if l.starts_with('[') {
                ours = l.starts_with(&format!("[hooks.state.\"{PLUGIN}:"));
            } else if l.is_empty() || l.starts_with('#') {
                ours = false;
            }
            !ours
        })
        .collect()
}
/// Removes every shortcut that opens this EXE. The path travels in the environment.
fn shortcuts(exe: &Path) -> Result<()> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$s = New-Object -ComObject WScript.Shell
foreach ($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
  if (-not $d) { continue } # a Windows profile without that folder
  foreach ($f in Get-ChildItem -LiteralPath $d -Filter '*.lnk') {
    if ($s.CreateShortcut($f.FullName).TargetPath -eq $env:HZ_EXE) { Remove-Item -LiteralPath $f.FullName -Force }
  }
}
"#;
    let ok = powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HZ_EXE", exe)
        .creation_flags(NO_WINDOW)
        .status()?
        .success();
    ensure!(ok, "Windows could not remove the shortcuts.");
    Ok(())
}
/// A running EXE cannot be removed: PowerShell does it once this process has ended. Only the
/// EXE goes, never its folder: the user may keep other files there.
fn recycle_exe(exe: &Path) -> Result<()> {
    let script = r#"
Wait-Process -Id $env:HZ_PID -Timeout 30 -ErrorAction SilentlyContinue
Add-Type -AssemblyName Microsoft.VisualBasic
[Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($env:HZ_EXE, 'OnlyErrorDialogs', 'SendToRecycleBin')
"#;
    powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HZ_EXE", exe)
        .env("HZ_PID", std::process::id().to_string())
        .creation_flags(NO_WINDOW)
        .spawn()?;
    Ok(())
}
#[test]
fn only_our_hook_trust_goes() {
    let ours = "[hooks.state.\"gpt-aks@gpt-aks-local:hooks/hooks.json:user_prompt_submit:0:0\"]\ntrusted_hash = \"a\"\n";
    let other = "[hooks.state.\"other@x:hooks.json:stop:0:0\"]\ntrusted_hash = \"b\"\n";
    let rest = "\n# note\n[features]\nmemories = true\n";
    assert_eq!(
        without_trust(&format!("model = \"m\"\n{ours}{other}{rest}")),
        format!("model = \"m\"\n{other}{rest}")
    );
    assert_eq!(
        without_trust(&format!("{other}{ours}{rest}")),
        format!("{other}{rest}")
    );
}
