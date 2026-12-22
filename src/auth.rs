use super::*;
use base64::prelude::{BASE64_URL_SAFE_NO_PAD as B64, Engine};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature,
};
use std::time::{SystemTime, UNIX_EPOCH};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::form_urlencoded;
const DISC: &str = "https://auth.openai.com/.well-known/openid-configuration";
// Codex's own sign-in and backend: plan accounts are metered and cached exactly like Codex.
const REFRESH: &str = "https://auth.openai.com/oauth/token";
pub const CODEX: &str = "https://chatgpt.com/backend-api/codex";
/// The levels Codex Desktop's own slider offers on a plan (its Pro "ultra" and "persistent" are
/// hidden behind Codex flags, and "max" is not in its list).
pub const CODEX_LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

pub fn random() -> Result<String> {
    let mut b = [0; 32];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow!("Windows random generator unavailable"))?;
    Ok(B64.encode(b))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(9)))
        .timeout_global(Some(Duration::from_secs(secs)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
}
pub fn problem(status: u16) -> &'static str {
    match status {
        401 => "Session expired or key rejected. Reconnect the account.",
        403 => "Access denied. Check workspace permissions and plan eligibility.",
        429 => "Usage limit reached. Check Manage usage or API billing.",
        400 => "Request rejected. Check the model, effort and supported tools.",
        404 => "Model or Responses endpoint unavailable.",
        _ => "Provider unavailable. Check your connection and try again.",
    }
}
fn form(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().copied())
        .finish()
}
fn api(url: &str, auth: &str, fields: &[(&str, &str)]) -> Result<V> {
    let a = agent(25);
    let r = if !fields.is_empty() {
        a.post(url)
            .content_type("application/x-www-form-urlencoded")
            .send(form(fields))
    } else if auth.is_empty() {
        a.get(url).call()
    } else {
        a.get(url)
            .header("Authorization", format!("Bearer {auth}"))
            .call()
    };
    let mut r =
        r.map_err(|_| anyhow!("Could not reach the server. Check network and server status."))?;
    let status = r.status().as_u16();
    ensure!(status == 200, "HTTP {status}. {}", problem(status));
    let b = r.body_mut().with_config().limit(8_000_000).read_to_vec()?;
    if b.is_empty() {
        Ok(V::Null)
    } else {
        Ok(serde_json::from_slice(&b)?)
    }
}
fn required<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing {k}"))
}
fn endpoint(key: &str) -> Result<String> {
    let doc = api(DISC, "", &[])?;
    let s = required(&doc, key)?;
    ensure!(
        s.starts_with("https://auth.openai.com/"),
        "Unrecognized identity service."
    );
    Ok(s.into())
}
fn identity(jwt: &str, client: &str, nonce: Option<&str>) -> Result<String> {
    let parts = jwt.split('.').collect::<Vec<_>>();
    ensure!(parts.len() == 3, "Invalid identity token.");
    let header: V = serde_json::from_slice(&B64.decode(parts[0])?)?;
    ensure!(header["alg"] == "RS256", "Unknown signature algorithm.");
    let kid = required(&header, "kid")?;
    let keys = api(&endpoint("jwks_uri")?, "", &[])?;
    let jwk = keys["keys"]
        .as_array()
        .context("Missing signing keys")?
        .iter()
        .find(|k| k["kty"] == "RSA" && k["kid"] == kid)
        .context("No trusted signing key.")?;
    let key = signature::RsaPublicKeyComponents {
        n: B64.decode(required(jwk, "n")?)?,
        e: B64.decode(required(jwk, "e")?)?,
    };
    key.verify(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        format!("{}.{}", parts[0], parts[1]).as_bytes(),
        &B64.decode(parts[2])?,
    )
    .map_err(|_| anyhow!("Invalid sign-in signature."))?;
    let c: V = serde_json::from_slice(&B64.decode(parts[1])?)?;
    let aud = &c["aud"];
    ensure!(
        c["iss"] == "https://auth.openai.com"
            && nonce.is_none_or(|n| c["nonce"] == n)
            && c["exp"].as_u64().unwrap_or(0) > now()
            && (aud == client
                || aud.as_array().is_some_and(
                    |v| v.iter().any(|x| x == client) && (v.len() == 1 || c["azp"] == client)
                )),
        "Could not verify this account."
    );
    Ok(required(&c, "sub")?.into())
}
fn claims(jwt: &str) -> Result<V> {
    let part = jwt.split('.').nth(1).context("Invalid token.")?;
    Ok(serde_json::from_slice(
        &B64.decode(part.trim_end_matches('='))?,
    )?)
}
/// The ChatGPT plan a Codex token was issued for ("plus", "pro", ...). Only this name is kept.
pub fn plan_type(token: &str) -> Option<String> {
    let c = claims(token).ok()?;
    let plan = c["https://api.openai.com/auth"]["chatgpt_plan_type"].as_str()?;
    (!plan.is_empty()
        && plan.len() <= 24
        && plan.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
    .then(|| plan.to_owned())
}
fn expiry(token: &str) -> u64 {
    claims(token)
        .ok()
        .and_then(|c| c["exp"].as_u64())
        .unwrap_or(now() + 3600)
}
/// Codex's official sign-in, run by its own CLI in a private temporary folder. The tokens move
/// into the DPAPI vault and the folder is deleted, so no login file stays on disk.
pub fn login(a: &Shared, mut p: Profile) -> Result<Profile> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let dir = folder()?.join("login").join(Uuid::new_v4().to_string());
    fs::create_dir_all(&dir)?;
    let saved = (|| -> Result<V> {
        fs::write(
            dir.join("config.toml"),
            "cli_auth_credentials_store = \"file\"\n",
        )?;
        let mut child = Command::new(desktop::codex_exe()?)
            .arg("login")
            .env("CODEX_HOME", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()?;
        let limit = Instant::now() + Duration::from_secs(300);
        let status = loop {
            if let Some(done) = child.try_wait()? {
                break done;
            }
            if a.stop_login.load(Ordering::Acquire) || Instant::now() > limit {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Sign-in cancelled or timed out.");
            }
            thread::sleep(Duration::from_millis(150));
        };
        ensure!(status.success(), "Codex sign-in did not finish.");
        Ok(serde_json::from_slice(
            &fs::read(dir.join("auth.json")).context("Codex sign-in saved no login.")?,
        )?)
    })();
    let _ = fs::remove_dir_all(&dir);
    if p.account.is_empty() {
        // An old Sign in with ChatGPT row had another client's user id: reconnect starts fresh.
        p.sub.clear();
    }
    take_login(&mut p, &saved?)?;
    Ok(p)
}
fn take_login(p: &mut Profile, saved: &V) -> Result<()> {
    let t = &saved["tokens"];
    let id = required(t, "id_token")?;
    let c = claims(id)?;
    let client = c["aud"]
        .as_str()
        .or_else(|| c["aud"][0].as_str())
        .context("Missing sign-in client.")?
        .to_owned();
    let sub = identity(id, &client, None)?;
    ensure!(
        p.sub.is_empty() || p.sub == sub,
        "Different user. Add a separate account."
    );
    p.sub = sub;
    p.client = client;
    p.identity = id.into();
    p.account = required(t, "account_id")?.into();
    p.token = required(t, "access_token")?.into();
    p.refresh = required(t, "refresh_token")?.into();
    p.expires = expiry(&p.token);
    p.on = true;
    Ok(())
}
pub fn access(a: &Shared, id: &str) -> Result<Profile> {
    let _serial = a.refresh.lock().unwrap();
    let mut p = a.db.lock().unwrap().get(id)?;
    ensure!(p.on, "Account disabled.");
    if p.kind == "Plan" && p.expires <= now() + 300 {
        ensure!(
            !p.refresh.is_empty() && !p.account.is_empty(),
            "Sign in again."
        );
        let body = json!({"client_id":p.client,"grant_type":"refresh_token","refresh_token":p.refresh,"scope":"openid profile email"});
        let mut r = agent(25)
            .post(REFRESH)
            .content_type("application/json")
            .send(body.to_string())
            .map_err(|_| anyhow!("Could not reach the sign-in service."))?;
        let status = r.status().as_u16();
        ensure!(status == 200, "Sign in again. HTTP {status}");
        let data: V =
            serde_json::from_slice(&r.body_mut().with_config().limit(1_000_000).read_to_vec()?)?;
        p.token = required(&data, "access_token")?.into();
        p.expires = expiry(&p.token);
        if let Ok(next) = required(&data, "refresh_token") {
            p.refresh = next.into()
        }
        let mut db = a.db.lock().unwrap();
        let mut current = db.get(id)?;
        ensure!(current.on && current.client == p.client, "Account changed.");
        current.token = p.token;
        current.expires = p.expires;
        current.refresh = p.refresh;
        db.put(current.clone())?;
        return Ok(current);
    }
    Ok(p)
}
pub fn logout(a: &Shared, id: &str, remove: bool) -> Result<String> {
    let _serial = a.refresh.lock().unwrap();
    let mut db = a.db.lock().unwrap();
    let mut p = db.get(id)?;
    let old = std::mem::take(&mut p.refresh);
    p.account.clear();
    p.on = false;
    p.identity.clear();
    p.token.clear();
    p.expires = 0;
    if remove {
        db.allowed.retain(|(_, key)| key != id);
        db.change(|s| {
            s.profiles.retain(|x| x.id != id);
            if s.main == id {
                s.main.clear()
            }
            Ok(())
        })?
    } else {
        db.put(p.clone())?
    }
    drop(db);
    drop(old);
    Ok(if remove {
        "Removed from GPT AKS."
    } else {
        "Signed out of GPT AKS."
    }
    .into())
}
/// Reloads every account's models and levels in the background, so a plan or key change shows
/// up without pressing Refresh.
pub fn refresh_all(a: &Shared) {
    let ids: Vec<String> =
        a.db.lock()
            .unwrap()
            .data
            .profiles
            .iter()
            .filter(|p| p.ready() && p.kind != "Local")
            .map(|p| p.id.clone())
            .collect();
    for id in ids {
        let fresh = access(a, &id).and_then(|mut p| {
            refresh_models(&mut p)?;
            Ok(p)
        });
        if let Ok(p) = fresh {
            let mut db = a.db.lock().unwrap();
            // Keep the user's edits made meanwhile; only the catalog is new.
            if let Ok(mut now) = db.get(&id)
                && now.choose(p.models).is_ok()
            {
                let _ = db.put(now);
            }
        }
    }
}
pub fn refresh_models(p: &mut Profile) -> Result<()> {
    let v = if p.kind == "Plan" {
        let mut r = agent(25)
            .get(format!(
                "{CODEX}/models?client_version={}",
                desktop::codex_version()?
            ))
            .header("Authorization", format!("Bearer {}", p.token))
            .header("chatgpt-account-id", &p.account)
            .call()
            .map_err(|_| anyhow!("Could not reach Codex."))?;
        let status = r.status().as_u16();
        ensure!(status == 200, "HTTP {status}. {}", problem(status));
        serde_json::from_slice(&r.body_mut().with_config().limit(8_000_000).read_to_vec()?)?
    } else {
        api(&format!("{}/models", p.url()), &p.token, &[])?
    };
    apply_models(p, &v, &codex_models())
}
/// The models Codex itself offers on a plan, from the list it keeps on this PC (empty: none yet).
fn codex_models() -> Vec<Model> {
    let read = || {
        let v: V = serde_json::from_slice(
            &fs::read(desktop::home().ok()?.join("models_cache.json")).ok()?,
        )
        .ok()?;
        let mut list = Profile::new("Codex", "Plan").ok()?;
        apply_models(&mut list, &v, &[]).ok()?;
        Some(list.models)
    };
    read().unwrap_or_default()
}
/// "gpt-6.3-astra" is (6, 3).
pub fn version(id: &str) -> Option<(u32, u32)> {
    let v = id.strip_prefix("gpt-")?.split('-').next()?;
    let (a, b) = v.split_once('.').unwrap_or((v, "0"));
    Some((a.parse().ok()?, b.parse().ok()?))
}
/// An API key lists every model OpenAI ever sold. Kept: the ones a plan offers (`known`, in its
/// order and with its levels), then any released since. Without a plan list: all but the special
/// editions ("-healthcare", dated).
fn current_models(all: Vec<Model>, known: &[Model]) -> Vec<Model> {
    let edition = |id: &str| {
        all.iter().any(|b| {
            id.strip_prefix(b.id.as_str())
                .is_some_and(|r| r.starts_with('-'))
        })
    };
    let mut plain: Vec<_> = all.iter().filter(|m| !edition(&m.id)).cloned().collect();
    plain.sort_by(|a, b| version(&b.id).cmp(&version(&a.id)).then(a.id.cmp(&b.id)));
    let mut out: Vec<_> = known
        .iter()
        .filter(|k| all.iter().any(|m| m.id == k.id))
        .cloned()
        .collect();
    if out.is_empty() {
        return plain;
    }
    let newest = known.iter().filter_map(|k| version(&k.id)).max();
    for mut m in plain {
        if version(&m.id) > newest {
            m.levels.retain(|l| CODEX_LEVELS.contains(&l.as_str()));
            if m.levels.is_empty() {
                m.levels.clone_from(&known[0].levels)
            }
            out.push(m)
        }
    }
    out
}
fn apply_models(p: &mut Profile, v: &V, known: &[Model]) -> Result<()> {
    let plans = p.kind == "Plan";
    let list = if plans {
        v["models"].as_array()
    } else {
        v["data"].as_array().or_else(|| v["models"].as_array())
    }
    .context("Invalid model list.")?;
    let mut models = Vec::<Model>::new();
    for row in list {
        let Some(id) = row["slug"]
            .as_str()
            .or_else(|| row["id"].as_str())
            .filter(|s| valid_model(s))
        else {
            continue;
        };
        if (plans && row["visibility"] != "list") || models.iter().any(|m| m.id == id) {
            continue;
        }
        if p.kind == "API"
            && (!(id.starts_with("gpt-")
                || id.starts_with("o1")
                || id.starts_with("o3")
                || id.starts_with("o4")
                || id.starts_with("ft:"))
                || [
                    "image",
                    "audio",
                    "realtime",
                    "transcribe",
                    "tts",
                    "embedding",
                    // Voice only, and web search only: neither answers a Codex chat.
                    "gpt-live",
                    "-search-",
                ]
                .iter()
                .any(|x| id.contains(x)))
        {
            continue;
        }
        let levels = if let Some(ls) = row["supported_reasoning_levels"].as_array() {
            let mut options = vec![];
            for level in ls
                .iter()
                .filter_map(|l| l["effort"].as_str().or_else(|| l.as_str()))
            {
                if !level.is_empty()
                    && level.len() <= 32
                    && level
                        .bytes()
                        .all(|x| x.is_ascii_alphanumeric() || b"-_".contains(&x))
                    && !options.iter().any(|v| v == level)
                {
                    options.push(level.to_owned());
                }
            }
            if plans {
                options.retain(|l| CODEX_LEVELS.contains(&l.as_str()))
            }
            options
        } else {
            levels(id)
        };
        models.push(Model {
            id: id.into(),
            levels,
        })
    }
    if p.kind == "API" {
        models = current_models(models, known)
    }
    p.choose(models)
}

#[cfg(test)]
pub fn fixture_checks() -> Result<()> {
    let mut plan = Profile::new("Test plan", "Plan")?;
    assert!(identity("malformed", "test", None).is_err());
    // A Codex login without an account or with an unsigned identity is refused.
    assert!(
        take_login(
            &mut plan,
            &json!({"tokens":{"access_token":"a","refresh_token":"r"}})
        )
        .is_err()
    );
    let fake = format!(
        "{}.{}.sig",
        B64.encode(br#"{"alg":"RS256","kid":"x"}"#),
        B64.encode(br#"{"aud":"app","exp":1}"#)
    );
    assert!(take_login(&mut plan, &json!({"tokens":{"id_token":fake,"access_token":"a","refresh_token":"r","account_id":"acc"}})).is_err());
    assert!(
        plan.token.is_empty() && plan.account.is_empty(),
        "nothing kept from a refused login"
    );
    let exp = format!("h.{}.s", B64.encode(br#"{"exp":4102444800}"#));
    assert_eq!(expiry(&exp), 4102444800);
    apply_models(
        &mut plan,
        &json!({"models":[
            {"slug":"hidden","visibility":"hide"},
            {"slug":"plan-test","visibility":"list","supported_reasoning_levels":[{"effort":"high"},{"effort":"not valid"}]}
        ]}),
        &[],
    )?;
    assert_eq!(plan.models.len(), 1);
    assert_eq!(plan.models[0].levels, ["high"]);
    apply_models(
        &mut plan,
        &json!({"models":[{"slug":"m","visibility":"list","supported_reasoning_levels":
            [{"effort":"low"},{"effort":"medium"},{"effort":"high"},{"effort":"xhigh"},{"effort":"max"},{"effort":"ultra"},{"effort":"persistent"}]}]}),
        &[],
    )?;
    assert_eq!(
        plan.models[0].levels,
        ["low", "medium", "high", "xhigh"],
        "as Codex's slider"
    );
    let mut key = Profile::new("Key", "API")?;
    let list = json!({"data":[{"id":"gpt-image-1"},{"id":"gpt-audio"},{"id":"gpt-live-1.2"},
        {"id":"gpt-5-search-api"},{"id":"gpt-4.1"},{"id":"gpt-6.3-astra-healthcare"},{"id":"gpt-6-luna"},
        {"id":"gpt-6.3-astra"},{"id":"gpt-6.3-astra"},{"id":"gpt-6.10-sol"},{"id":"gpt-6.10-sol-2027-01-02"}]});
    let known = ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6-luna"].map(|id| Model {
        id: id.into(),
        levels: vec!["low".into(), "high".into()],
    });
    let ids = |p: &Profile| p.models.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    apply_models(&mut key, &list, &known)?;
    assert_eq!(
        ids(&key),
        ["gpt-6.3-astra", "gpt-6-luna", "gpt-6.10-sol"],
        "the plan's models this key has, then newer ones"
    );
    assert_eq!(key.model, "gpt-6.3-astra");
    assert_eq!(key.models[1].levels, ["low", "high"], "as on the plan");
    assert_eq!(key.models[2].levels, CODEX_LEVELS);
    apply_models(&mut key, &list, &[])?;
    assert_eq!(
        ids(&key),
        ["gpt-6.10-sol", "gpt-6.3-astra", "gpt-6-luna", "gpt-4.1"],
        "no plan list on this PC"
    );
    println!("Synthetic Codex login, expiry and API catalog checks passed");
    Ok(())
}
