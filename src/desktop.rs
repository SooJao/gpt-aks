use super::*;
use base64::prelude::{BASE64_URL_SAFE_NO_PAD as B64, Engine};
use ring::hmac;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
const START: &str = "# >>> GPT AKS managed provider";
const END: &str = "# <<< GPT AKS managed provider";
pub const PROVIDER: &str = "gpt_aks";
pub fn home() -> Result<PathBuf> {
    Ok(if let Some(path) = env::var_os("CODEX_HOME") {
        PathBuf::from(path)
    } else {
        PathBuf::from(env::var_os("USERPROFILE").context("Windows profile not found.")?)
            .join(".codex")
    })
}
/// Whether ChatGPT shows itself dark: its Appearance setting, or Windows' app theme for "system".
/// The settings are read again only when the file has changed.
pub fn chatgpt_dark() -> bool {
    static LAST: Mutex<(Option<std::time::SystemTime>, String)> = Mutex::new((None, String::new()));
    let mut last = LAST.lock().unwrap();
    if let Ok(path) = home().map(|h| h.join("config.toml")) {
        let time = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if time != last.0 {
            *last = (time, theme(&fs::read_to_string(&path).unwrap_or_default()));
        }
    }
    match last.1.as_str() {
        "dark" => true,
        "light" => false,
        _ => crate::twins::light_theme("AppsUseLightTheme") == Some(false),
    }
}
fn theme(config: &str) -> String {
    toml::from_str::<toml::Table>(config.trim_start_matches('\u{feff}'))
        .ok()
        .and_then(|t| {
            Some(
                t.get("desktop")?
                    .get("appearanceTheme")?
                    .as_str()?
                    .to_owned(),
            )
        })
        .unwrap_or_default()
}
#[test]
fn theme_is_read_from_chatgpt_settings() {
    assert_eq!(theme("[desktop]\nappearanceTheme = \"light\"\n"), "light");
    assert_eq!(theme("model = \"x\"\n"), "", "never set: follows Windows");
}
pub fn connected() -> bool {
    home()
        .ok()
        .and_then(|p| fs::read_to_string(p.join("config.toml")).ok())
        .is_some_and(|c| c.contains(START) && c.contains(END))
}
fn block(port: u16, exe: &Path) -> Result<String> {
    let cmd = serde_json::to_string(exe.to_str().context("Invalid executable path.")?)?;
    Ok(format!(
        r#"{START}
[model_providers.{PROVIDER}]
name = "GPT AKS"
base_url = "http://127.0.0.1:{port}/v1"
model_catalog_url = "http://127.0.0.1:{port}/v1/models"
wire_api = "responses"
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
[model_providers.{PROVIDER}.auth]
command = {cmd}
args = ["--credential"]
timeout_ms = 5000
refresh_interval_ms = 1
{END}
"#
    ))
}
pub fn configure(root: &Path, port: u16, connect: bool, exe: &Path) -> Result<()> {
    let cfg = root.join("config.toml");
    let before = if cfg.try_exists()? {
        fs::read_to_string(&cfg)?
    } else {
        String::new()
    };
    let parsed: toml::Table = toml::from_str(before.trim_start_matches('\u{feff}'))
        .map_err(|_| anyhow!("Codex configuration has errors. File left unchanged."))?;
    let mut after = before.clone();
    if before.contains(START) || before.contains(END) {
        ensure!(
            before.matches(START).count() == 1 && before.matches(END).count() == 1,
            "Ambiguous GPT AKS config. Left unchanged."
        );
        let i = before.find(START).unwrap();
        let j = before.find(END).unwrap() + END.len();
        ensure!(
            j > i
                && before[i..j]
                    .lines()
                    .filter(|l| l.starts_with('['))
                    .all(|l| l.starts_with("[model_providers.gpt_aks")),
            "Unexpected configuration in the GPT AKS block."
        );
        let end = if before[j..].starts_with("\r\n") {
            j + 2
        } else if before[j..].starts_with('\n') {
            j + 1
        } else {
            j
        };
        after.replace_range(i..end, "");
    } else {
        ensure!(connect, "Provider already disconnected.");
        ensure!(
            parsed
                .get("model_providers")
                .and_then(|v| v.get(PROVIDER))
                .is_none(),
            "Provider name already taken."
        );
    }
    if connect {
        if !after.is_empty() && !after.ends_with('\n') {
            after.push('\n')
        }
        after.push_str(&block(port, exe)?)
    } else {
        ensure!(
            parsed.get("model_provider").and_then(|x| x.as_str()) != Some(PROVIDER),
            "Select OpenAI as default first."
        )
    }
    let check: toml::Table = toml::from_str(after.trim_start_matches('\u{feff}'))
        .map_err(|_| anyhow!("Could not safely add provider."))?;
    ensure!(
        parsed.get("model_provider") == check.get("model_provider"),
        "Provider default would change."
    );
    fs::create_dir_all(root)?;
    if cfg.exists() {
        ensure!(
            fs::read_to_string(&cfg)? == before,
            "Configuration changed. Try again."
        );
        let bak = root.join("config.before-gpt-aks.toml");
        if !bak.exists() {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(bak)?
                .write_all(before.as_bytes())?
        }
    }
    atomic(&cfg, after.as_bytes())
}
pub fn publish(a: &Shared) -> Result<()> {
    let db = a.db.lock().unwrap();
    atomic(
        &db.root.join("link.dpapi"),
        &crypt(&serde_json::to_vec(&(&a.session, db.data.port))?, true)?,
    )
}
pub fn proof(key: &str, challenge: &str) -> String {
    B64.encode(
        hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
            challenge.as_bytes(),
        )
        .as_ref(),
    )
}
pub fn credential() -> Result<()> {
    let (key, _) = link()?;
    std::io::stdout().write_all(key.as_bytes())?;
    Ok(())
}
pub fn link() -> Result<(String, u16)> {
    // The helper releases only a disposable gateway credential after challenging the running process.
    let (key, port): (String, u16) =
        serde_json::from_slice(&crypt(&fs::read(folder()?.join("link.dpapi"))?, false)?)?;
    let challenge = auth::random()?;
    let response = auth::agent(2)
        .get(format!("http://127.0.0.1:{port}/proof/{challenge}"))
        .call()?
        .body_mut()
        .with_config()
        .limit(256)
        .read_to_string()?;
    ensure!(response == proof(&key, &challenge), "Gateway unavailable");
    Ok((key, port))
}
pub(super) fn codex_exe() -> Result<PathBuf> {
    use windows_sys::Win32::Storage::Packaging::Appx::{
        GetPackagePathByFullName, GetPackagesByPackageFamily,
    };
    unsafe {
        let mut names = [std::ptr::null_mut(); 32];
        let mut buf = [0u16; 8192];
        let (mut count, mut len) = (names.len() as u32, buf.len() as u32);
        if GetPackagesByPackageFamily(
            wide("OpenAI.Codex_2p2nqsd0c76g0").as_ptr(),
            &mut count,
            names.as_mut_ptr(),
            &mut len,
            buf.as_mut_ptr(),
        ) == 0
        {
            for name in names.iter().take(count as usize) {
                let mut path = [0u16; 2048];
                let mut l = path.len() as u32;
                if GetPackagePathByFullName(*name, &mut l, path.as_mut_ptr()) == 0 && l > 1 {
                    let exe = PathBuf::from(String::from_utf16_lossy(&path[..l as usize - 1]))
                        .join("app/resources/codex.exe");
                    if exe.is_file() {
                        return Ok(exe);
                    }
                }
            }
        }
    }
    bail!("Could not locate the ChatGPT Desktop package.")
}
struct Rpc {
    child: Child,
    reader: BufReader<std::process::ChildStdout>,
    seq: u32,
}
impl Drop for Rpc {
    fn drop(&mut self) {
        self.child.stdin.take();
        // Give our stdio child a chance to flush thread settings and exit on EOF.
        for _ in 0..80 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Rpc {
    fn start(cwd: &Path) -> Result<Self> {
        Self::with_args(cwd, &[])
    }
    fn with_args(cwd: &Path, args: &[String]) -> Result<Self> {
        let mut child = Command::new(codex_exe()?)
            .args(args)
            .args([
                "app-server",
                "--stdio",
                "-c",
                "check_for_update_on_startup=false",
            ])
            .current_dir(cwd)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Codex unavailable. Make sure codex.exe is on PATH.")?;
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut rpc = Self {
            child,
            reader,
            seq: 0,
        };
        rpc.call("initialize",json!({"clientInfo":{"name":"gpt_aks","title":"GPT AKS","version":"1.0.0"},"capabilities":{"experimentalApi":true}}))?;
        rpc.send(json!({"method":"initialized","params":{}}))?;
        Ok(rpc)
    }
    fn send(&mut self, m: V) -> Result<()> {
        writeln!(self.child.stdin.as_mut().unwrap(), "{m}")?;
        Ok(())
    }
    fn call(&mut self, method: &str, params: V) -> Result<V> {
        self.seq += 1;
        self.send(json!({"method":method,"params":params,"id":self.seq}))?;
        loop {
            let mut line = String::new();
            ensure!(
                self.reader.read_line(&mut line)? > 0,
                "Codex exited. Verify the provider in Desktop settings."
            );
            let mut r: V = serde_json::from_str(&line)?;
            if r.get("method").is_some() {
                if r.get("id").is_some() {
                    self.send(json!({"id":r["id"],"error":{"code":-32601,"message":"No actions permitted"}}))?
                }
                continue;
            }
            if r["id"] == self.seq {
                ensure!(
                    r.get("error").is_none(),
                    "Codex refused {method}. Check the local chat link, model and connection."
                );
                return Ok(r["result"].take());
            }
        }
    }
}
pub fn launch(p: &Profile, cwd: &str) -> Result<String> {
    ensure!(p.ready(), "Select an enabled account with a model.");
    let cwd = Path::new(cwd.trim());
    ensure!(
        cwd.is_absolute() && cwd.is_dir(),
        "Enter an existing project folder."
    );
    let mut rpc = Rpc::start(cwd)?;
    let alias = p.alias(&p.model);
    let mut params = json!({"cwd":cwd,"modelProvider":PROVIDER,"model":alias});
    if !p.effort.is_empty() {
        params["config"] = json!({"model_reasoning_effort":p.effort});
    }
    let result = rpc.call("thread/start", params)?;
    ensure!(
        result["modelProvider"] == PROVIDER && result["model"] == alias,
        "Selected model was unavailable."
    );
    let id =
        Uuid::parse_str(result["thread"]["id"].as_str().context("Missing chat ID")?)?.to_string();
    {
        rpc.call("thread/inject_items",json!({"threadId":id,"items":[{"type":"message","role":"developer","content":[{"type":"input_text","text":"This chat uses the GPT AKS provider."}]}]}))?;
    }
    if !p.effort.is_empty() {
        rpc.call(
            "thread/settings/update",
            json!({"threadId":id,"effort":p.effort}),
        )?;
    }
    rpc.call(
        "thread/name/set",
        json!({"threadId":id,"name":format!("GPT AKS · New chat · {}",&id[30..])}),
    )?;
    drop(rpc);
    Ok(format!("codex://threads/{id}"))
}

#[cfg(test)]
pub fn trial(p: &Profile, link: &str, second: &Profile, app: &Shared) -> Result<()> {
    let id = link.trim_start_matches("codex://threads/");
    let mut rpc = Rpc::start(&home()?)?;
    ensure!(
        rpc.call("modelProvider/list", json!({}))?["defaultProviderId"] == "openai",
        "default changed"
    );
    let list = rpc.call("model/list", json!({"modelProvider":PROVIDER}))?;
    let names = list["data"].as_array().context("list missing")?;
    println!(
        "Codex catalog: {:?}",
        names
            .iter()
            .take(3)
            .map(|r| r["displayName"].as_str())
            .collect::<Vec<_>>()
    );
    ensure!(
        names.iter().any(|m| m["id"] == p.alias(&p.model)),
        "missing GPT AKS catalog"
    );
    let original = rpc.call("thread/resume", json!({"threadId":id}))?;
    ensure!(original["modelProvider"] == PROVIDER, "provider lost");
    println!(
        "Cold resume model {:?}, effort {:?}",
        original["model"], original["reasoningEffort"]
    );
    ensure!(
        original["model"] == p.alias(&p.model) && original["reasoningEffort"] == p.effort,
        "New thread selection not restored."
    );
    for (tag, a) in [
        ("ONE", p),
        ("TWO", second),
        ("THREE", p),
        ("FOUR", p),
        ("FIVE", p),
        ("SIX", p),
    ] {
        if matches!(tag, "FOUR" | "SIX") {
            let target = if tag == "FOUR" { second } else { p };
            let req = picker::Request {
                tid: Uuid::parse_str(id)?,
                action: "switch".into(),
                model: p.alias("unit"),
                cwd: String::new(),
            };
            picker::apply_switch(app, &req, target, &target.alias("unit"), &target.effort)?;
            assert_eq!(app.db.lock().unwrap().data.routes.len(), 1);
        }
        let mut args =
            json!({"threadId":id,"model":a.alias(&a.model),"input":[{"type":"text","text":tag}]});
        if !a.effort.is_empty() {
            args["effort"] = json!(a.effort)
        }
        rpc.call("turn/start", args)?;
        let mut reply = String::new();
        loop {
            let mut line = String::new();
            ensure!(rpc.reader.read_line(&mut line)? > 0, "lost app-server");
            let msg: V = serde_json::from_str(&line)?;
            let params = &msg["params"];
            if msg["method"] == "item/agentMessage/delta" {
                reply += params["delta"].as_str().unwrap_or("")
            }
            if msg["method"] == "turn/completed" {
                ensure!(
                    params["turn"]["status"] == "completed",
                    "turn {tag} failed: {}",
                    params["turn"]["error"]["message"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(170)
                        .collect::<String>()
                );
                let actual = if matches!(tag, "FOUR" | "FIVE") {
                    second
                } else {
                    a
                };
                ensure!(
                    reply == format!("{}-{tag}", actual.name),
                    "unexpected reply"
                );
                println!("{tag} -> {} verified", actual.name);
                break;
            }
        }
    }
    Ok(())
}

pub fn live(a: &Shared, url: &str) -> Result<()> {
    let root = env::temp_dir().join(Uuid::new_v4().to_string());
    fs::create_dir_all(&root)?;
    let mut rpc = Rpc::with_args(
        &root,
        &[
            "-c".into(),
            format!("openai_base_url=\"{url}\""),
            "--disable".into(),
            "enable_request_compression".into(),
        ],
    )?;
    ensure!(
        rpc.call("account/read", json!({"refreshToken":false}))?["account"]["type"] == "chatgpt",
        "Trial requires a signed-in ChatGPT account."
    );
    let p = {
        let db = a.db.lock().unwrap();
        db.data
            .profiles
            .iter()
            .find(|x| x.kind == "Plan" && x.ready() && x.id != db.data.main)
            .cloned()
            .context("No secondary plan")?
    };
    let model = p
        .models
        .iter()
        .find(|m| m.id == "gpt-6.3-astra")
        .or_else(|| p.models.first())
        .context("No model")?;
    let start=rpc.call("thread/start",json!({"ephemeral":true,"cwd":root,"modelProvider":"openai","model":model.id,"approvalPolicy":"never","sandbox":"read-only","baseInstructions":"Only repeat the requested short test marker. Never call tools."}))?;
    ensure!(start["modelProvider"] == "openai", "Unexpected provider");
    let tid = Uuid::parse_str(start["thread"]["id"].as_str().context("No trial thread")?)?;
    let steps = [
        ("Reply with only LIME719. No tools.", "LIME719"),
        (
            "Repeat the previous answer and append -B. Only that combined code. No tools.",
            "LIME719-B",
        ),
        (
            "Repeat the immediately previous answer and append -C. Only that combined code. No tools.",
            "LIME719-B-C",
        ),
    ];
    for (i, (prompt, tag)) in steps.iter().enumerate() {
        if i == 1 {
            picker::apply_switch(
                a,
                &picker::Request {
                    tid,
                    action: "relay".into(),
                    model: model.id.clone(),
                    cwd: String::new(),
                },
                &p,
                &p.alias(&model.id),
                "low",
            )?;
        } else if i == 2 {
            a.db.lock().unwrap().data.native.remove(&tid);
        }
        let id = rpc.call(
            "turn/start",
            json!({"threadId":tid,"input":[{"type":"text","text":prompt}],"effort":"low"}),
        )?["turn"]["id"]
            .clone();
        let mut answer = String::new();
        loop {
            let mut line = String::new();
            ensure!(rpc.reader.read_line(&mut line)? > 0, "Trial ended");
            let msg: V = serde_json::from_str(&line)?;
            let param = &msg["params"];
            if msg.get("id").is_some() && msg.get("method").is_some() {
                rpc.send(
                    json!({"id":msg["id"],"error":{"code":-32601,"message":"No tools allowed"}}),
                )?;
            }
            if msg["method"] == "item/agentMessage/delta" && param["turnId"] == id {
                answer.push_str(param["delta"].as_str().unwrap_or(""));
            }
            if msg["method"] == "turn/completed" && param["turn"]["id"] == id {
                let seen = a.db.lock().unwrap().data.seen.contains(&tid);
                println!(
                    "Trial turn {} relay_seen={} complete={} marker_match={}",
                    i + 1,
                    seen,
                    param["turn"]["status"] == "completed",
                    answer.trim() == *tag
                );
                ensure!(
                    seen && param["threadId"] == tid.to_string()
                        && param["turn"]["status"] == "completed"
                        && answer.trim() == *tag,
                    "Live turn did not verify."
                );
                break;
            }
        }
    }
    println!("Default -> secondary Plan -> Default, same ephemeral OpenAI ID.");
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "Live test using two connected ChatGPT subscriptions"]
fn audit_plans() -> Result<()> {
    let mut db = Vault::load(folder()?)?;
    db.data.profiles.retain(|p| p.kind == "Plan" && p.ready());
    ensure!(db.data.profiles.len() == 2, "Expected two plans");
    db.data.profiles.sort_by_key(|p| p.id != db.data.main);
    let profiles = db.data.profiles.clone();
    ensure!(
        !profiles[0].sub.is_empty()
            && profiles[0].sub != profiles[1].sub
            && profiles[0].token != profiles[1].token,
        "Plan identities are not distinct"
    );
    println!("Two distinct Plan identities and independent grants");
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    for (i, p) in profiles.iter().enumerate() {
        if p.expires <= expires + 95 {
            println!("Requesting normal GPT AKS renewal for Plan {}", i + 1);
            let (auth, port) = link()?;
            let body = json!({"model":p.alias("gpt-6.3-astra"),"instructions":"Respond with only OK.","input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"Reply only OK."}]}],"reasoning":{"effort":"low"}});
            let mut r = auth::agent(150)
                .post(format!("http://127.0.0.1:{port}/v1/responses"))
                .header("Authorization", format!("Bearer {auth}"))
                .header("thread-id", Uuid::new_v4().to_string())
                .content_type("application/json")
                .send(serde_json::to_vec(&body)?)?;
            ensure!(r.status() == 200, "GPT AKS renewal HTTP {}", r.status());
            std::io::copy(&mut r.body_mut().as_reader(), &mut std::io::sink())?;
            db.data.profiles[i] = Vault::load(folder()?)?.get(&p.id)?;
        }
    }
    let profiles = db.data.profiles.clone();
    ensure!(
        profiles.iter().all(|p| p.expires > expires + 95),
        "Refresh plans in running GPT AKS before testing"
    );
    for p in &mut db.data.profiles {
        p.refresh.clear();
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    db.data.port = listener.local_addr()?.port();
    let (send, _rx) = mpsc::channel();
    let app = Arc::new(App {
        db: Mutex::new(db),
        send,
        win: Default::default(),
        stop_login: AtomicBool::new(false),
        session: auth::random()?,
        refresh: Mutex::new(()),
        active: Default::default(),
        picker: Default::default(),
    });
    let a = &app;
    let url = relay::enable(a)?;
    bridge::start(listener, app.clone());

    let root = env::temp_dir().join(Uuid::new_v4().to_string());
    fs::create_dir_all(&root)?;
    let mut rpc = Rpc::with_args(
        &root,
        &[
            "-c".into(),
            format!("openai_base_url=\"{url}\""),
            "--disable".into(),
            "enable_request_compression".into(),
        ],
    )?;
    ensure!(
        rpc.call("account/read", json!({"refreshToken":false}))?["account"]["type"] == "chatgpt",
        "Trial requires a signed-in ChatGPT account."
    );
    let account = rpc.call("account/read", json!({"refreshToken":false}))?;
    for (i, p) in profiles.iter().enumerate() {
        let identity = p
            .identity
            .split('.')
            .nth(1)
            .and_then(|v| B64.decode(v).ok())
            .and_then(|v| serde_json::from_slice::<V>(&v).ok())
            .unwrap_or_default();
        let same = account["account"]["email"]
            .as_str()
            .zip(identity["email"].as_str())
            .map(|(a, b)| a.eq_ignore_ascii_case(b));
        println!(
            "Plan {} main={} matches Default email={same:?}",
            i + 1,
            p.id == a.db.lock().unwrap().data.main
        );
    }
    let model = profiles[0]
        .models
        .iter()
        .find(|m| m.id == "gpt-6.3-astra")
        .context("model missing")?;
    let start=rpc.call("thread/start",json!({"ephemeral":true,"cwd":root,"modelProvider":"openai","model":model.id,"approvalPolicy":"never","sandbox":"read-only","baseInstructions":"Only repeat the requested short test marker. Never call tools."}))?;
    ensure!(start["modelProvider"] == "openai", "Unexpected provider");
    let tid = Uuid::parse_str(start["thread"]["id"].as_str().context("No trial thread")?)?;
    let steps = ["low", "low", "medium", "high", "xhigh", "max", "low"];
    for (i, effort) in steps.iter().enumerate() {
        let tag = "OK";
        let prompt = "Reply only OK. No tools.";
        if i > 0 && i < 6 {
            let p = &profiles[(i - 1) % 2];
            ensure!(
                p.models
                    .iter()
                    .any(|m| m.id == model.id && m.levels.iter().any(|e| e == effort)),
                "level missing"
            );
            println!("Selecting Plan {} {}", (i - 1) % 2 + 1, effort);
            picker::apply_switch(
                a,
                &picker::Request {
                    tid,
                    action: "relay".into(),
                    model: model.id.clone(),
                    cwd: String::new(),
                },
                p,
                &p.alias(&model.id),
                effort,
            )?;
        } else {
            a.db.lock().unwrap().data.native.remove(&tid);
            println!("Selecting Default");
        }
        let id = rpc.call(
            "turn/start",
            json!({"threadId":tid,"input":[{"type":"text","text":prompt}],"effort":"low"}),
        )?["turn"]["id"]
            .clone();
        let mut answer = String::new();
        loop {
            let mut line = String::new();
            ensure!(rpc.reader.read_line(&mut line)? > 0, "Trial ended");
            let msg: V = serde_json::from_str(&line)?;
            let param = &msg["params"];
            if msg.get("id").is_some() && msg.get("method").is_some() {
                rpc.send(
                    json!({"id":msg["id"],"error":{"code":-32601,"message":"No tools allowed"}}),
                )?;
            }
            if msg["method"] == "item/agentMessage/delta" && param["turnId"] == id {
                answer.push_str(param["delta"].as_str().unwrap_or(""));
            }
            if msg["method"] == "turn/completed" && param["turn"]["id"] == id {
                let seen = a.db.lock().unwrap().data.seen.contains(&tid);
                println!(
                    "Trial turn {} relay_seen={} complete={} marker_match={}",
                    i + 1,
                    seen,
                    param["turn"]["status"] == "completed",
                    answer.trim() == tag
                );
                ensure!(
                    seen && param["threadId"] == tid.to_string()
                        && param["turn"]["status"] == "completed"
                        && answer.trim() == tag,
                    "Live turn did not verify."
                );
                break;
            }
        }
    }
    println!("Checked both plans and returned to Default on one ID.");
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "Live, free: asks Codex's own backend for its model list with each Plan's GPT AKS login"]
fn probe_codex_backend() -> Result<()> {
    use base64::prelude::{BASE64_URL_SAFE_NO_PAD as B64, Engine};
    let db = Vault::load(folder()?)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    for p in db
        .data
        .profiles
        .iter()
        .filter(|p| p.kind == "Plan" && p.ready())
    {
        if p.expires <= now + 60 {
            println!("{}: token expired, skipped (no refresh here)", p.name);
            continue;
        }
        let claims: V = p
            .token
            .split('.')
            .nth(1)
            .and_then(|b| B64.decode(b.trim_end_matches('=')).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let auth = &claims["https://api.openai.com/auth"];
        println!(
            "{}: claim keys {:?}, auth keys {:?}, aud {}",
            p.name,
            claims.as_object().map(|o| o.keys().collect::<Vec<_>>()),
            auth.as_object().map(|o| o.keys().collect::<Vec<_>>()),
            claims["aud"]
        );
        let account = auth["chatgpt_account_id"].as_str().unwrap_or_default();
        let mut req = auth::agent(20)
            .get("https://chatgpt.com/backend-api/codex/models?client_version=0.178.0")
            .header("Authorization", format!("Bearer {}", p.token))
            .header("originator", "codex_cli_rs");
        if !account.is_empty() {
            req = req.header("chatgpt-account-id", account);
        }
        let mut r = req.call()?;
        let status = r.status().as_u16();
        let body = r
            .body_mut()
            .with_config()
            .limit(4_000_000)
            .read_to_string()
            .unwrap_or_default();
        let models = serde_json::from_str::<V>(&body)
            .ok()
            .and_then(|v| v["models"].as_array().map(|a| a.len()));
        println!(
            "{}: Codex backend /models HTTP {status}, models {models:?}, account header {}",
            p.name,
            !account.is_empty()
        );
    }
    Ok(())
}
/// Installed Codex version (e.g. 0.178.0), which its backend expects as `client_version`.
pub(super) fn codex_version() -> Result<String> {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(v) = V.get() {
        return Ok(v.clone());
    }
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(codex_exe()?)
        .arg("--version")
        .creation_flags(0x0800_0000)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text
        .split_whitespace()
        .last()
        .and_then(|w| w.split('-').next())
        .filter(|v| v.split('.').count() == 3 && v.split('.').all(|n| n.parse::<u32>().is_ok()))
        .context("Unknown Codex version.")?
        .to_owned();
    Ok(V.get_or_init(|| v).clone())
}
#[test]
fn reads_installed_codex_version() -> Result<()> {
    let v = codex_version()?;
    assert_eq!(
        v.split('.').count(),
        3,
        "plain x.y.z for Codex's client_version"
    );
    println!("Installed Codex {v}");
    Ok(())
}
