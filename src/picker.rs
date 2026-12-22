use super::*;
use std::ptr::null_mut;

#[derive(Deserialize, Serialize)]
pub struct Request {
    pub tid: Uuid,
    pub model: String,
    pub action: String,
    pub cwd: String,
}

fn command(v: &V) -> Option<Result<Request>> {
    if v["hook_event_name"] != "UserPromptSubmit" {
        return None;
    }
    let action = match v["prompt"].as_str()?.trim().to_ascii_lowercase().as_str() {
        "!aks" => "switch",
        "!aks new" => "new",
        "!aks copy" => "retired",
        _ => return None,
    };
    Some((|| {
        Ok(Request {
            tid: Uuid::parse_str(v["session_id"].as_str().context("Missing thread ID")?)?,
            model: v["model"].as_str().unwrap_or_default().into(),
            action: action.into(),
            cwd: v["cwd"].as_str().unwrap_or_default().into(),
        })
    })())
}

pub fn hook() {
    relay::ensure_running();
    let Ok(input) = serde_json::from_reader::<_, V>(std::io::stdin().take(32 * 1024 * 1024)) else {
        return;
    };
    let Some(req) = command(&input) else { return };
    if req.as_ref().is_ok_and(|r| r.action == "retired") {
        println!(
            "{}",
            json!({"decision":"block","reason":"Copying is off. The original chat was left unchanged."})
        );
        return;
    }
    let result = req.and_then(|req| {
        let (key, port) = desktop::link()?;
        let mut r = auth::agent(135)
            .post(format!("http://127.0.0.1:{port}/picker"))
            .header("Authorization", format!("Bearer {key}"))
            .content_type("application/json")
            .send(serde_json::to_vec(&req)?)?;
        ensure!(r.status().as_u16() == 200, "GPT AKS unavailable");
        Ok(r.body_mut().with_config().limit(2048).read_to_string()?)
    });
    let reason = result.unwrap_or_else(|_| "Open GPT AKS and retry. No message was sent.".into());
    println!("{}", json!({"decision":"block","reason":reason}));
}

pub fn confirm(title: &str, body: &str) -> bool {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(body).as_ptr(),
            wide(title).as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | MB_SETFOREGROUND | MB_TOPMOST,
        ) == IDYES
    }
}

pub fn pick(a: &Shared, req: Request) -> Result<String> {
    pick_checked(a, req, None, "", || true)
}
/// `draft` is the composer's text when "+" was clicked; it goes into the new chat.
pub fn pick_checked(
    a: &Shared,
    req: Request,
    anchor: Option<chooser::Placement>,
    draft: &str,
    still_current: impl FnOnce() -> bool,
) -> Result<String> {
    let switch = req.action == "switch";
    let relay =
        req.action == "relay" && anchor.is_some() && a.db.lock().unwrap().data.routed(&req.tid);
    let official = req.action == "official" && anchor.is_some();
    let repick = req.action == "repick" && anchor.is_some();
    ensure!(
        switch || relay || official || repick || req.action == "new",
        "Invalid GPT AKS command."
    );
    if switch && !req.model.starts_with("aks-") {
        return Ok("Default uses the official Codex login. This chat has a fixed provider.".into());
    }
    let _lock = a
        .picker
        .try_lock()
        .map_err(|_| anyhow!("Another menu is open."))?;
    let Some((target, effort)) = chooser::show(a, &req, anchor)? else {
        return Ok("Cancelled. No changes.".into());
    };
    ensure!(!official, "This chat uses the official login.");
    ensure!(
        still_current(),
        "Chat changed. Please select again in the active chat."
    );
    if repick {
        // Codex's new-chat page: change who answers its first message, open nothing.
        let who = set_pending(a, &target, &effort)?;
        return Ok(format!("New chat: {who} answers it."));
    }
    if relay && target.is_empty() {
        a.db.lock().unwrap().data.native.remove(&req.tid);
        return Ok("Default selected for the next turn.".into());
    }
    if req.action == "new" {
        let db = a.db.lock().unwrap();
        let carried = bridge::resolve(&db.data, &target).is_ok();
        let relay = db.data.relay.is_some();
        drop(db);
        // Whatever the relay can carry, every kind of account: a normal Codex chat (folder
        // picker, our card). Without the relay: a separate GPT AKS-provider chat.
        if target.is_empty() || (carried && relay) {
            return new_chat(a, &target, &effort, draft);
        }
    }
    let (mut p, m) = bridge::resolve(&a.db.lock().unwrap().data, &target)?;
    ensure!(
        effort.is_empty() || m.levels.contains(&effort),
        "Refresh the model list."
    );
    p.model = m.id;
    p.effort = effort.clone();
    let summary = format!(
        "{} · {}",
        p.title(),
        if effort.is_empty() { "Auto" } else { &effort }
    );
    if switch || relay {
        apply_switch(a, &req, &p, &target, &effort)?;
        return Ok(format!(
            "GPT AKS selected {summary} for the next message. Use !aks to change it."
        ));
    }
    ensure!(
        req.action == "new",
        "Only the plus action can start a new chat."
    );
    let link = desktop::launch(&p, &req.cwd)?;
    if let Ok(tid) = Uuid::parse_str(link.trim_start_matches("codex://threads/")) {
        a.db.lock().unwrap().allowed.insert((tid, p.id.clone()));
    }
    if open(&link).is_err() {
        return Ok(format!("Open {link} in Desktop."));
    }
    Ok(format!("Opened a separate GPT AKS chat with {summary}."))
}

fn new_chat(a: &Shared, target: &str, effort: &str, draft: &str) -> Result<String> {
    let who = set_pending(a, target, effort)?;
    let text = draft.trim();
    let mut link = "codex://new".to_owned();
    // Codex prefills the new chat's composer; the user sends it. Very long drafts stay put.
    if !text.is_empty() && text.len() <= 8000 {
        link.push_str("?prompt=");
        for b in text.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                link.push(b as char)
            } else {
                link.push_str(&format!("%{b:02X}"))
            }
        }
    }
    open(&link)?;
    Ok(format!("New chat opened. {who} answers its messages."))
}
/// Remember who answers the next new chat (Default clears it). Returns a name for messages.
fn set_pending(a: &Shared, target: &str, effort: &str) -> Result<String> {
    let mut who = "Default".to_owned();
    {
        let mut db = a.db.lock().unwrap();
        db.data.pending = None;
        if !target.is_empty() {
            let (p, m) = bridge::resolve(&db.data, target)?;
            ensure!(
                effort.is_empty() || m.levels.iter().any(|l| l == effort),
                "Refresh the model list."
            );
            db.data.pending = Some((
                Route {
                    native: String::new(),
                    target: target.into(),
                    effort: effort.into(),
                },
                p.id.clone(),
                relay::now_ms(),
            ));
            who = p.title();
        }
    }
    Ok(who)
}
pub(super) fn apply_switch(
    a: &Shared,
    req: &Request,
    p: &Profile,
    target: &str,
    effort: &str,
) -> Result<()> {
    let relay = req.action == "relay";
    ensure!(
        relay || (req.action == "switch" && req.model.starts_with("aks-")),
        "This chat uses a fixed provider."
    );
    let mut db = a.db.lock().unwrap();
    let now = db.get(&p.id)?;
    ensure!(
        now.ready()
            && now.name == p.name
            && now.client == p.client
            && now.identity == p.identity
            && now.port == p.port
            && (p.kind != "API" || p.token == now.token),
        "Account changed."
    );
    if relay {
        ensure!(db.data.routed(&req.tid), "No active relay for this chat.");
        db.data.native.insert(
            req.tid,
            Route {
                native: req.model.clone(),
                target: target.into(),
                effort: effort.into(),
            },
        );
        db.allowed.insert((req.tid, p.id.clone()));
        return Ok(());
    }
    db.change(|s| {
        s.routes.insert(
            req.tid,
            Route {
                native: req.model.clone(),
                target: target.into(),
                effort: effort.into(),
            },
        );
        Ok(())
    })?;
    db.allowed.insert((req.tid, p.id.clone()));
    Ok(())
}
#[cfg(test)]
#[test]
fn commands_only() {
    let mut v = json!({"session_id":Uuid::new_v4(),"hook_event_name":"UserPromptSubmit","prompt":"!aks new","cwd":"test","model":"aks-test"});
    let req = command(&v).unwrap().unwrap();
    assert_eq!(req.action, "new");
    assert!(serde_json::to_value(req).unwrap().get("prompt").is_none());
    assert_eq!(command(&json!({"session_id":Uuid::new_v4(),"hook_event_name":"UserPromptSubmit","prompt":"!aks copy"})).unwrap().unwrap().action,"retired");
    for text in ["normal", "!aks copy notes", "explain !aks", "!aks\ntext"] {
        v["prompt"] = json!(text);
        assert!(command(&v).is_none());
    }
}
