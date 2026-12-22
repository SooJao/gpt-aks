use super::*;
use windows_sys::Win32::{Security::Cryptography::*, Storage::FileSystem::*};

pub fn folder() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("APPDATA").context("Missing Windows profile")?).join("GPT AKS"))
}
pub fn crypt(data: &[u8], lock: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr() as _,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    use std::ptr::null;
    unsafe {
        let ok = if lock {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(
            ok != 0,
            "Windows could not unlock the GPT AKS vault. Use the original Windows user."
        );
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(out.pbData as _);
        Ok(bytes)
    }
}
pub fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let t = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let mut f = fs::File::create_new(&t)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    let ok = unsafe {
        MoveFileExW(
            wide(&t.to_string_lossy()).as_ptr(),
            wide(&path.to_string_lossy()).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_file(t);
        return Err(err.into());
    }
    Ok(())
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Route {
    pub native: String,
    pub target: String,
    pub effort: String,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Store {
    #[serde(skip)]
    pub relay: Option<String>,
    #[serde(skip)]
    pub native: std::collections::HashMap<Uuid, Route>,
    #[serde(skip)]
    pub seen: std::collections::HashSet<Uuid>,
    /// A verified Codex request has come through the relay since GPT AKS started.
    #[serde(skip)]
    pub live: bool,
    /// Window closed: GPT AKS keeps relaying (no dialogs) until Codex closes.
    #[serde(skip)]
    pub background: bool,
    /// Stable relay path, so a running Codex keeps working when GPT AKS is reopened.
    #[serde(default)]
    pub relay_key: String,
    /// When the permanent Codex line was written (FILETIME); Codex started later is routed.
    #[serde(default)]
    pub relay_since: u64,
    /// Plan of the official Codex login, read from its requests through the relay (no token kept).
    #[serde(default)]
    pub default_plan: String,
    #[serde(skip)]
    pub turns: std::collections::HashMap<Uuid, (String, Option<Route>)>,
    /// Model and thinking level Codex itself asked for in each chat, before the account's own.
    #[serde(skip)]
    pub asked: std::collections::HashMap<Uuid, (String, String)>,
    /// A "+" pick waiting for the chat Codex creates next: route, account id, picked at (ms).
    #[serde(skip)]
    pub pending: Option<(Route, String, u64)>,
    /// Plan limits by profile id ("" = Default), from answers, Codex's usage endpoint and sessions.
    #[serde(skip)]
    pub usage: std::collections::HashMap<String, crate::usage::Usage>,
    /// Plan dates as shown ("Renews 12 Jan 2027") by profile id ("" = Default).
    #[serde(skip)]
    pub plans: std::collections::HashMap<String, String>,
    /// When each plan line's date falls (Unix seconds), for the expiry tag's days left.
    #[serde(skip)]
    pub plan_ends: std::collections::HashMap<String, i64>,
    /// Local accounts whose server answered on its port at the last check.
    #[serde(skip)]
    pub local_up: std::collections::HashMap<String, bool>,
    /// Colour theme: 0 Kela (banana), 1 Neela (blue).
    #[serde(default)]
    pub theme: u8,
    /// Basalt's presets were added once; ones the user removes do not come back.
    #[serde(default)]
    pub basalt_added: bool,
    /// Codex's own login (token, account id) as its requests carry it through the relay, kept in
    /// this DPAPI-encrypted file like the other accounts, so Default's limits and plan show as
    /// soon as GPT AKS opens. Never logged or shown.
    #[serde(default)]
    pub codex_login: Option<(String, String)>,
    #[serde(default)]
    pub routes: std::collections::HashMap<Uuid, Route>,
    /// Copies of Codex, in the order shown.
    #[serde(default)]
    pub twins: Vec<crate::twins::Twin>,
    /// Each copy's signed-in plan ("plus") and account id, read from its own login file.
    #[serde(skip)]
    pub twin_plan: std::collections::HashMap<String, (String, String)>,
    pub profiles: Vec<Profile>,
    pub dark: bool,
    /// ChatGPT's own theme, which the account picker follows (`dark` is this app's window).
    #[serde(skip)]
    pub chat_dark: bool,
    pub host: String,
    pub port: u16,
    pub main: String,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub on: bool,
    pub pin: bool,
    pub kind: String,
    pub models: Vec<Model>,
    pub model: String,
    pub effort: String,
    pub token: String,
    pub client: String,
    pub refresh: String,
    pub sub: String,
    pub expires: u64,
    pub port: u16,
    #[serde(default)]
    pub identity: String,
    /// ChatGPT account id from Codex's sign-in; empty for an old Sign in with ChatGPT row.
    #[serde(default)]
    pub account: String,
    #[serde(skip)]
    pub temporary: bool,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Model {
    pub id: String,
    pub levels: Vec<String>,
}
impl Profile {
    pub fn new(name: &str, kind: &str) -> Result<Self> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 36 && !name.chars().any(char::is_control),
            "Enter a name up to 36 characters."
        );
        Ok(Self {
            id: Uuid::new_v4().simple().to_string(),
            name: name.into(),
            kind: kind.into(),
            on: true,
            ..Default::default()
        })
    }
    pub fn ready(&self) -> bool {
        self.on
            && (self.kind == "Local" || !self.token.is_empty())
            && (self.kind != "Plan" || !self.account.is_empty())
            && !self.models.is_empty()
    }
    pub fn choose(&mut self, list: Vec<Model>) -> Result<()> {
        ensure!(!list.is_empty(), "No compatible models found.");
        if !list.iter().any(|m| m.id == self.model) {
            self.model = list[0].id.clone()
        }
        if !list
            .iter()
            .any(|m| m.id == self.model && m.levels.contains(&self.effort))
        {
            self.effort.clear()
        }
        self.models = list;
        Ok(())
    }
    pub fn url(&self) -> String {
        if self.kind == "Local" {
            format!("http://127.0.0.1:{}/v1", self.port)
        } else if self.kind == "Plan" {
            crate::auth::CODEX.into()
        } else {
            "https://api.openai.com/v1".into()
        }
    }
    pub fn title(&self) -> String {
        format!("{}  ·  {}  ·  {}", self.name, self.kind, self.model)
    }
    pub fn alias(&self, model: &str) -> String {
        let hash = ring::digest::digest(&ring::digest::SHA256, model.as_bytes());
        format!(
            "aks-{}-{}",
            self.id,
            hash.as_ref()[..10]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    }
}
pub struct Vault {
    pub allowed: std::collections::HashSet<(Uuid, String)>,
    pub root: PathBuf,
    pub data: Store,
}
impl Vault {
    pub fn load(root: PathBuf) -> Result<Self> {
        let path = root.join("accounts.dpapi");
        let data = if path.try_exists()? {
            serde_json::from_slice(&crypt(&fs::read(path)?, false)?)
                .context("Could not read accounts. Original file preserved.")?
        } else {
            Store {
                host: Uuid::new_v4().urn().to_string(),
                port: std::net::TcpListener::bind(("127.0.0.1", 0))?
                    .local_addr()?
                    .port(),
                ..Default::default()
            }
        };
        Ok(Self {
            root,
            data,
            allowed: Default::default(),
        })
    }
    pub fn save(&self) -> Result<()> {
        let mut data = self.data.clone();
        data.profiles.retain(|p| !p.temporary);
        if !data.profiles.iter().any(|p| p.id == data.main) {
            data.main.clear()
        }
        atomic(
            &self.root.join("accounts.dpapi"),
            &crypt(&serde_json::to_vec(&data)?, true)?,
        )
    }
    pub fn change(&mut self, f: impl FnOnce(&mut Store) -> Result<()>) -> Result<()> {
        let old = self.data.clone();
        if let Err(e) = f(&mut self.data).and_then(|_| self.save()) {
            self.data = old;
            return Err(e);
        }
        Ok(())
    }
    pub fn get(&self, id: &str) -> Result<Profile> {
        self.data
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .context("Account no longer exists.")
    }
    /// The account's next new chat starts with this model and level.
    pub fn remember(&mut self, target: &str, effort: &str) -> Result<()> {
        let (mut p, m) = bridge::resolve(&self.data, target)?;
        if p.model == m.id && p.effort == effort {
            return Ok(());
        }
        p.model = m.id;
        p.effort = effort.into();
        self.put(p)
    }
    pub fn put(&mut self, p: Profile) -> Result<()> {
        if self.data.profiles.iter().any(|old| {
            old.id == p.id
                && (old.client != p.client
                    || old.on != p.on
                    || old.identity != p.identity
                    || old.port != p.port
                    || old.kind == "API" && old.token != p.token)
        }) {
            self.allowed.retain(|(_, id)| id != &p.id);
        }
        self.change(|s| {
            ensure!(
                !s.profiles
                    .iter()
                    .any(|x| x.id != p.id && x.name.to_lowercase() == p.name.to_lowercase()),
                "That name is already in use."
            );
            // Every Codex login shares Codex's client, so a ChatGPT account is told apart by its id.
            if !p.account.is_empty() {
                ensure!(
                    !s.profiles
                        .iter()
                        .any(|x| x.id != p.id && x.account == p.account && x.sub == p.sub),
                    "This ChatGPT account is already added. Reconnect its existing row."
                )
            }
            if s.main.is_empty() && p.kind == "Plan" {
                s.main = p.id.clone()
            }
            if let Some(row) = s.profiles.iter_mut().find(|x| x.id == p.id) {
                *row = p
            } else {
                s.profiles.push(p)
            }
            Ok(())
        })
    }
}
pub fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 180
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-/".contains(&b))
}
pub fn levels(s: &str) -> Vec<String> {
    let list = if s.starts_with("inkling") {
        "none minimal low medium high xhigh max"
    } else if s.starts_with("qwen4") {
        "none low medium high max"
    } else if s.starts_with("gpt-6") || s.starts_with("gpt-5.6") {
        "low medium high xhigh max"
    } else if s.starts_with("gpt-5.5") || s.starts_with("gpt-5.4") || s.starts_with("gpt-5.2") {
        "none low medium high xhigh"
    } else if s == "gpt-5" || s == "gpt-5-mini" || s == "gpt-5-nano" {
        "minimal low medium high"
    } else if s.starts_with("o3") || s.starts_with("o4") {
        "low medium high"
    } else {
        ""
    };
    list.split_whitespace().map(String::from).collect()
}
/// Add each Basalt preset as a local account, once (it only lists them; Basalt is not started).
pub fn import_basalt(db: &mut Vault) {
    if db.data.basalt_added {
        return;
    }
    let Ok(rows) = basalt() else { return };
    for (label, list) in rows {
        if db
            .data
            .profiles
            .iter()
            .any(|p| p.kind == "Local" && p.name == label)
        {
            continue;
        }
        if let Ok(mut p) = Profile::new(&label, "Local")
            && p.choose(list).is_ok()
        {
            p.port = 8080;
            let _ = db.put(p);
        }
    }
    let _ = db.change(|s| {
        s.basalt_added = true;
        Ok(())
    });
}
pub fn basalt() -> Result<Vec<(String, Vec<Model>)>> {
    // `basalt.path` next to the EXE names the config file; a PC without Basalt has none.
    let note = std::env::current_exe()?.with_file_name("basalt.path");
    let cfg: V = serde_json::from_slice(
        &fs::read_to_string(note)
            .and_then(|path| fs::read(path.trim()))
            .context("Basalt config unavailable. Use Custom local.")?,
    )?;
    let mut rows: Vec<(String, Vec<Model>)> = vec![];
    for item in cfg["models"].as_array().context("Missing Basalt models")? {
        let id = item["alias"].as_str().unwrap_or("");
        if !valid_model(id) || id.starts_with("claude-basalt-") {
            continue;
        }
        let label = Path::new(item["model"].as_str().unwrap_or(id))
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .replace('-', " ");
        if !rows.iter().any(|(n, _)| *n == label) {
            rows.push((label.clone(), vec![]))
        }
        rows.iter_mut()
            .find(|(n, _)| *n == label)
            .unwrap()
            .1
            .push(Model {
                id: id.into(),
                levels: levels(id),
            });
    }
    ensure!(!rows.is_empty(), "No Basalt presets found.");
    Ok(rows)
}
impl Store {
    // shortcut: any verified Codex client marks every chat routed (one Desktop app-server);
    // a separate codex CLI started after GPT AKS could mislead it. Track the client PID if that matters.
    pub fn routed(&self, tid: &Uuid) -> bool {
        self.relay.is_some() && (self.live || self.seen.contains(tid))
    }
}
#[test]
fn routed_needs_live_relay() {
    let mut s = Store::default();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    s.seen.insert(a);
    assert!(!s.routed(&a));
    s.relay = Some("/gpt-aks-x".into());
    assert!(s.routed(&a) && !s.routed(&b));
    s.live = true;
    assert!(s.routed(&b));
    let saved = serde_json::to_value(&s).unwrap();
    assert!(saved.get("live").is_none() && saved.get("relay_key").is_some());
}
