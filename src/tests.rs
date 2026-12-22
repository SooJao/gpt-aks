use super::*;
use std::net::{TcpListener, TcpStream};
fn sink(name: &'static str) -> Result<Profile> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    let mut profile = Profile::new(name, "Local")?;
    profile.port = l.local_addr()?.port();
    profile.choose(vec![
        Model {
            id: "unit".into(),
            levels: vec!["low".into(), "high".into()],
        },
        Model {
            id: "simple".into(),
            levels: vec![],
        },
    ])?;
    profile.effort = if name == "Main" { "low" } else { "high" }.into();
    thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let mut buf = Vec::new();
            let mut tmp = [0; 4096];
            let req = loop {
                let n = s.read(&mut tmp).unwrap();
                assert_ne!(n, 0);
                buf.extend_from_slice(&tmp[..n]);
                let mut hdr = [httparse::EMPTY_HEADER; 64];
                let mut r = httparse::Request::new(&mut hdr);
                if let httparse::Status::Complete(j) = r.parse(&buf).unwrap() {
                    assert!(
                        !r.headers
                            .iter()
                            .any(|h| h.name.eq_ignore_ascii_case("authorization"))
                    );
                    let len = std::str::from_utf8(
                        r.headers
                            .iter()
                            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                            .unwrap()
                            .value,
                    )
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                    if buf.len() >= j + len {
                        break serde_json::from_slice::<V>(&buf[j..j + len]).unwrap();
                    }
                }
            };
            assert_eq!(req["model"], "unit");
            assert_eq!(
                req["reasoning"]["effort"],
                if name == "Main" { "low" } else { "high" }
            );
            let input = req["input"].to_string();
            let tag = if input.contains("SIX") {
                "SIX"
            } else if input.contains("FIVE") {
                "FIVE"
            } else if input.contains("FOUR") {
                "FOUR"
            } else if input.contains("THREE") {
                "THREE"
            } else if input.contains("TWO") {
                "TWO"
            } else {
                "ONE"
            };
            assert_eq!(
                name,
                if matches!(tag, "TWO" | "FOUR" | "FIVE") {
                    "Office"
                } else {
                    "Main"
                }
            );
            if tag != "ONE" {
                assert!(input.contains("Main-ONE"))
            }
            if tag == "THREE" {
                assert!(input.contains("Office-TWO"))
            }
            let reply = format!("{name}-{tag}");
            let item = json!({"id":"msg_a","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":reply,"annotations":[]}]});
            let mut stream = String::new();
            for (idx,mut e) in [
 json!({"type":"response.created","response":{"id":"resp_x","status":"in_progress","output":[]}}),
 json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_a","type":"message","role":"assistant","content":[]}}),
 json!({"type":"response.output_text.delta","delta":reply,"item_id":"msg_a","output_index":0,"content_index":0}),
 json!({"type":"response.output_item.done","output_index":0,"item":item}),
 json!({"type":"response.completed","response":{"id":"resp_x","status":"completed","output":[item]}})].into_iter().enumerate(){
 e["sequence_number"]=json!(idx);stream+=&format!("event: {}\ndata: {e}\n\n",e["type"].as_str().unwrap());
 }
            write!(s,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",stream.len()).unwrap();
        }
    });
    Ok(profile)
}
#[test]
fn real_codex_with_simulated_profiles() -> Result<()> {
    auth::fixture_checks()?;
    let scratch = env::current_dir()?
        .join(".phase0")
        .join(Uuid::new_v4().to_string());
    fs::create_dir_all(&scratch)?;
    let home = scratch.join("home");
    fs::create_dir_all(&home)?;
    // This test runs as the only test in its process, before any threads start.
    unsafe {
        env::set_var("CODEX_HOME", &home);
        env::set_var("APPDATA", &scratch);
        env::set_var("HTTPS_PROXY", "http://127.0.0.1:1");
        env::set_var("HTTP_PROXY", "http://127.0.0.1:1");
        env::set_var("NO_PROXY", "127.0.0.1,localhost");
    }
    let base = "approval_policy = \"never\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\ncli_auth_credentials_store = \"file\"\n[analytics]\nenabled = false\n";
    fs::write(home.join("config.toml"), base)?;
    let r = folder()?;
    fs::create_dir_all(&r)?;
    let mut vault = Vault::load(r.clone())?;
    let p = sink("Main")?;
    let q = sink("Office")?;
    vault.put(p.clone())?;
    vault.put(q.clone())?;
    let mut fake = Profile::new("Key", "API")?;
    fake.token = "test-fixture-only".into();
    vault.put(fake.clone())?;
    assert!(
        !fs::read(r.join("accounts.dpapi"))?
            .windows(fake.token.len())
            .any(|x| x == fake.token.as_bytes())
    );
    assert_eq!(Vault::load(r.clone())?.get(&fake.id)?.token, fake.token);
    fake.temporary = true;
    vault.put(fake.clone())?;
    assert!(Vault::load(r)?.get(&fake.id).is_err());
    let port = vault.data.port;
    let l = TcpListener::bind(("127.0.0.1", port))?;
    let (send, _recv) = mpsc::channel();
    let a = Arc::new(App {
        db: Mutex::new(vault),
        send,
        win: Default::default(),
        stop_login: AtomicBool::new(false),
        session: auth::random()?,
        refresh: Mutex::new(()),
        active: Default::default(),
        picker: Default::default(),
    });
    desktop::publish(&a)?;
    bridge::start(l, a.clone());
    let exe = env::current_dir()?.join(if cfg!(debug_assertions) {
        "target/debug/gpt-aks.exe"
    } else {
        "target/release/gpt-aks.exe"
    });
    let result = std::process::Command::new(&exe)
        .arg("--credential")
        .output()?;
    ensure!(
        result.stdout == a.session.as_bytes(),
        "Credential helper failed (status {:?})",
        result.status
    );
    desktop::configure(&home, port, true, &exe)?;
    let mut sock = TcpStream::connect(("127.0.0.1", port))?;
    write!(
        sock,
        "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )?;
    let mut answer = String::new();
    sock.read_to_string(&mut answer)?;
    ensure!(answer.starts_with("HTTP/1.1 401 "), "auth guard");
    let response = auth::agent(3)
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .header("Authorization", format!("Bearer {}", a.session))
        .send(r#"{"model":"absent","input":[]}"#)?;
    assert_eq!(response.status().as_u16(), 400);
    let mut client = TcpStream::connect(("127.0.0.1", port))?;
    let body = json!({"model":p.alias("unit"),"input":[
        {"role":"user","content":"<environment_context>test machine</environment_context>"},
        {"role":"user","content":"private fake prompt"},
        {"type":"reasoning","encrypted_content":"unwanted"}
    ]})
    .to_string();
    write!(
        client,
        "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
        a.session,
        body.len()
    )?;
    let mut rejection = String::new();
    client.read_to_string(&mut rejection)?;
    assert!(rejection.contains("Missing Codex thread ID"));
    let req = json!({"hook_event_name":"UserPromptSubmit","prompt":"!aks","session_id":Uuid::new_v4(),"model":"openai","cwd":"test"});
    let mut cmd = std::process::Command::new(&exe)
        .arg("--hook")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    cmd.stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&req)?)?;
    let output = cmd.wait_with_output()?;
    let answer: V = serde_json::from_slice(&output.stdout)?;
    assert_eq!(answer["decision"], "block");
    assert!(
        answer["reason"]
            .as_str()
            .unwrap()
            .contains("fixed provider")
    );
    println!("Authentication, missing thread ID and ordinary thread hook checked");
    let cwd = home.to_str().unwrap();
    let link = desktop::launch(&p, cwd)?;
    let tid = Uuid::parse_str(link.trim_start_matches("codex://threads/"))?;
    {
        let mut db = a.db.lock().unwrap();
        db.allowed.insert((tid, p.id.clone()));
        db.allowed.insert((tid, q.id.clone()));
        let route = Route {
            native: p.alias("unit"),
            target: q.alias("unit"),
            effort: "high".into(),
        };
        db.change(|s| {
            s.routes.insert(tid, route);
            Ok(())
        })?;
        let mut db2 = Vault::load(db.root.clone())?;
        assert!(db2.allowed.is_empty());
        assert_eq!(
            bridge::selection(&mut db2, tid, &p.alias("unit"))?.0.id,
            q.id
        );
        assert_eq!(
            bridge::selection(&mut db2, Uuid::new_v4(), &p.alias("unit"))?
                .0
                .id,
            p.id
        );
        let (_, simple, _) = bridge::selection(&mut db2, tid, &p.alias("simple"))?;
        assert!(!db2.data.routes.contains_key(&tid));
        assert!(
            bridge::prepare(
                json!({"input":[{"role":"user","content":"test"}],"reasoning":{"effort":"high"}}),
                &p,
                &simple
            )
            .is_err()
        );
        db.data.routes.clear();
    }
    desktop::trial(&p, &link, &q, &a)?;
    desktop::configure(&home, port, false, &exe)?;
    assert_eq!(fs::read_to_string(home.join("config.toml"))?, base);
    println!("No-copy switching + config restore OK");
    ui::test_render(a)?;
    Ok(())
}

#[test]
fn plan_matrix() -> Result<()> {
    let mut s = Store::default();
    let mut ids = std::collections::HashSet::new();
    for name in ["Main", "Other"] {
        let mut p = Profile::new(name, "Plan")?;
        p.token = "fixture".into();
        p.account = format!("account-{}", p.name);
        p.choose(
            [
                "gpt-6.3-astra",
                "gpt-6.2-astra",
                "gpt-6.2-sol",
                "gpt-6.1-terra",
                "gpt-6.1-sol",
                "gpt-6-astra",
                "gpt-6-sol",
                "gpt-6-luna",
                "gpt-5.6-luna",
            ]
            .iter()
            .map(|id| Model {
                id: id.to_string(),
                levels: levels(id),
            })
            .collect(),
        )?;
        s.profiles.push(p);
    }
    let catalog = bridge::catalog(&s);
    let mut n = 0;
    for p in &s.profiles {
        for m in &p.models {
            let alias = p.alias(&m.id);
            assert!(ids.insert(alias.clone()));
            let (other, resolved) = bridge::resolve(&s, &alias)?;
            assert_eq!(other.id, p.id);
            assert_eq!(resolved.id, m.id);
            let row = catalog["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["slug"] == alias)
                .unwrap();
            for (i, level) in ["low", "medium", "high", "xhigh", "max"].iter().enumerate() {
                assert_eq!(row["supported_reasoning_levels"][i]["effort"], *level);
                let body = bridge::prepare(
                    json!({"input":[{"role":"user","content":"test"}],"reasoning":{"effort":level}}),
                    &other,
                    &resolved,
                )?;
                assert_eq!(body["model"], m.id);
                assert_eq!(body["reasoning"]["effort"], *level);
                n += 1;
            }
        }
    }
    assert_eq!(n, 90);
    Ok(())
}
