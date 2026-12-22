use super::*;
use std::net::{TcpListener, TcpStream};

pub fn catalog(store: &Store) -> V {
    let mut all = vec![];
    let mut ps: Vec<_> = store.profiles.iter().filter(|p| p.ready()).collect();
    ps.sort_by_key(|p| (p.id != store.main, !p.pin));
    for p in ps {
        let mut models: Vec<_> = p.models.iter().collect();
        models.sort_by_key(|m| m.id != p.model);
        for m in models {
            let options = m
                .levels
                .iter()
                .map(|e| json!({"effort":e,"description":format!("{e} reasoning")}))
                .collect::<Vec<_>>();
            let default = if m.levels.contains(&p.effort) {
                Some(&p.effort)
            } else {
                m.levels
                    .iter()
                    .find(|s| *s == "medium")
                    .or(m.levels.first())
            };
            let label = match p.kind.as_str() {
                "API" => "API paid",
                "Plan" => "ChatGPT plan",
                _ => "Local",
            };
            all.push(json!({
 "slug":p.alias(&m.id),"display_name":format!("{} · {} · {}",p.name,m.id,label),
 "description":format!("{} via GPT AKS",label),"default_reasoning_level":default,
 "supported_reasoning_levels":options,"shell_type":"unified_exec","visibility":"list",
 "supported_in_api":true,"priority":all.len()+1,"additional_speed_tiers":[],"service_tiers":[],
 "upgrade":null,"base_instructions":"You are a coding assistant. Follow the user's instructions and respect the configured sandbox and tool permissions.",
 "model_messages":null,"include_skills_usage_instructions":true,"include_plugin_usage_instructions":true,
 "include_apps_usage_instructions":false,"default_reasoning_summary":"none","support_verbosity":false,
 "default_verbosity":null,"apply_patch_tool_type":"freeform","web_search_tool_type":"text",
 "truncation_policy":{"mode":"tokens","limit":10000},"supports_image_detail_original":false,
 "context_window":if p.kind=="Local"{65536}else{128000},"effective_context_window_percent":90,
 "experimental_supported_tools":[],"input_modalities":if p.kind=="Local"{vec!["text"]}else{vec!["text","image"]},
 "supports_search_tool":false,"supports_experimental_context":false,"use_responses_lite":false,
 "supports_reasoning_effort_updates":!options.is_empty(),"node_repl_disabled":true
 }));
        }
    }
    json!({"models":all})
}
pub fn resolve(s: &Store, alias: &str) -> Result<(Profile, Model)> {
    for p in s.profiles.iter().filter(|p| p.ready()) {
        if !alias.starts_with(&format!("aks-{}-", p.id)) {
            continue;
        }
        if let Some(m) = p.models.iter().find(|m| p.alias(&m.id) == alias) {
            return Ok((p.clone(), m.clone()));
        }
    }
    bail!("Unknown or disabled selection. Refresh the GPT AKS model list.")
}
pub fn selection(db: &mut Vault, t: Uuid, alias: &str) -> Result<(Profile, Model, Option<String>)> {
    let mut route = db.data.routes.get(&t).cloned();
    if route.as_ref().is_some_and(|r| r.native != alias) {
        db.change(|s| {
            s.routes.remove(&t);
            Ok(())
        })?;
        route = None;
    }
    let (mut p, m) = resolve(
        &db.data,
        route.as_ref().map_or(alias, |r| r.target.as_str()),
    )?;
    p.effort.clear();
    Ok((p, m, route.map(|r| r.effort)))
}
pub fn prepare(mut body: V, p: &Profile, m: &Model) -> Result<V> {
    let effort = body["reasoning"]["effort"]
        .as_str()
        .unwrap_or("")
        .to_string();
    ensure!(
        effort.is_empty() || m.levels.contains(&effort),
        "Thinking level unavailable for this model. Choose a supported level."
    );
    let cloud = p.kind != "Local";
    let input = body["input"]
        .as_array_mut()
        .context("Missing message history.")?;
    // Reasoning after the last user message was made by this same route (turns are pinned),
    // so it can be passed back; older reasoning may belong to another account and is dropped.
    let turn_start = input.iter().rposition(|i| i["role"] == "user").unwrap_or(0);
    let mut i = 0;
    input.retain(|item| {
        i += 1;
        if item["type"] == "reasoning" {
            return cloud && i - 1 > turn_start && item["encrypted_content"].is_string();
        }
        !matches!(
            item["type"].as_str(),
            Some(
                "compaction"
                    | "item_reference"
                    | "web_search_call"
                    | "file_search_call"
                    | "computer_call"
                    | "image_generation_call"
                    | "tool_search_call"
                    | "tool_search_output"
            )
        )
    });
    for row in input.iter_mut() {
        if let Some(o) = row.as_object_mut() {
            o.remove("id");
        }
        if row["role"] == "system" {
            row["role"] = json!("developer")
        }
    }
    ensure!(!input.is_empty(), "Missing usable history.");
    let mut out = json!({"model":m.id,"input":input,"stream":true,"store":false});
    if !effort.is_empty() {
        out["reasoning"] = json!({"effort":effort})
    }
    // Same fields Codex sends on Default: without the cache key every step of a task is billed
    // as fresh input, which emptied the 5-hour limit in minutes.
    if let Some(v) = body.get("prompt_cache_key").filter(|v| v.is_string()) {
        out["prompt_cache_key"] = v.clone()
    }
    if cloud {
        if let Some(text) = body.get("text").filter(|v| v.is_object()) {
            out["text"] = text.clone()
        }
        if !effort.is_empty() {
            out["include"] = json!(["reasoning.encrypted_content"])
        }
    }
    if let Some(instr) = body["instructions"].as_str() {
        out["instructions"] = json!(instr)
    }
    if let Some(tools) = body["tools"].as_array() {
        let allowed: Vec<_> = tools
            .iter()
            .filter(|t| {
                matches!(
                    t["type"].as_str(),
                    Some("function" | "custom" | "namespace")
                )
            })
            .cloned()
            .collect();
        if !allowed.is_empty() {
            out["tools"] = V::Array(allowed);
            for key in ["parallel_tool_calls", "tool_choice"] {
                if let Some(v) = body.get(key).filter(|v| !v.is_null()) {
                    out[key] = v.clone()
                }
            }
        }
    }
    Ok(out)
}
/// A Codex request for a plan account, kept as Codex built it so its cache and tools stay intact.
/// Earlier reasoning and the chat's summary stay in: dropping them breaks the cache from that
/// point on and loses the summarised part of a long chat. See `drop_sealed`.
pub fn codex_body(mut body: V, m: &Model) -> Result<V> {
    let effort = body["reasoning"]["effort"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    ensure!(
        effort.is_empty() || m.levels.contains(&effort),
        "Thinking level unavailable for this model. Choose a supported level."
    );
    // Auto: OpenAI refuses an empty level, a missing one means the model's own default.
    if effort.is_empty()
        && let Some(r) = body["reasoning"].as_object_mut()
    {
        r.remove("effort");
    }
    body["model"] = json!(m.id);
    ensure!(
        body["input"].as_array().is_some_and(|i| !i.is_empty()),
        "Missing message history."
    );
    Ok(body)
}
/// A level this app put into a chat: the item it stands before, a print of the item ahead of it,
/// and the level.
type Mark = (usize, u64, String);
/// The levels put into each chat, so later requests repeat them at the same places.
static MARKS: std::sync::Mutex<std::collections::BTreeMap<Uuid, Vec<Mark>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn own_level(item: &V) -> Option<&str> {
    (item["type"] == "configuration_update")
        .then(|| item["reasoning"]["effort"].as_str())
        .flatten()
}
/// The level a request from Codex really runs at: its last `configuration_update` wins over the
/// request's own setting.
fn asked_level(body: &V) -> &str {
    body["input"]
        .as_array()
        .and_then(|i| i.iter().rev().find_map(own_level))
        .or_else(|| body["reasoning"]["effort"].as_str())
        .unwrap_or("")
}
/// Makes a request run at `level`. Codex writes its own level into the chat, which beats the
/// request's setting; and changing that setting makes OpenAI read the whole chat again at full
/// price. So the setting stays as Codex sent it and the level goes in as an update at the end,
/// repeated at the same place from then on.
fn set_level(body: &mut V, m: &Model, level: &str, marks: &mut Vec<Mark>) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let update = |l: &str| json!({"type":"configuration_update","reasoning":{"effort":l}});
    let valid = |l: &str| m.levels.iter().any(|x| x == l);
    let updates = auth::version(&m.id).is_none_or(|v| v >= (6, 0));
    let base = if valid("medium") { "medium" } else { level };
    let top = body["reasoning"]["effort"].as_str().unwrap_or("");
    let top = if !updates {
        level
    } else if valid(top) {
        top
    } else {
        base
    }
    .to_owned();
    if !body["reasoning"].is_object() {
        body["reasoning"] = json!({});
    }
    body["reasoning"]["effort"] = json!(top);
    let Some(input) = body["input"].as_array_mut() else {
        return;
    };
    if !updates {
        // Models before GPT-6 know no updates: the request's setting is all there is.
        input.retain(|i| i["type"] != "configuration_update");
        return;
    }
    for item in input.iter_mut() {
        if own_level(item).is_some_and(|l| !valid(l)) {
            item["reasoning"]["effort"] = json!(base);
        }
    }
    let before = |i: usize| {
        let mut h = DefaultHasher::new();
        i.checked_sub(1).map(|i| input[i].to_string()).hash(&mut h);
        h.finish()
    };
    // History that was summed up or edited: what was put in after that point is gone too.
    let good = marks
        .iter()
        .take_while(|(i, print, l)| *i <= input.len() && before(*i) == *print && valid(l))
        .count();
    marks.truncate(good);
    let codex = input.iter().rposition(|i| own_level(i).is_some());
    let now = match (marks.last(), codex) {
        (Some((i, _, l)), c) if c.is_none_or(|c| *i >= c) => l.as_str(),
        (_, Some(c)) => own_level(&input[c]).unwrap_or(""),
        _ => &top,
    };
    if now != level {
        // Over Codex's own update if that is last, before a request to sum up, else at the end.
        let n = input.len();
        let last = input
            .last()
            .map_or("", |i| i["type"].as_str().unwrap_or(""));
        let at = n - usize::from(matches!(
            last,
            "configuration_update" | "compaction_trigger"
        ));
        marks.retain(|x| x.0 != at);
        marks.push((at, before(at), level.into()));
    }
    for (i, _, l) in marks.iter().rev() {
        match input.get_mut(*i) {
            Some(item) if own_level(item).is_some() => item["reasoning"]["effort"] = json!(l),
            _ => input.insert(*i, update(l)),
        }
    }
}
#[test]
fn the_picked_level_wins_and_the_start_of_the_chat_never_changes() {
    let m = Model {
        id: "gpt-6-luna".into(),
        levels: auth::CODEX_LEVELS.map(String::from).to_vec(),
    };
    let user = |t: &str| json!({"type":"message","role":"user","content":t});
    let answer = |t: &str| json!({"type":"message","role":"assistant","content":t});
    let config = |l: &str| json!({"type":"configuration_update","reasoning":{"effort":l}});
    let mut marks = vec![];
    let mut run = |input: &[V], level: &str, id: &str| {
        let mut b = json!({"reasoning":{"effort":"low","summary":"auto"},"input":input});
        let m = Model {
            id: id.into(),
            ..m.clone()
        };
        set_level(&mut b, &m, level, &mut marks);
        assert_eq!(asked_level(&b), level);
        b
    };
    // Codex writes "low" into a new chat; the user picked high, then medium, then medium again.
    let mut chat = vec![user("a"), config("low")];
    let mut sent = vec![run(&chat, "high", "gpt-6-luna")];
    assert_eq!(sent[0]["input"], json!([user("a"), config("high")]));
    for (k, level) in ["medium", "medium", "xhigh", "low"].iter().enumerate() {
        chat.extend([answer(&format!("{k}")), user(&format!("{k}"))]);
        sent.push(run(&chat, level, "gpt-6-luna"));
    }
    for pair in sent.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!(a["reasoning"], b["reasoning"], "the setting never changes");
        let (a, b) = (
            a["input"].as_array().unwrap(),
            b["input"].as_array().unwrap(),
        );
        assert_eq!(a[..], b[..a.len()], "what was sent is sent again as it was");
    }
    // The same request once more (a retry) is the same; Codex's own later change is overruled.
    assert_eq!(run(&chat, "low", "gpt-6-luna"), sent[4]);
    chat.extend([answer("z"), user("z"), config("xhigh")]);
    run(&chat, "low", "gpt-6-luna");
    // Summed up: old places are forgotten, the level still holds.
    let short = [json!({"type":"compaction"}), user("n")];
    assert_eq!(
        run(&short, "high", "gpt-6-luna")["input"],
        json!([short[0], short[1], config("high")])
    );
    let ask = [user("n"), json!({"type":"compaction_trigger"})];
    let out = run(&ask, "xhigh", "gpt-6-luna");
    assert_eq!(out["input"][2]["type"], "compaction_trigger", "stays last");
    // Before GPT-6: only the request's setting, no updates.
    let old = run(&[user("a"), config("low")], "high", "gpt-5.6-luna");
    assert_eq!(old["input"], json!([user("a")]));
    assert_eq!(old["reasoning"]["effort"], "high");
    // A level this account's model does not offer ("ultra") is never passed on.
    let mut b =
        json!({"reasoning":{"effort":"ultra"},"input":[user("a"),config("ultra"),user("b")]});
    set_level(&mut b, &m, "high", &mut vec![]);
    assert!(!b.to_string().contains("ultra") && asked_level(&b) == "high");
}
/// Tools and Codex's first instructions are the same in every chat. A plan's server reuses them
/// for a new chat by itself; the API does so only up to a marked place.
fn share_start(body: &mut serde_json::Map<String, V>, m: &Model) {
    if auth::version(&m.id).is_some_and(|v| v >= (5, 6))
        && let Some(first) = body["input"]
            .as_array_mut()
            .and_then(|i| i.iter_mut().find(|i| i["type"] == "message"))
            .filter(|i| i["role"] == "developer")
        && let Some(part) = first["content"].as_array_mut().and_then(|c| c.last_mut())
        && part["type"] == "input_text"
    {
        part["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
        // Codex's key is one per chat, which keeps each chat's cache to itself.
        body.remove("prompt_cache_key");
    }
}
#[test]
fn only_the_shared_start_is_marked() {
    let part = |t: &str| json!([{"type":"input_text","text":t}]);
    let body = json!({"prompt_cache_key":"thread-1","input":[
        {"type":"additional_tools","role":"developer","tools":[]},
        {"type":"message","role":"developer","content":part("rules")},
        {"type":"message","role":"developer","content":part("this chat")},
        {"type":"message","role":"user","content":part("hi")}]});
    let mark = |id: &str, mut b: V| {
        let m = Model {
            id: id.into(),
            levels: vec![],
        };
        share_start(b.as_object_mut().unwrap(), &m);
        b
    };
    let out = mark("gpt-6-luna", body.clone());
    assert_eq!(
        out.to_string().matches("prompt_cache_breakpoint").count(),
        1
    );
    assert!(out["input"][1]["content"][0]["prompt_cache_breakpoint"].is_object());
    assert!(out["prompt_cache_key"].is_null());
    assert_eq!(
        mark("gpt-5.5", body.clone()),
        body,
        "older models know no marks"
    );
    let plain = json!({"input":[{"type":"message","role":"user","content":part("hi")}]});
    assert_eq!(mark("gpt-6-luna", plain.clone()), plain);
}
/// The warning before a long chat's first message on another account. A chat nobody has answered
/// yet is only instructions and tools: nothing to warn about, whatever its size.
fn cost_note(body: &V, len: usize) -> String {
    let size = len / 4;
    let answered = body["input"]
        .as_array()
        .is_some_and(|i| i.iter().any(|m| m["role"] == "assistant"));
    if size < 40_000 || !answered {
        return String::new();
    }
    format!(
        "\n\nThis chat is about {}k tokens. This account has no cache for it yet, so this first message reads it all at full price (a long chat can take 5-10% of a 5-hour limit; an API key is billed for it). A new chat costs far less.",
        size / 1000
    )
}
#[test]
fn every_level_reaches_openai_and_auto_is_left_out() {
    let m = Model {
        id: "gpt-6-luna".into(),
        levels: auth::CODEX_LEVELS.map(String::from).to_vec(),
    };
    let ask = |level: &str| {
        let body = json!({"model":"x","input":[{"role":"user"}],
            "reasoning":{"effort":level,"summary":"auto"}});
        codex_body(body, &m)
    };
    for level in auth::CODEX_LEVELS {
        assert_eq!(ask(level).unwrap()["reasoning"]["effort"], level);
    }
    assert_eq!(ask("").unwrap()["reasoning"], json!({"summary":"auto"}));
    assert!(ask("ultra").is_err());
}
#[test]
fn only_a_chat_with_answers_is_called_long() {
    let new = json!({"input":[{"role":"developer"},{"role":"user"}]});
    let old = json!({"input":[{"role":"user"},{"role":"assistant"},{"role":"user"}]});
    assert!(cost_note(&new, 300_000).is_empty());
    assert!(cost_note(&old, 100_000).is_empty());
    assert!(cost_note(&old, 300_000).contains("75k"));
}
/// For an account that refuses encrypted items made by another one: removes earlier turns'
/// reasoning and the summary. False if there was nothing to remove.
fn drop_sealed(body: &mut V) -> bool {
    let Some(input) = body["input"].as_array_mut() else {
        return false;
    };
    let before = input.len();
    let turn_start = input.iter().rposition(|i| i["role"] == "user").unwrap_or(0);
    let mut i = 0;
    input.retain(|item| {
        i += 1;
        match item["type"].as_str() {
            Some("reasoning") => i - 1 > turn_start,
            Some("compaction") => false,
            _ => true,
        }
    });
    input.len() < before && !input.is_empty()
}
fn response(s: &mut TcpStream, status: u16, mime: &str, body: &[u8]) -> Result<()> {
    write!(
        s,
        "HTTP/1.1 {status} {}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        if status == 200 { "OK" } else { "Error" },
        body.len()
    )?;
    s.write_all(body)?;
    Ok(())
}
fn reject(s: &mut TcpStream, status: u16, msg: &str) -> Result<()> {
    response(
        s,
        status,
        "application/json",
        &serde_json::to_vec(
            &json!({"error":{"message":msg,"type":"gpt_aks_error","code":"gpt_aks_request_failed"}}),
        )?,
    )
}
fn closed(s: &TcpStream) -> bool {
    let mut b = [0];
    if s.set_nonblocking(true).is_err() {
        return true;
    }
    let ended = !matches!(s.peek(&mut b),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock);
    let _ = s.set_nonblocking(false);
    ended
}
/// Chats whose history this account has already read (and cached) while GPT AKS runs.
static WARM: std::sync::Mutex<std::collections::BTreeSet<(Uuid, String)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
fn handle(s: &mut TcpStream, a: &Shared, started: &mut bool) -> Result<()> {
    let timeout = Some(Duration::from_secs(12));
    s.set_read_timeout(timeout)?;
    s.set_write_timeout(timeout)?;
    let mut buf = vec![];
    let mut chunk = [0; 8192];
    let mut turn = None;
    let mut helper = false;
    let mut hint = None;
    let mut parent = None;
    let mut asked = Default::default();
    let mut fwd: Vec<(String, Vec<u8>)> = vec![];
    let (offset, len, tid, picker, native) = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        ensure!(buf.len() < 65536, "Request headers too long.");
        let mut headers = [httparse::EMPTY_HEADER; 128];
        let mut req = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(offset) = req.parse(&buf)? else {
            continue;
        };
        let hdr = |name: &str| {
            req.headers
                .iter()
                .find(|x| x.name.eq_ignore_ascii_case(name))
                .map(|x| x.value)
        };
        if hdr("origin").is_some() || hdr("host") != Some(s.local_addr()?.to_string().as_bytes()) {
            return reject(s, 403, "Local clients only.");
        }
        fwd = req
            .headers
            .iter()
            .map(|h| (h.name.to_ascii_lowercase(), h.value.to_vec()))
            .filter(|(k, _)| relay::forward(k))
            .collect();
        let path = req.path.unwrap_or("").split('?').next().unwrap_or("");
        let tid = hdr("thread-id")
            .and_then(|x| std::str::from_utf8(x).ok())
            .and_then(|s| Uuid::parse_str(s).ok());
        if let Some(challenge) = path
            .strip_prefix("/proof/")
            .filter(|x| x.len() == 43 && valid_model(x))
        {
            return response(
                s,
                200,
                "text/plain",
                desktop::proof(&a.session, challenge).as_bytes(),
            );
        }
        let native = if path.starts_with("/gpt-aks-") {
            let prefix =
                a.db.lock()
                    .unwrap()
                    .data
                    .relay
                    .clone()
                    .context("Relay test inactive")?;
            let dest = relay::check(s, &req, &prefix)?;
            a.db.lock().unwrap().data.live = true;
            if hdr("upgrade").is_some() {
                s.write_all(b"HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
                return Ok(());
            }
            ensure!(hdr("authorization").is_some(), "Codex is not signed in.");
            if req.method == Some("GET") {
                break (offset, 0, None, false, Some(dest));
            }
            let meta: V = hdr("x-codex-turn-metadata")
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or_default();
            turn = meta["turn_id"]
                .as_str()
                .or_else(|| meta["turnId"].as_str())
                .filter(|s| !s.is_empty() && s.len() < 128)
                .map(str::to_owned);
            helper = relay::helper(&meta);
            hint = relay::suggestion_for(&meta);
            parent = hdr("x-codex-parent-thread-id")
                .and_then(|x| Uuid::parse_str(std::str::from_utf8(x).ok()?).ok());
            asked = ["model", "reasoning_effort"]
                .map(|k| meta[k].as_str().unwrap_or("").to_owned())
                .into();
            Some(dest)
        } else {
            None
        };
        if native.is_none()
            && hdr("authorization") != Some(format!("Bearer {}", a.session).as_bytes())
        {
            return reject(s, 401, "Open GPT AKS to reconnect.");
        }
        if req.method == Some("GET") && path == "/relay-status" {
            let db = a.db.lock().unwrap();
            let status = json!({"temporary":db.data.relay.is_some(),"verified_chats":db.data.seen.len(),"selected_plans":db.data.native.len()});
            return response(s, 200, "application/json", &serde_json::to_vec(&status)?);
        }
        if req.method == Some("GET") && path == "/v1/models" {
            let catalog = catalog(&a.db.lock().unwrap().data);
            return response(s, 200, "application/json", &serde_json::to_vec(&catalog)?);
        }
        if req.method != Some("POST")
            || (native.is_none() && !matches!(path, "/v1/responses" | "/picker"))
        {
            return reject(s, 404, "Only Responses requests are supported.");
        }
        ensure!(
            hdr("transfer-encoding").is_none() && hdr("content-encoding").is_none(),
            "Compressed requests unavailable."
        );
        let size = hdr("content-length")
            .and_then(|x| std::str::from_utf8(x).ok())
            .and_then(|s| s.parse::<usize>().ok())
            .context("Invalid request length.")?;
        ensure!(
            // Codex resends the whole chat, screenshots included, every turn.
            (1..=256 * 1024 * 1024).contains(&size),
            "Request too large. Limit is 256 MB."
        );
        break (offset, size, tid, path == "/picker", native);
    };
    let n = buf.len();
    ensure!(n <= offset + len, "Unexpected extra request.");
    buf.resize(offset + len, 0);
    s.read_exact(&mut buf[n..])?;
    let mut native_route = None;
    let mut tid = tid;
    if let Some(path) = &native {
        if path.split('?').next() == Some("/responses") && hint.is_some() {
            native_route =
                hint.and_then(|chat| relay::last_route(&a.db.lock().unwrap().data, chat));
            if native_route.is_some() {
                tid = hint;
            }
        } else if path.split('?').next() == Some("/responses") {
            let id = tid.context("Missing thread ID.")?;
            // A waiting "+" pick goes to the first message of a new chat, never a sub-agent's or
            // a hidden helper's (the one that names the chat is sent first).
            // The body is parsed (outside the lock) only while a pick waits.
            let first = !helper
                && a.db.lock().unwrap().data.pending.is_some()
                && !fwd
                    .iter()
                    .any(|(k, _)| k == "x-openai-subagent" || k == "x-codex-parent-thread-id")
                && serde_json::from_slice::<V>(&buf[offset..]).is_ok_and(|b| relay::first_turn(&b));
            let mut db = a.db.lock().unwrap();
            db.data.seen.insert(id);
            if let Some(account) = relay::claim(&mut db.data, id, relay::now_ms(), first) {
                db.allowed.insert((id, account));
            }
            let inherited = parent.and_then(|chat| relay::inherit(&db.data, chat, &asked));
            db.data.asked.insert(id, asked);
            native_route = relay::route(&mut db.data, id, turn, inherited);
            // What the user allowed for the chat holds for its sub-agents: no dialog mid-work.
            if let (Some(chat), Some(r)) = (parent, &native_route)
                && let Ok((p, _)) = resolve(&db.data, &r.target)
                && db.allowed.contains(&(chat, p.id.clone()))
            {
                db.allowed.insert((id, p.id.clone()));
                WARM.lock().unwrap().insert((id, p.id));
            }
        } else if tid.is_some_and(|id| a.db.lock().unwrap().data.native.contains_key(&id)) {
            bail!("Switch to Default for this operation.");
        }
        if native_route.is_none() {
            return relay::default_request(s, started, path, &buf, offset, a);
        }
    }
    // With the window closed chats keep the accounts they were already allowed; anything that
    // needs a dialog (a pick, a new account for a chat) waits for the window.
    let background = a.db.lock().unwrap().data.background;
    if background && picker {
        return reject(s, 503, "Open GPT AKS to pick an account.");
    }
    let body: V = serde_json::from_slice(&buf[offset..]).context("Invalid request.")?;
    drop(buf);
    if picker {
        ensure!(len <= 32768, "Invalid command");
        let reply = picker::pick(a, serde_json::from_value(body)?)
            .unwrap_or_else(|e| format!("GPT AKS: {e}"));
        return response(s, 200, "text/plain", reply.as_bytes());
    }
    let tid = tid.context("Missing Codex thread ID. Start a GPT AKS chat.")?;
    let (p, m, effort, approved) = {
        let mut db = a.db.lock().unwrap();
        let alias = body["model"].as_str().context("Missing model.")?;
        let (p, m, effort) = if let Some(route) = native_route {
            let (p, m) = resolve(&db.data, &route.target)?;
            ensure!(
                db.allowed.contains(&(tid, p.id.clone())),
                "Reselect the account for this chat."
            );
            // A suggestion keeps the thinking level Codex asked for, if this model has it.
            let own = asked_level(&body);
            let effort =
                (hint.is_none() || !m.levels.iter().any(|l| l == own)).then_some(route.effort);
            (p, m, effort)
        } else {
            selection(&mut db, tid, alias)?
        };
        let approved = db.allowed.contains(&(tid, p.id.clone()));
        (p, m, effort, approved)
    };
    // Nobody asked for a suggestion: no dialog, and never a first full read of a chat for it.
    if hint.is_some() && !WARM.lock().unwrap().contains(&(tid, p.id.clone())) {
        return reject(s, 503, "No suggestion for this chat yet.");
    }
    let mut body = body;
    let plan = p.kind == "Plan";
    // OpenAI's own API takes a normal chat's request as Codex built it, tool search included:
    // rebuilt, every tool goes along in full (three times the tokens).
    let whole = plan || (native.is_some() && p.kind == "API");
    // Auto (an empty level) is a local model's own default.
    let level = effort
        .filter(|l| !whole || !l.is_empty())
        .unwrap_or_else(|| asked_level(&body).to_owned());
    if !whole {
        if body["reasoning"].is_object() {
            body["reasoning"]["effort"] = json!(level)
        } else {
            body["reasoning"] = json!({"effort":level})
        }
    } else if m.levels.contains(&level) {
        let mut all = MARKS.lock().unwrap();
        let marks = all.entry(tid).or_default();
        if hint.is_some() {
            // Reads the chat as it was sent, then its own level, which the chat does not keep.
            set_level(&mut body, &m, &level, &mut marks.clone())
        } else {
            set_level(&mut body, &m, &level, marks)
        }
    }
    if native.is_some()
        && !whole
        && let Some(items) = body["input"].as_array_mut()
    {
        items.retain(|v| {
            matches!(
                v["type"].as_str(),
                Some(
                    "message"
                        | "reasoning"
                        | "additional_tools"
                        | "function_call"
                        | "function_call_output"
                        | "custom_tool_call"
                        | "custom_tool_call_output"
                )
            ) || (v.get("type").is_none() && v.get("role").is_some())
        });
    }
    let mut out = if whole {
        // Codex's Fast switch belongs to its plan; on an API key it would double the price.
        if !plan && let Some(o) = body.as_object_mut() {
            o.remove("service_tier");
            share_start(o, &m);
        }
        codex_body(body, &m)?
    } else {
        prepare(body, &p, &m)?
    };
    // Prompt cache lives per account, so a long chat's first message on another account is
    // billed in full (~200k tokens took 8% of a Plus 5-hour limit).
    let cost = cost_note(&out, len);
    if !approved && background {
        return reject(s, 503, "Open GPT AKS to allow this account for this chat.");
    }
    if !approved {
        let label = format!(
            "{}\n\nAllow this account for this local chat until GPT AKS closes? Available history, files and tool results can be sent to it. {}\n\nChat …{}",
            format_args!(
                "{} · {} · {} · {}",
                p.name,
                p.kind,
                m.id,
                if level.is_empty() { "Auto" } else { &level }
            ),
            if p.kind == "API" {
                "API usage is billed separately."
            } else {
                ""
            },
            &tid.to_string()[28..]
        ) + &cost;
        if !picker::confirm("Allow this account in Codex?", &label) || closed(s) {
            return reject(s, 400, "Cancelled in GPT AKS.");
        }
        let mut db = a.db.lock().unwrap();
        let saved = db.get(&p.id)?;
        ensure!(
            saved.ready()
                && saved.client == p.client
                && saved.identity == p.identity
                && saved.name == p.name,
            "Profile changed."
        );
        db.allowed.insert((tid, p.id.clone()));
    } else if !background
        && !cost.is_empty()
        && !WARM.lock().unwrap().contains(&(tid, p.id.clone()))
    {
        // A chat switched in Codex is already allowed: still ask before the uncached message.
        if !picker::confirm(
            "Long chat on another account",
            &format!("{} · {}{}", p.name, m.id, cost),
        ) || closed(s)
        {
            return reject(s, 400, "Cancelled in GPT AKS.");
        }
    }
    let current = auth::access(a, &p.id)?;
    ensure!(
        current.ready()
            && current.models.iter().any(|x| x.id == m.id)
            && current.name == p.name
            && current.port == p.port
            && current.client == p.client
            && current.identity == p.identity
            && (p.kind != "API" || p.token == current.token),
        "Selection changed. Send again."
    );
    ensure!(!closed(s), "Desktop cancelled.");
    let send = |out: &V| {
        let mut call = auth::agent(900)
            .post(format!("{}/responses", current.url()))
            .content_type("application/json")
            .header("Accept", "text/event-stream");
        if whole {
            // Same request Codex itself sends, with this account's own login.
            for (k, v) in &fwd {
                call = call.header(k.as_str(), v.as_slice());
            }
        }
        if plan {
            call = call.header("chatgpt-account-id", current.account.as_str());
        }
        if current.kind != "Local" {
            call = call.header("Authorization", format!("Bearer {}", current.token))
        }
        call.send(serde_json::to_vec(out)?)
            .map_err(|_| anyhow!("Connection failed. Check your account or local server."))
    };
    let mut upstream = send(&out)?;
    if whole && upstream.status().as_u16() == 400 && drop_sealed(&mut out) {
        a.post(Event::Trace(
            "Sealed items refused, sent without them".into(),
        ));
        upstream = send(&out)?;
    }
    let status = upstream.status().as_u16();
    if status != 200 {
        if env::args().nth(1).as_deref() == Some("--relay-trial") {
            println!("Plan HTTP {status}");
        }
        let reason = auth::problem(status);
        a.post(Event::Alert(format!("{}  ·  {status}  {reason}", p.name)));
        return reject(s, status, reason);
    }
    WARM.lock().unwrap().insert((tid, p.id.clone()));
    a.post(Event::Trace(format!(
        "Accepted  ·  {}  /  {}  /  {}",
        p.name,
        m.id,
        if level.is_empty() { "Auto" } else { &level }
    )));
    *started = true;
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n")?;
    if plan {
        if let Some(u) = usage::from_headers(
            upstream
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str(), v.to_str().ok()?))),
        ) {
            usage::note(a, &p.id, u)
        }
        // Codex reads this account's usage from these, so its own usage meter stays right.
        for (name, val) in upstream.headers() {
            if name.as_str().starts_with("x-codex-")
                && let Ok(v) = val.to_str()
            {
                write!(s, "{name}: {v}\r\n")?;
            }
        }
    }
    s.write_all(b"\r\n")?;
    #[cfg(test)]
    if native.is_some() {
        let db = a.db.lock().unwrap();
        let index = db
            .data
            .profiles
            .iter()
            .position(|p| p.token == current.token && p.sub == current.sub)
            .context("unmatched identity")?;
        println!(
            "Plan HTTPS {} identity={} sent={} effort={}",
            status,
            index + 1,
            out["model"],
            out["reasoning"]["effort"]
        );
        return audit_stream(upstream.body_mut().as_reader(), s);
    }
    let mut reader = upstream.body_mut().as_reader();
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        s.write_all(&chunk[..n])?
    }
    Ok(())
}
pub fn start(listener: TcpListener, app: Shared) {
    thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            if app.active.load(Ordering::Relaxed) >= 16 {
                continue;
            }
            let a = app.clone();
            a.active.fetch_add(1, Ordering::Relaxed);
            thread::spawn(move || {
                let mut started = false;
                if let Err(e) = handle(&mut socket, &a, &mut started)
                    && !started
                {
                    let _ = reject(&mut socket, 400, &e.to_string());
                }
                a.active.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
}

#[cfg(test)]
pub fn audit_stream(input: impl Read, s: &mut TcpStream) -> Result<()> {
    use std::io::BufRead;
    for line in std::io::BufReader::new(input).split(b'\n') {
        let b = line?;
        if let Some(raw) = b.strip_prefix(b"data:")
            && let Ok(v) = serde_json::from_slice::<V>(raw)
            && v["type"] == "response.completed"
        {
            let r = &v["response"];
            println!(
                "Server model={} effort={} reasoning_tokens={}",
                r["model"],
                r["reasoning"]["effort"],
                r["usage"]["output_tokens_details"]["reasoning_tokens"]
            );
        }
        s.write_all(&b)?;
        s.write_all(b"\n")?;
    }
    Ok(())
}

#[test]
fn plan_request_keeps_cache_and_turn_reasoning() -> Result<()> {
    let mut p = Profile::new("Other", "Plan")?;
    p.token = "fixture".into();
    let m = Model {
        id: "gpt-6.3-astra".into(),
        levels: vec!["high".into()],
    };
    let body = json!({
    "model":"x","prompt_cache_key":"thread-1","parallel_tool_calls":true,"tool_choice":"auto",
    "text":{"verbosity":"low"},"reasoning":{"effort":"high"},
    "tools":[{"type":"function","name":"shell"},{"type":"web_search"}],
    "input":[
        {"type":"message","role":"user","content":"old"},
        {"type":"reasoning","id":"rs_old","encrypted_content":"OLD"},
        {"type":"message","role":"user","content":"new"},
        {"type":"reasoning","id":"rs_new","encrypted_content":"NEW"},
        {"type":"function_call","id":"fc","call_id":"c","name":"shell","arguments":"{}"},
        {"type":"reasoning","summary":[]}
    ]});
    let out = prepare(body.clone(), &p, &m)?;
    assert_eq!(out["prompt_cache_key"], "thread-1");
    assert_eq!(out["parallel_tool_calls"], true);
    assert_eq!(out["text"]["verbosity"], "low");
    assert_eq!(out["include"][0], "reasoning.encrypted_content");
    let kept: Vec<_> = out["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "reasoning")
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["encrypted_content"], "NEW");
    assert!(kept[0].get("id").is_none());
    assert_eq!(out["tools"].as_array().unwrap().len(), 1);
    p.kind = "Local".into();
    let local = prepare(body, &p, &m)?;
    assert!(local.get("include").is_none() && local.get("text").is_none());
    assert!(
        local["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["type"] != "reasoning")
    );
    assert_eq!(local["prompt_cache_key"], "thread-1");
    Ok(())
}

#[test]
fn plan_keeps_codex_request() -> Result<()> {
    let m = Model {
        id: "gpt-6.2-sol".into(),
        levels: vec!["low".into(), "high".into()],
    };
    let body = json!({
    "model":"gpt-6.3-astra","prompt_cache_key":"thread-1","parallel_tool_calls":true,
    "include":["reasoning.encrypted_content"],"reasoning":{"effort":"high","summary":"auto"},
    "tools":[{"type":"function","name":"shell"},{"type":"web_search"}],
    "input":[
        {"type":"compaction","encrypted_content":"OTHER"},
        {"type":"message","role":"user","content":"old"},
        {"type":"reasoning","encrypted_content":"OLD"},
        {"type":"message","role":"user","content":"new"},
        {"type":"reasoning","encrypted_content":"NEW"},
        {"type":"function_call","call_id":"c","name":"shell","arguments":"{}"}
    ]});
    let all = body["input"].clone();
    let mut out = codex_body(body, &m)?;
    assert_eq!(out["input"], all, "history passes unchanged");
    assert_eq!(out["model"], "gpt-6.2-sol");
    assert_eq!(
        out["prompt_cache_key"], "thread-1",
        "cache key and tools pass unchanged"
    );
    assert_eq!(out["tools"].as_array().unwrap().len(), 2);
    assert_eq!(out["reasoning"]["summary"], "auto");
    assert!(drop_sealed(&mut out));
    let kinds: Vec<_> = out["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["message", "message", "reasoning", "function_call"],
        "only this turn's reasoning, no foreign compaction"
    );
    assert!(
        !drop_sealed(&mut out),
        "nothing left to drop, so no second retry"
    );
    assert!(
        codex_body(
            json!({"reasoning":{"effort":"max"},"input":[{"type":"message","role":"user"}]}),
            &m
        )
        .is_err()
    );
    Ok(())
}
