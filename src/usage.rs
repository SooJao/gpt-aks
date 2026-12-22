//! Plan limits shown in GPT AKS's window: the five-hour and weekly windows of every ChatGPT plan.
//! Only first-hand sources, the ones Codex itself uses: the `x-codex-*` headers of each answer
//! that passes through GPT AKS, and Codex's usage endpoint (no prompt, nothing spent). For Default
//! the endpoint is asked with the login Codex's own requests carry through the relay, kept in
//! the encrypted vault only. Codex's session files are not used: after a restart GPT AKS cannot tell which
//! account answered a chat, so their numbers may belong to another account.
use super::*;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Window {
    /// Percent of the window used, 0..=100.
    pub used: f32,
    /// Unix seconds when the window resets.
    pub resets: u64,
}
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Usage {
    pub five: Option<Window>,
    pub week: Option<Window>,
}
/// Key for the Default row (Codex's own login); accounts use their profile id.
pub const DEFAULT: &str = "";

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
/// A window by its length: up to a day is the short window, longer is the week.
fn put(u: &mut Usage, used: Option<f64>, minutes: Option<f64>, resets: Option<f64>) {
    let (Some(used), Some(resets)) = (used, resets) else {
        return;
    };
    let w = Window {
        used: (used as f32).clamp(0., 100.),
        resets: resets.max(0.) as u64,
    };
    if minutes.unwrap_or(300.) <= 1440. {
        u.five = Some(w)
    } else {
        u.week = Some(w)
    }
}
/// From an answer's headers (`x-codex-primary-used-percent`, `-window-minutes`, `-reset-at`).
pub fn from_headers<'a>(headers: impl Iterator<Item = (&'a str, &'a str)>) -> Option<Usage> {
    let mut v = std::collections::HashMap::new();
    for (k, val) in headers {
        let k = k.to_ascii_lowercase();
        if let Some(rest) = k.strip_prefix("x-codex-")
            && let Ok(n) = val.trim().parse::<f64>()
        {
            v.insert(rest.to_owned(), n);
        }
    }
    let mut u = Usage::default();
    for w in ["primary", "secondary"] {
        let g = |s: &str| v.get(&format!("{w}-{s}")).copied();
        let resets = g("reset-at").or_else(|| g("reset-after-seconds").map(|s| now() as f64 + s));
        put(&mut u, g("used-percent"), g("window-minutes"), resets);
    }
    (u != Usage::default()).then_some(u)
}
/// From Codex's usage endpoint (`rate_limit.primary_window`, `secondary_window`).
fn from_endpoint(v: &V) -> Option<Usage> {
    let mut u = Usage::default();
    for w in ["primary_window", "secondary_window"] {
        let w = &v["rate_limit"][w];
        let resets = w["reset_at"]
            .as_f64()
            .or_else(|| w["reset_after_seconds"].as_f64().map(|s| now() as f64 + s));
        put(
            &mut u,
            w["used_percent"].as_f64(),
            w["limit_window_seconds"].as_f64().map(|s| s / 60.),
            resets,
        );
    }
    (u != Usage::default()).then_some(u)
}
/// Record limits; a source that reports one window leaves the other as it was.
pub fn note(a: &Shared, key: &str, u: Usage) {
    let changed = {
        let mut db = a.db.lock().unwrap();
        let slot = db.data.usage.entry(key.into()).or_default();
        let old = *slot;
        slot.five = u.five.or(old.five);
        slot.week = u.week.or(old.week);
        *slot != old
    };
    if changed {
        a.post(Event::Redraw)
    }
}
fn ask(p: &Profile) -> Result<Usage> {
    ensure!(p.kind == "Plan" && !p.account.is_empty(), "Not a plan");
    ask_with(&p.token, &p.account)
}
fn ask_with(token: &str, account: &str) -> Result<Usage> {
    let mut r = auth::agent(20)
        .get("https://chatgpt.com/backend-api/wham/usage")
        .header("Authorization", format!("Bearer {token}"))
        .header("chatgpt-account-id", account)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(c) => anyhow!("HTTP {c}"),
            _ => anyhow!("could not reach ChatGPT"),
        })?;
    ensure!(r.status().as_u16() == 200, "HTTP {}", r.status());
    let v: V = serde_json::from_slice(&r.body_mut().with_config().limit(1_000_000).read_to_vec()?)?;
    from_endpoint(&v).context("No limits")
}
/// Unix seconds from an ISO time ("2027-01-06T21:30:00.5+00:00", "…Z", or a bare date) or a number.
fn instant(v: &V) -> Option<i64> {
    if let Some(n) = v.as_f64() {
        return Some(n as i64);
    }
    let s = v.as_str()?.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hh, mm, ss) = if s.len() >= 19 {
        (num(11, 13)?, num(14, 16)?, num(17, 19)?)
    } else {
        (0, 0, 0)
    };
    // Offset after the time (and any fraction): Z or ±hh:mm.
    let tail = s.get(19..).unwrap_or("");
    let off = tail
        .find(['+', '-'])
        .and_then(|k| {
            let t = &tail[k..];
            let sign = if t.starts_with('-') { -1 } else { 1 };
            let h = t.get(1..3)?.parse::<i64>().ok()?;
            let mi = t.get(4..6).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
            Some(sign * (h * 3600 + mi * 60))
        })
        .unwrap_or(0);
    // Days from civil (Howard Hinnant).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss - off)
}
/// "7 Jan 2027": the day on this PC's clock (a plan ending late on the 6th UTC ends on the 7th
/// here), as ChatGPT shows it.
fn day(v: &V) -> Option<String> {
    let (y, m, d) = local_date(instant(v)?)?;
    let names = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    Some(format!(
        "{d} {} {y}",
        names.get((m as usize).checked_sub(1)?)?
    ))
}
fn local_date(secs: i64) -> Option<(u16, u16, u16)> {
    use windows_sys::Win32::{
        Foundation::*,
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    let ticks = u64::try_from(secs.checked_add(11_644_473_600)?)
        .ok()?
        .checked_mul(10_000_000)?;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
    }
    Some((local.wYear, local.wMonth, local.wDay))
}
/// The plan line from ChatGPT's account check: when it renews, ends or runs out.
fn plan_line(v: &V, account: &str) -> Option<String> {
    let all = v["accounts"].as_object()?;
    let a = all
        .get(account)
        .or_else(|| all.values().find(|a| a["entitlement"].is_object()))?;
    let e = &a["entitlement"];
    if e["has_active_subscription"] == false {
        return Some("No active plan".into());
    }
    Some(
        if let Some(d) = day(&e["renews_at"]).filter(|_| e["cancels_at"].is_null()) {
            format!("Renews {d}")
        } else if let Some(d) = day(&e["cancels_at"]).or_else(|| day(&e["expires_at"])) {
            format!("Expiry {d}")
        } else {
            "Plan active".into()
        },
    )
}
/// When the plan line's date falls (Unix seconds): its renewal, end or expiry.
fn plan_end(v: &V, account: &str) -> Option<i64> {
    let all = v["accounts"].as_object()?;
    let e = &all
        .get(account)
        .or_else(|| all.values().find(|a| a["entitlement"].is_object()))?["entitlement"];
    if e["cancels_at"].is_null()
        && let Some(t) = instant(&e["renews_at"])
    {
        return Some(t);
    }
    instant(&e["cancels_at"]).or_else(|| instant(&e["expires_at"]))
}
/// Whole days left until `end` (0 on its last day or after).
pub fn days_left(end: i64) -> i64 {
    ((end - now() as i64).max(0) + 86_399) / 86_400
}
fn ask_plan(token: &str, account: &str) -> Result<(String, Option<i64>)> {
    let mut r = auth::agent(20)
        .get("https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27")
        .header("Authorization", format!("Bearer {token}"))
        .header("chatgpt-account-id", account)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(c) => anyhow!("HTTP {c}"),
            _ => anyhow!("could not reach ChatGPT"),
        })?;
    let v: V = serde_json::from_slice(&r.body_mut().with_config().limit(4_000_000).read_to_vec()?)?;
    Ok((
        plan_line(&v, account).context("No plan details")?,
        plan_end(&v, account),
    ))
}
/// Plan dates change rarely: asked once per account while GPT AKS runs.
fn note_plan(a: &Shared, key: &str, token: &str, account: &str) {
    if a.db.lock().unwrap().data.plans.contains_key(key) {
        return;
    }
    // A failure is not kept: the next refresh asks again.
    if let Ok((line, end)) = ask_plan(token, account) {
        let mut db = a.db.lock().unwrap();
        db.data.plans.insert(key.into(), line);
        if let Some(t) = end {
            db.data.plan_ends.insert(key.into(), t);
        }
        drop(db);
        a.post(Event::Redraw)
    }
}
/// Codex's own login from a request through the relay (token, account id), replacing the older
/// one; returns true when it changed. Kept in the DPAPI-encrypted vault, never logged or shown.
pub fn default_login(a: &Shared, token: &str, account: &str) -> bool {
    if token.is_empty() || account.is_empty() {
        return false;
    }
    let mut db = a.db.lock().unwrap();
    let new = Some((token.to_owned(), account.to_owned()));
    if db.data.codex_login == new {
        return false;
    }
    let _ = db.change(|s| {
        s.codex_login = new;
        Ok(())
    });
    true
}
/// Default's limits as soon as Codex's login is known, apart from the minute gate of `refresh`
/// (which may have run before Codex's first request). At most one ask per 20 s.
pub fn refresh_default(a: &Shared) {
    if cfg!(test) {
        return;
    }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some((token, account)) = a.db.lock().unwrap().data.codex_login.clone() else {
        return;
    };
    let a = a.clone();
    thread::spawn(move || {
        // A saved login that has expired (HTTP 401) waits quietly for Codex's next request.
        match ask_with(&token, &account) {
            Ok(u) => note(&a, DEFAULT, u),
            Err(e) if e.to_string() != "HTTP 401" => {
                a.post(Event::Alert(format!("Default usage unavailable: {e}")))
            }
            Err(_) => return,
        }
        note_plan(&a, DEFAULT, &token, &account);
    });
}
/// `--usage`: print every plan's limits (percent and reset only). Reads the saved accounts and
/// never refreshes a sign-in, so a running GPT AKS keeps its own.
pub fn cli() -> Result<String> {
    let db = Vault::load(vault::folder()?)?;
    let show = |w: Option<Window>| {
        w.map_or("-".into(), |w| {
            format!("{}% (resets in {})", w.used.round(), left(w.resets))
        })
    };
    let mut out = String::new();
    out += "Default: shown in the GPT AKS window (it needs Codex's requests through it)\n";
    for p in db
        .data
        .profiles
        .iter()
        .filter(|p| p.ready() && p.kind == "Plan")
    {
        if p.expires <= now() + 300 {
            out += &format!("{}: sign-in due for renewal; open GPT AKS\n", p.name);
            continue;
        }
        out += &match ask(p) {
            Ok(u) => format!(
                "{}: 5h {}, week {}, {}\n",
                p.name,
                show(u.five),
                show(u.week),
                ask_plan(&p.token, &p.account).map_or_else(|e| format!("plan: {e}"), |p| p.0)
            ),
            Err(e) => format!("{}: {e}\n", p.name),
        };
    }
    Ok(out)
}
/// Refresh every plan's limits in the background. Called while GPT AKS's window is on screen;
/// one run at a time, at most once a minute.
/// Whether each local model's server answers on its port (127.0.0.1, 400 ms at most each).
pub fn probe_locals(a: &Shared) {
    let ports: Vec<(String, u16)> =
        a.db.lock()
            .unwrap()
            .data
            .profiles
            .iter()
            .filter(|p| p.kind == "Local" && p.port > 0)
            .map(|p| (p.id.clone(), p.port))
            .collect();
    for (id, port) in ports {
        let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let up = std::net::TcpStream::connect_timeout(&at, Duration::from_millis(400)).is_ok();
        a.db.lock().unwrap().data.local_up.insert(id, up);
    }
    a.post(Event::Redraw)
}
pub fn refresh(a: &Shared) {
    // Tests use made-up accounts: no network, no reading the user's Codex sessions.
    if cfg!(test) {
        return;
    }
    static RUNNING: AtomicBool = AtomicBool::new(false);
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            || RUNNING.swap(true, Ordering::AcqRel)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let a = a.clone();
    thread::spawn(move || {
        probe_locals(&a);
        refresh_default(&a);
        let ids: Vec<String> =
            a.db.lock()
                .unwrap()
                .data
                .profiles
                .iter()
                .filter(|p| p.ready() && p.kind == "Plan")
                .map(|p| p.id.clone())
                .collect();
        for id in ids {
            let Ok(p) = auth::access(&a, &id) else {
                continue;
            };
            if let Ok(u) = ask(&p) {
                note(&a, &id, u)
            }
            note_plan(&a, &id, &p.token, &p.account);
        }
        refresh_twins(&a);
        RUNNING.store(false, Ordering::Release);
    });
}
/// Each copy's limits and plan, from its own Codex login file.
fn refresh_twins(a: &Shared) {
    let ids: Vec<String> =
        a.db.lock()
            .unwrap()
            .data
            .twins
            .iter()
            .map(|t| t.id.clone())
            .collect();
    for id in ids {
        let k = crate::twins::key(&id);
        let Some((token, account)) = crate::twins::login(&id) else {
            a.db.lock().unwrap().data.twin_plan.remove(&k);
            continue;
        };
        let plan = auth::plan_type(&token).unwrap_or_default();
        {
            let mut db = a.db.lock().unwrap();
            let d = &mut db.data;
            // Signed into another account: the old account's numbers go.
            if d.twin_plan.get(&k).is_some_and(|(_, was)| *was != account) {
                d.plans.remove(&k);
                d.plan_ends.remove(&k);
                d.usage.remove(&k);
            }
            d.twin_plan.insert(k.clone(), (plan, account.clone()));
        }
        // An expired login (Codex not running to refresh it) waits for the copy's next start.
        if let Ok(u) = ask_with(&token, &account) {
            note(a, &k, u)
        }
        note_plan(a, &k, &token, &account);
    }
    a.post(Event::Redraw)
}
/// "2h 10m", "3d 4h": time until a reset.
pub fn left(resets: u64) -> String {
    let s = resets.saturating_sub(now());
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{}m", m.max(1))
    }
}
/// A window that has already reset reads as unused, with no reset time (`resets` 0): the next
/// window starts with the next message.
pub fn current(w: Option<Window>) -> Option<Window> {
    w.map(|w| {
        if w.resets <= now() {
            Window {
                used: 0.,
                resets: 0,
            }
        } else {
            w
        }
    })
}

#[cfg(test)]
#[test]
fn limits_from_every_source() {
    let h = [
        ("x-codex-primary-used-percent", "6"),
        ("x-codex-primary-window-minutes", "300"),
        ("x-codex-primary-reset-at", "1797625259"),
        ("x-codex-secondary-used-percent", "83.5"),
        ("x-codex-secondary-window-minutes", "10080"),
        ("x-codex-secondary-reset-at", "1797967622"),
        ("x-request-id", "abc"),
    ];
    let u = from_headers(h.into_iter()).unwrap();
    assert_eq!(
        u.five,
        Some(Window {
            used: 6.,
            resets: 1797625259
        })
    );
    assert_eq!(u.week.unwrap().used, 83.5);
    assert_eq!(
        from_headers([("x-request-id", "1")].into_iter()),
        None,
        "no limits, no change"
    );
    let e = json!({"rate_limit":{"primary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_at":100},
        "secondary_window":{"used_percent":40,"limit_window_seconds":604800,"reset_at":200}}});
    let u = from_endpoint(&e).unwrap();
    assert_eq!((u.five.unwrap().used, u.week.unwrap().resets), (12., 200));
    let old = Some(Window {
        used: 40.,
        resets: 1,
    });
    assert_eq!(
        current(old),
        Some(Window {
            used: 0.,
            resets: 0
        }),
        "a window that reset reads as unused and not running"
    );
    let older = [
        ("x-codex-primary-used-percent", "20"),
        ("x-codex-primary-window-minutes", "300"),
        ("x-codex-primary-reset-after-seconds", "600"),
    ];
    let u = from_headers(older.into_iter()).unwrap();
    assert!(u.five.unwrap().resets.abs_diff(now() + 600) <= 2 && u.week.is_none());
    assert_eq!(left(now() + 2 * 3600 + 600), "2h 10m");
    assert_eq!(left(now() + 3 * 86_400 + 4 * 3600 + 5), "3d 4h");
}

#[cfg(test)]
#[test]
fn plan_dates_read_plainly() {
    assert_eq!(instant(&json!("2027-01-12T00:00:00Z")), Some(1_799_712_000));
    assert_eq!(
        instant(&json!("2027-01-12T05:00:00.123+05:00")),
        Some(1_799_712_000)
    );
    assert_eq!(instant(&json!("2027-01-12")), Some(1_799_712_000));
    assert_eq!(instant(&json!(1_799_712_000)), Some(1_799_712_000));
    // Midday UTC is the same day in every time zone this PC could be in.
    assert_eq!(
        day(&json!("2027-01-12T12:00:00Z")).as_deref(),
        Some("12 Jan 2027")
    );
    let v = |e: V| json!({"accounts":{"acc":{"entitlement":e}}});
    let line = |e: V| plan_line(&v(e), "acc").unwrap();
    assert_eq!(
        line(
            json!({"has_active_subscription":true,"renews_at":"2027-01-12T12:00:00Z","expires_at":"2027-01-12T12:00:00Z"})
        ),
        "Renews 12 Jan 2027"
    );
    assert_eq!(
        line(
            json!({"has_active_subscription":true,"renews_at":"2027-01-12T12:00:00Z","cancels_at":"2026-12-30T12:00:00Z"})
        ),
        "Expiry 30 Dec 2026"
    );
    assert_eq!(
        line(
            json!({"has_active_subscription":true,"expires_at":"2027-02-01T12:00:00Z","is_active_subscription_gratis":true})
        ),
        "Expiry 1 Feb 2027"
    );
    assert_eq!(
        line(json!({"has_active_subscription":false})),
        "No active plan"
    );
    let end = |e: V| plan_end(&v(e), "acc");
    assert_eq!(
        end(json!({"renews_at":"2027-01-12T00:00:00Z"})),
        Some(1_799_712_000)
    );
    assert_eq!(
        end(json!({"renews_at":"2027-01-12T00:00:00Z","cancels_at":"2027-01-12T00:00:00Z"})),
        Some(1_799_712_000)
    );
    assert_eq!(days_left(now() as i64 + 86_400 * 3 - 10), 3);
    assert_eq!(days_left(0), 0);
}
