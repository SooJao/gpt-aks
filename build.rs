use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/mark.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("app.ico"), aks_ico()).unwrap();
    // The name Task Manager and the taskbar show for the exe (without it Windows took one it had
    // cached for this path: a copy's "Aks 1" and ChatGPT's logo).
    let version = r#"1 VERSIONINFO
FILEVERSION 1,1,0,0
PRODUCTVERSION 1,1,0,0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", L"GPT AKS \x0639\x06a9\x0633"
      VALUE "ProductName", L"GPT AKS \x0639\x06a9\x0633"
      VALUE "OriginalFilename", "GPT AKS.exe"
      VALUE "FileVersion", "1.1.0.0"
      VALUE "ProductVersion", "1.1.0.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#;
    fs::write(
        out.join("app.rc"),
        format!("1 ICON \"app.ico\"\r\n{}", version.replace('\n', "\r\n")),
    )
    .unwrap();
    let sdk = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join("Windows Kits/10/bin");
    let rc = fs::read_dir(sdk)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("x64/rc.exe"))
        .filter(|p| p.exists())
        .max()
        .expect("Windows SDK required");
    assert!(
        Command::new(rc)
            .current_dir(&out)
            .args(["/nologo", "app.rc"])
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-arg={}", out.join("app.res").display());
    // Windows' own DLLs come from System32 only, never from a file put beside the EXE.
    println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
}

include!("src/mark.rs");
