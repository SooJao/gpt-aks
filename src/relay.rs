//! Temporary, explicit opt-in. Default always uses the official HTTPS origin.
//! Requests to a selected plan use a fresh request with the plan's own auth.
use super::*;
use std::net::TcpStream;
use windows_sys::Win32::System::Threading::*;

const ORIGIN: &str = "https://chatgpt.com/backend-api/codex";
/// Where Codex itself sends when it is signed in with an API key instead of ChatGPT.
const KEY_ORIGIN: &str = "https://api.openai.com/v1";
const TAG: &str = " # GPT AKS relay";
const ZIP: &str = "enable_request_compression = false # GPT AKS relay";
/// The same switch for settings that have no `[features]` table of their own.
const ZIP_TOP: &str = "features.enable_request_compression = false # GPT AKS relay";

fn update_config(root: &Path, url: Option<&str>) -> Result<()> {
    let path = root.join("config.toml");
    let read = || match fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    };
    let before = read()?;
    let parse = |t: &str| {
        toml::from_str::<toml::Table>(t.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow!("Could not validate Codex settings."))
    };
    let initial = parse(&before)?;
    let mut expected = initial.clone();
    let mut next = String::new();
    if let Some(url) = url {
        ensure!(
            !before.contains(TAG)
                && !initial.contains_key("openai_base_url")
                && !initial.contains_key("chatgpt_base_url"),
            "An existing base URL is configured. No changes made."
        );
        ensure!(
            url.starts_with("http://127.0.0.1:"),
            "Local endpoint required"
        );
        let table = before.lines().any(|l| l.trim() == "[features]");
        ensure!(
            table || !initial.contains_key("features"),
            "Unexpected features setting. No changes made."
        );
        let flags = expected
            .entry("features")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .context("Expected a features table")?;
        ensure!(
            !flags.contains_key("enable_request_compression"),
            "Compression already configured"
        );
        flags.insert(
            "enable_request_compression".into(),
            toml::Value::Boolean(false),
        );
        expected.insert(
            "openai_base_url".into(),
            toml::Value::String(url.to_owned()),
        );
        let eol = if before.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if before.starts_with('\u{feff}') {
            next.push('\u{feff}');
        }
        next.push_str(&format!("openai_base_url = \"{url}\"{TAG}{eol}"));
        if !table {
            next.push_str(ZIP_TOP);
            next.push_str(eol);
        }
        for line in before.trim_start_matches('\u{feff}').split_inclusive('\n') {
            next.push_str(line);
            if line.trim() == "[features]" {
                next.push_str(ZIP);
                next.push_str(eol);
            }
        }
    } else {
        if !before.contains(TAG) {
            return Ok(());
        }
        ensure!(
            initial
                .get("openai_base_url")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.starts_with("http://127.0.0.1:") && s.contains("/gpt-aks-")),
            "Unexpected test endpoint. No changes made."
        );
        if before.starts_with('\u{feff}') {
            next.push('\u{feff}');
        }
        for line in before.trim_start_matches('\u{feff}').split_inclusive('\n') {
            if line.trim() == ZIP
                || line.trim() == ZIP_TOP
                || (line.starts_with("openai_base_url = ") && line.trim_end().ends_with(TAG))
            {
                continue;
            }
            next.push_str(line);
        }
        expected.remove("openai_base_url");
        if let Some(t) = expected.get_mut("features").and_then(|f| f.as_table_mut()) {
            t.remove("enable_request_compression");
            if t.is_empty() && before.contains(ZIP_TOP) {
                expected.remove("features");
            }
        }
    }
    ensure!(
        parse(&next)? == expected && read()? == before,
        "Codex settings changed during the operation. No overwrite."
    );
    atomic(&path, next.as_bytes())
}
pub fn restore() -> Result<()> {
    update_config(&desktop::home()?, None)
}
pub fn enable(a: &Shared) -> Result<String> {
    let mut db = a.db.lock().unwrap();
    if db.data.relay_key.is_empty() {
        let key = auth::random()?;
        db.change(|s| {
            s.relay_key = key;
            Ok(())
        })?;
    }
    let prefix = format!("/gpt-aks-{}", db.data.relay_key);
    let url = format!("http://127.0.0.1:{}{}", db.data.port, prefix);
    db.data.relay = Some(prefix);
    Ok(url)
}
pub fn install(a: &Shared) -> Result<()> {
    let url = enable(a)?;
    update_config(&desktop::home()?, Some(&url))
}

// Verify the client process for local relay traffic, independently of its URL.
#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetExtendedTcpTable(
        table: *mut core::ffi::c_void,
        size: *mut u32,
        sort: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}
fn codex_client(s: &TcpStream) -> Result<bool> {
    let from = s.peer_addr()?;
    let to = s.local_addr()?;
    if !from.ip().is_loopback() || from.ip() != to.ip() {
        return Ok(false);
    }
    let addr = u32::from_ne_bytes([127, 0, 0, 1]);
    let mut table = vec![0u32; 8192];
    let mut bytes = table.len() as u32 * 4;
    // TCP_TABLE_OWNER_PID_ALL, AF_INET. Rows are six DWORDs.
    unsafe {
        for _ in 0..3 {
            let code = GetExtendedTcpTable(table.as_mut_ptr().cast(), &mut bytes, 0, 2, 5, 0);
            if code == 122 && bytes < 16 * 1024 * 1024 {
                table.resize((bytes as usize).div_ceil(4), 0);
                continue;
            }
            if code != 0 {
                bail!("Client table error {code}");
            }
            for row in table[1..].as_chunks::<6>().0.iter().take(table[0] as usize) {
                if row[0] != 5
                    || row[1] != addr
                    || row[3] != addr
                    || row[2] as u16 != from.port().to_be()
                    || row[4] as u16 != to.port().to_be()
                {
                    continue;
                }
                let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, row[5]);
                ensure!(!p.is_null(), "Could not query Codex PID.");
                let mut buf = [0u16; 2048];
                let mut n = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n);
                CloseHandle(p);
                ensure!(ok != 0, "Client process not visible");
                let path = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                let expected = desktop::codex_exe()?;
                if path
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.to_string_lossy())
                {
                    return Ok(true);
                }
                let matched = fs::canonicalize(&path)?
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&fs::canonicalize(&expected)?.to_string_lossy());
                if !matched && env::args().nth(1).as_deref() == Some("--relay-trial") {
                    println!(
                        "Client basename {:?}, same install dir: {}",
                        path.file_name(),
                        path.parent() == expected.parent()
                    );
                }
                return Ok(matched);
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    bail!("Missing TCP mapping")
}
pub fn check(s: &TcpStream, req: &httparse::Request<'_, '_>, prefix: &str) -> Result<String> {
    ensure!(codex_client(s)?, "Local Codex client required.");
    let path = req
        .path
        .and_then(|p| p.strip_prefix(prefix))
        .context("Wrong endpoint.")?;
    let base = path.split('?').next().unwrap_or_default();
    ensure!(
        matches!(
            (req.method, base),
            (Some("GET"), "/models" | "/responses")
                | (
                    Some("POST"),
                    "/responses"
                        | "/responses/compact"
                        | "/responses/compact/v2"
                        | "/responses/input_tokens"
                )
        ),
        "Unsupported Codex test endpoint."
    );
    ensure!(
        path.is_ascii() && !path.contains(['#', '\\']) && path.len() < 2048,
        "Invalid path"
    );
    Ok(path.to_owned())
}
/// Codex request headers that travel on to Codex's backend (never the login itself).
pub fn forward(k: &str) -> bool {
    matches!(
        k,
        "user-agent"
            | "originator"
            | "version"
            | "session-id"
            | "thread-id"
            | "session_id"
            | "conversation_id"
            | "openai-beta"
            | "x-client-request-id"
            | "x-openai-subagent"
            | "x-openai-originator"
            | "x-openai-internal-spec"
            | "x-request-id"
            | "x-client-version"
            | "if-none-match"
    ) || k.starts_with("x-codex-")
}
pub fn default_request(
    socket: &mut TcpStream,
    started: &mut bool,
    path: &str,
    buf: &[u8],
    offset: usize,
    a: &Shared,
) -> Result<()> {
    let mut headers = [httparse::EMPTY_HEADER; 128];
    let mut req = httparse::Request::new(&mut headers);
    req.parse(&buf[..offset])?.unwrap();
    let chatgpt = req
        .headers
        .iter()
        .any(|h| h.name.eq_ignore_ascii_case("chatgpt-account-id") && !h.value.is_empty());
    let url = format!("{}{path}", if chatgpt { ORIGIN } else { KEY_ORIGIN });
    let agent = auth::agent(900);
    let mut request = ureq::http::Request::builder()
        .method(req.method.context("Method")?)
        .uri(url);
    let mut auth = false;
    let mut kind = None;
    let (mut token, mut account) = ("", "");
    for h in req.headers.iter() {
        let k = h.name.to_ascii_lowercase();
        if k == "authorization" {
            auth = h.value.starts_with(b"Bearer ");
            token = std::str::from_utf8(&h.value[7.min(h.value.len())..]).unwrap_or_default();
            kind = std::str::from_utf8(&h.value[7.min(h.value.len())..])
                .ok()
                .and_then(auth::plan_type);
        }
        if k == "chatgpt-account-id" {
            account = std::str::from_utf8(h.value).unwrap_or_default();
        }
        if matches!(
            k.as_str(),
            "authorization" | "chatgpt-account-id" | "accept" | "content-type"
        ) || forward(&k)
        {
            request = request.header(k, h.value);
        }
    }
    ensure!(auth, "Codex is not signed in.");
    if let Some(kind) = kind {
        a.db.lock().unwrap().data.default_plan = kind;
    }
    // Default's limits come from Codex's usage endpoint with this same login.
    if chatgpt {
        let changed = usage::default_login(a, token, account);
        if changed || !a.db.lock().unwrap().data.usage.contains_key(usage::DEFAULT) {
            usage::refresh_default(a)
        }
    }
    let mut res = agent
        .run(
            request
                .body(&buf[offset..])
                .map_err(|_| anyhow!("Invalid request headers."))?,
        )
        .map_err(|_| anyhow!("Default connection failed."))?;
    let status = res.status().as_u16();
    a.post(Event::Trace(format!("Default · {status}")));
    if let Some(u) = usage::from_headers(
        res.headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.to_str().ok()?))),
    ) {
        usage::note(a, usage::DEFAULT, u)
    }
    ensure!(
        !(300..400).contains(&status) || status == 304,
        "Unexpected redirect."
    );
    *started = true;
    write!(
        socket,
        "HTTP/1.1 {status} Response\r\nConnection: close\r\nCache-Control: no-store\r\n"
    )?;
    for (name, val) in res.headers() {
        if (matches!(
            name.as_str(),
            "content-type"
                | "etag"
                | "retry-after"
                | "x-request-id"
                | "x-models-etag"
                | "x-reasoning-included"
                | "x-server-model"
                | "x-codex-turn-state"
        ) || name.as_str().starts_with("x-codex-"))
            && let Ok(v) = val.to_str()
        {
            write!(socket, "{name}: {v}\r\n")?;
        }
    }
    socket.write_all(b"\r\n")?;
    #[cfg(test)]
    if path == "/responses" {
        println!("Default HTTPS {status}");
        return bridge::audit_stream(res.body_mut().as_reader(), socket);
    }
    std::io::copy(&mut res.body_mut().as_reader(), socket)?;
    Ok(())
}

#[test]
fn temporary_config_reversible() -> Result<()> {
    let root = env::current_dir()?
        .join(".phase0")
        .join(Uuid::new_v4().to_string());
    fs::create_dir_all(&root)?;
    let cfg = root.join("config.toml");
    for eol in ["\n", "\r\n"] {
        let original = format!("model = 'demo'{eol}[features]{eol}other = true{eol}");
        fs::write(&cfg, &original)?;
        update_config(&root, Some("http://127.0.0.1:1234/gpt-aks-demo"))?;
        assert!(update_config(&root, Some("http://127.0.0.1:1234/gpt-aks-again")).is_err());
        let tmp = fs::read_to_string(&cfg)?;
        fs::write(&cfg, tmp.replace("other = true", "other = false"))?;
        update_config(&root, None)?;
        assert_eq!(
            fs::read_to_string(&cfg)?,
            original.replace("other = true", "other = false")
        );
    }
    // Settings with no features table, and none at all (a fresh Codex).
    for original in ["model = 'demo'\n[desktop]\na = 1\n", ""] {
        fs::write(&cfg, original)?;
        update_config(&root, Some("http://127.0.0.1:1234/gpt-aks-demo"))?;
        let t: toml::Table = toml::from_str(&fs::read_to_string(&cfg)?)?;
        assert_eq!(
            t["features"]["enable_request_compression"].as_bool(),
            Some(false)
        );
        update_config(&root, None)?;
        assert_eq!(fs::read_to_string(&cfg)?, original);
    }
    Ok(())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
/// Codex's hidden side requests, each with a chat id of its own: `thread_title` names a new chat,
/// `composer_predictions` suggests the next message. A chat the user opened says `user`.
pub fn helper(meta: &V) -> bool {
    meta["thread_source"].as_str().is_some_and(|s| s != "user")
}
/// The chat a hidden next-message suggestion is for: Codex names it, as the request itself runs
/// under an id of its own.
pub fn suggestion_for(meta: &V) -> Option<Uuid> {
    Uuid::parse_str(meta["prediction_source_thread_id"].as_str()?).ok()
}
/// The account that gave a chat's last answer (None = Default). It has the chat cached; an
/// account picked since then would first read it all at full price.
pub fn last_route(store: &Store, tid: Uuid) -> Option<Route> {
    store.turns.get(&tid)?.1.clone()
}
/// A sub-agent works on the account of the chat that started it. If it asks for what that chat
/// asks for it gets the chat's picked model and level; a model or level of its own is kept.
/// None = Default, also when the account does not have that model.
pub fn inherit(store: &Store, parent: Uuid, asked: &(String, String)) -> Option<Route> {
    let mut route = last_route(store, parent)?;
    let (p, mut m) = bridge::resolve(store, &route.target).ok()?;
    if store.asked.get(&parent) != Some(asked) {
        let (model, effort) = asked;
        if store.asked.get(&parent).is_none_or(|a| a.0 != *model) {
            m = p.models.iter().find(|x| x.id == *model)?.clone();
            route.target = p.alias(&m.id);
        }
        if m.levels.contains(effort) {
            route.effort.clone_from(effort);
        }
    }
    (route.effort.is_empty() || m.levels.contains(&route.effort)).then_some(route)
}
/// A chat's first request: a user message, no earlier answers, tool calls, reasoning or summary,
/// and no earlier response to continue. Codex's own setup items (`additional_tools`,
/// `configuration_update`) are not history, so only signs of history are refused.
pub fn first_turn(body: &V) -> bool {
    body["previous_response_id"].is_null()
        && body["input"].as_array().is_some_and(|items| {
            items.iter().any(|i| i["role"] == "user")
                && !items.iter().any(|i| {
                    let kind = i["type"].as_str().unwrap_or("message");
                    i["role"] == "assistant"
                        || ["call", "reasoning", "compaction"]
                            .iter()
                            .any(|h| kind.contains(h))
                })
        })
}
/// After a "+" pick (within 10 minutes) the next chat's first message takes that pick; a chat
/// with history never does. Codex may reuse an empty new chat it made earlier, so the chat's
/// age is not used.
pub fn claim(store: &mut Store, tid: Uuid, now: u64, first: bool) -> Option<String> {
    let since = store.pending.as_ref()?.2;
    if now > since + 600_000 {
        store.pending = None;
        return None;
    }
    if !first || store.native.contains_key(&tid) {
        return None;
    }
    let (route, account, _) = store.pending.take()?;
    store.native.insert(tid, route);
    Some(account)
}
/// The chat's account for this turn: its own pick, else the one it inherits (sub-agents).
pub fn route(
    store: &mut Store,
    tid: Uuid,
    turn: Option<String>,
    inherited: Option<Route>,
) -> Option<Route> {
    let now = store.native.get(&tid).cloned().or(inherited);
    if let Some(turn) = turn {
        if let Some((last, value)) = store.turns.get(&tid)
            && *last == turn
        {
            return value.clone();
        }
        store.turns.insert(tid, (turn, now.clone()));
    }
    now
}
#[test]
fn stable_turn() {
    let mut s = Store::default();
    let id = Uuid::new_v4();
    let t = |key: &str| Some(key.to_owned());
    assert!(route(&mut s, id, t("a"), None).is_none());
    s.native.insert(
        id,
        Route {
            native: "demo".into(),
            target: "other".into(),
            effort: "low".into(),
        },
    );
    assert!(route(&mut s, id, t("a"), None).is_none());
    assert_eq!(route(&mut s, id, t("b"), None).unwrap().target, "other");
    assert!(route(&mut s, Uuid::new_v4(), t("b"), None).is_none());
    s.native.remove(&id);
    assert!(route(&mut s, id, t("b"), None).is_some());
    assert!(route(&mut s, id, t("c"), None).is_none());
}
#[test]
fn sub_agent_works_on_its_chats_account() {
    let levels = || ["low", "medium", "high"].map(String::from).to_vec();
    let mut p = Profile::new("Other", "Plan").unwrap();
    p.token = "fixture".into();
    p.account = "a".into();
    p.choose(
        ["gpt-6.3-astra", "gpt-6-luna"]
            .map(|id| Model {
                id: id.into(),
                levels: levels(),
            })
            .to_vec(),
    )
    .unwrap();
    let (astra, luna) = (p.alias("gpt-6.3-astra"), p.alias("gpt-6-luna"));
    let mut s = Store::default();
    s.profiles.push(p);
    let (chat, agent, nested) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let ask = |m: &str, e: &str| (m.to_owned(), e.to_owned());
    let t = |key: &str| Some(key.to_owned());
    let got = |r: Option<Route>| r.map(|r| (r.target, r.effort));
    s.asked.insert(chat, ask("gpt-6.2-sol", "low"));
    route(&mut s, chat, t("c0"), None);
    assert!(
        inherit(&s, chat, &ask("gpt-6.2-sol", "low")).is_none(),
        "Default chat"
    );
    s.native.insert(
        chat,
        Route {
            native: String::new(),
            target: astra.clone(),
            effort: "medium".into(),
        },
    );
    route(&mut s, chat, t("c1"), None);
    let same = inherit(&s, chat, &ask("gpt-6.2-sol", "low"));
    assert_eq!(
        got(same),
        Some((astra.clone(), "medium".into())),
        "as its chat"
    );
    let harder = inherit(&s, chat, &ask("gpt-6.2-sol", "high"));
    assert_eq!(
        got(harder.clone()),
        Some((astra.clone(), "high".into())),
        "own level"
    );
    let own = inherit(&s, chat, &ask("gpt-6-luna", "low"));
    assert_eq!(got(own), Some((luna, "low".into())), "own model");
    assert!(
        inherit(&s, chat, &ask("codex-auto-review", "low")).is_none(),
        "a model the account does not list stays on Default"
    );
    // Pinned for its turn, and an agent of an agent follows too.
    s.asked.insert(agent, ask("gpt-6.2-sol", "high"));
    assert!(route(&mut s, agent, t("a1"), harder).is_some());
    s.native.remove(&chat);
    route(&mut s, chat, t("c2"), None);
    assert!(route(&mut s, agent, t("a1"), None).is_some());
    let deep = inherit(&s, agent, &ask("gpt-6.2-sol", "high"));
    assert_eq!(
        got(route(&mut s, nested, t("n1"), deep)),
        Some((astra, "high".into()))
    );
    let next = inherit(&s, chat, &ask("gpt-6.2-sol", "high"));
    assert!(
        route(&mut s, agent, t("a2"), next).is_none(),
        "chat is back on Default"
    );
}
#[test]
fn suggestion_follows_the_last_answer() {
    let mut s = Store::default();
    let chat = Uuid::new_v4();
    let meta = json!({"thread_source":"composer_predictions","prediction_source_thread_id":chat.to_string()});
    assert_eq!(suggestion_for(&meta), Some(chat));
    assert_eq!(suggestion_for(&json!({"thread_source":"user"})), None);
    assert!(
        last_route(&s, chat).is_none(),
        "a Default chat stays on Default"
    );
    let to = |target: &str| Route {
        native: "demo".into(),
        target: target.into(),
        effort: "low".into(),
    };
    s.native.insert(chat, to("first"));
    route(&mut s, chat, Some("t1".into()), None);
    s.native.insert(chat, to("second"));
    assert_eq!(last_route(&s, chat).unwrap().target, "first");
    route(&mut s, chat, Some("t2".into()), None);
    assert_eq!(last_route(&s, chat).unwrap().target, "second");
    s.native.remove(&chat);
    route(&mut s, chat, Some("t3".into()), None);
    assert!(last_route(&s, chat).is_none(), "back on Default");
}

pub fn status() -> Result<String> {
    let (key, port) = desktop::link()?;
    let mut req = auth::agent(3)
        .get(format!("http://127.0.0.1:{port}/relay-status"))
        .header("Authorization", format!("Bearer {key}"))
        .call()?;
    let data =
        serde_json::from_str::<V>(&req.body_mut().with_config().limit(256).read_to_string()?)?;
    Ok(format!(
        "Temporary relay: {}. Verified chats: {}. Alternate selections: {}.",
        data["temporary"] == true,
        data["verified_chats"].as_u64().unwrap_or_default(),
        data["selected_plans"].as_u64().unwrap_or_default()
    ))
}

// ---- Always-on relay: the Codex line stays, a quiet relay runs while Codex runs.

const HANDOVER: &str = "Local\\GptAks.Handover";

/// The permanent line is safe only while the trusted GPT AKS hook can start the relay for a Codex
/// that opens with GPT AKS closed; without it Codex Default would have no endpoint.
pub fn hook_ready() -> bool {
    desktop::home()
        .ok()
        .and_then(|h| fs::read_to_string(h.join("config.toml")).ok())
        .is_some_and(|c| {
            c.contains("[hooks.state.\"gpt-aks@gpt-aks-local:hooks/hooks.json:user_prompt_submit")
        })
}
fn installed_url(home: &Path) -> Option<String> {
    let text = fs::read_to_string(home.join("config.toml")).ok()?;
    let t = toml::from_str::<toml::Table>(text.trim_start_matches('\u{feff}')).ok()?;
    let url = t.get("openai_base_url")?.as_str()?;
    (text.contains(TAG) && url.starts_with("http://127.0.0.1:") && url.contains("/gpt-aks-"))
        .then(|| url.to_owned())
}
fn filetime_now() -> u64 {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (unix.as_secs() + 11_644_473_600) * 10_000_000 + unix.subsec_nanos() as u64 / 100
}
/// Writes the line only when it is missing or stale, and remembers when it was written.
pub fn install_kept(a: &Shared) -> Result<()> {
    let url = enable(a)?;
    let home = desktop::home()?;
    if installed_url(&home).as_deref() != Some(url.as_str()) {
        update_config(&home, None)?;
        update_config(&home, Some(&url))?;
        let now = filetime_now();
        a.db.lock().unwrap().change(|s| {
            s.relay_since = now;
            Ok(())
        })?;
    }
    let since = a.db.lock().unwrap().data.relay_since;
    // A Codex started after the line was written sends everything through the relay.
    let live = codex_started().is_none_or(|oldest| since != 0 && oldest >= since);
    a.db.lock().unwrap().data.live = live;
    Ok(())
}
/// Oldest start time (FILETIME) of a running Codex Desktop process; None when Codex is closed.
pub fn codex_started() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::EnumProcesses;
    let mut pids = vec![0u32; 4096];
    let mut used = 0u32;
    unsafe {
        if EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut used) == 0 {
            return None;
        }
        let mut oldest = None;
        for &pid in &pids[..used as usize / 4] {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                continue;
            }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let mut times = [FILETIME::default(); 4];
            let [created, exited, kernel, user] = &mut times;
            if QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n) != 0
                && String::from_utf16_lossy(&buf[..n as usize])
                    .to_ascii_lowercase()
                    .contains("\\windowsapps\\openai.codex_")
                && GetProcessTimes(p, created, exited, kernel, user) != 0
            {
                let t = (created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64;
                oldest = Some(oldest.map_or(t, |o: u64| o.min(t)));
            }
            CloseHandle(p);
        }
        oldest
    }
}
/// After the window closes (or when the hook started GPT AKS): relay only, Default only, until
/// Codex has been closed for two checks or a newly opened GPT AKS window asks to take over.
pub fn background(a: &Shared) {
    unsafe {
        let ev = CreateEventW(std::ptr::null(), 0, 0, crate::wide(HANDOVER).as_ptr());
        let mut quiet = 0;
        loop {
            if crate::tray::QUIT.load(Ordering::Acquire) {
                break;
            }
            if !ev.is_null() && WaitForSingleObject(ev, 1000) == WAIT_OBJECT_0 {
                let end = Instant::now() + Duration::from_secs(10);
                while a.active.load(Ordering::Relaxed) > 0 && Instant::now() < end {
                    thread::sleep(Duration::from_millis(100));
                }
                break;
            }
            if ev.is_null() {
                thread::sleep(Duration::from_secs(1));
            }
            if a.active.load(Ordering::Relaxed) == 0 && codex_started().is_none() {
                quiet += 1;
                // Two quiet checks 5 s apart, as before the 1 s wake-ups.
                if quiet >= 10 {
                    break;
                }
            } else {
                quiet = 0;
            }
        }
        if !ev.is_null() {
            CloseHandle(ev);
        }
    }
}
/// A normal launch asks a background relay to hand over its port; false if none answered.
pub fn ask_handover() -> bool {
    unsafe {
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, crate::wide(HANDOVER).as_ptr());
        if ev.is_null() {
            return false;
        }
        SetEvent(ev);
        CloseHandle(ev);
        true
    }
}
/// Hook side: make sure the relay Codex points at is listening before the prompt is sent.
pub fn ensure_running() {
    let Some(url) = desktop::home().ok().and_then(|h| installed_url(&h)) else {
        return;
    };
    let Some(port) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|r| r.split('/').next())
        .and_then(|p| p.parse::<u16>().ok())
    else {
        return;
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let up = || TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok();
    if up() {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    let exe = exe.to_string_lossy().into_owned();
    if exe.contains(['\'', '"']) {
        return;
    }
    // Started through WMI: a child of the hook would live in Codex's
    // package (its AppData writes land in a private copy) and in its job.
    let script = format!(
        "Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='\"{exe}\" --relay'}} | Out-Null"
    );
    use std::os::windows::process::CommandExt;
    let started = crate::powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .status()
        .is_ok_and(|s| s.success());
    if started {
        let end = Instant::now() + Duration::from_secs(10);
        while !up() && Instant::now() < end {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

#[test]
fn new_chat_takes_the_plus_pick() {
    let t0 = 1_797_600_000_000;
    let route = Route {
        native: String::new(),
        target: "aks-x-astra".into(),
        effort: "high".into(),
    };
    let first = json!({"input":[{"type":"message","role":"developer","content":[]},{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}]});
    let later = json!({"input":[{"type":"message","role":"user","content":[]},{"type":"message","role":"assistant","content":[]},{"type":"message","role":"user","content":[]}]});
    let tools = json!({"input":[{"type":"message","role":"user","content":[]},{"type":"function_call_output","call_id":"x","output":""}]});
    assert!(first_turn(&first) && !first_turn(&later) && !first_turn(&tools));
    assert!(helper(&json!({"thread_source":"thread_title"})));
    assert!(!helper(&json!({"thread_source":"user"})) && !helper(&V::Null));
    // Codex 0.179 adds its own setup items to a new chat's first request.
    let setup = |more: V| {
        let mut b = json!({"input":[
            {"type":"additional_tools","role":"developer","tools":[]},
            {"type":"message","role":"developer","content":"rules"},
            {"type":"message","role":"user","content":"hi"},
            {"type":"configuration_update"}
        ]});
        if !more.is_null() {
            b["input"].as_array_mut().unwrap().push(more)
        }
        first_turn(&b)
    };
    assert!(setup(V::Null));
    for kind in [
        "reasoning",
        "compaction",
        "function_call",
        "custom_tool_call_output",
    ] {
        assert!(!setup(json!({"type":kind})), "{kind} is history");
    }
    assert!(!setup(
        json!({"type":"message","role":"assistant","content":"hello"})
    ));
    assert!(!first_turn(
        &json!({"previous_response_id":"r1","input":[{"role":"user","content":[]}]})
    ));
    let mut s = Store {
        pending: Some((route.clone(), "acct".into(), t0)),
        ..Default::default()
    };
    let (old, new, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        claim(&mut s, old, t0 + 1_000, first_turn(&later)),
        None,
        "a chat with history never takes it"
    );
    assert_eq!(
        claim(&mut s, new, t0 + 3_000, true).as_deref(),
        Some("acct")
    );
    assert!(s.pending.is_none() && s.native[&new].target == route.target);
    assert_eq!(
        claim(&mut s, other, t0 + 5_000, true),
        None,
        "only one chat takes it"
    );
    s.pending = Some((route, "acct".into(), t0));
    assert_eq!(
        claim(&mut s, other, t0 + 700_000, true),
        None,
        "gone after 10 minutes"
    );
    assert!(s.pending.is_none());
}
