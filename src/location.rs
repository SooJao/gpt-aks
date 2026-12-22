//! Read only Codex local routing metadata. Never fall back to the last active request.
use super::*;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::null_mut,
};
type Handle = *mut c_void;
#[link(name = "winsqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(path: *const c_char, db: *mut Handle, flags: i32, vfs: *const c_char)
    -> i32;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        len: i32,
        stmt: *mut Handle,
        end: *mut *const c_char,
    ) -> i32;
    fn sqlite3_step(stmt: Handle) -> i32;
    fn sqlite3_column_text(stmt: Handle, col: i32) -> *const c_char;
    fn sqlite3_finalize(stmt: Handle) -> i32;
    fn sqlite3_close(db: Handle) -> i32;
}
fn query<const N: usize>(file: &str, sql: &str) -> Option<[String; N]> {
    let path = desktop::home().ok()?.join(file);
    let path = CString::new(path.to_str()?).ok()?;
    let stmt = CString::new(sql).ok()?;
    unsafe {
        let mut db = null_mut();
        let mut q = null_mut();
        let mut row = None;
        // SQLITE_OPEN_READONLY, one row only. An ambiguous scope must not select a user.
        if sqlite3_open_v2(path.as_ptr(), &mut db, 1, std::ptr::null()) == 0
            && sqlite3_prepare_v2(db, stmt.as_ptr(), -1, &mut q, null_mut()) == 0
            && sqlite3_step(q) == 100
        {
            let data = std::array::from_fn(|i| {
                let p = sqlite3_column_text(q, i as i32);
                if p.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            });
            if sqlite3_step(q) == 101 {
                row = Some(data)
            }
        }
        if !q.is_null() {
            sqlite3_finalize(q);
        }
        if !db.is_null() {
            sqlite3_close(db);
        }
        row
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Chat {
    pub tid: Uuid,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub cwd: String,
    pub name: String,
}
fn route(raw: &str) -> Option<Uuid> {
    let v: V = serde_json::from_str(raw).ok()?;
    let id = v
        .as_str()
        .or_else(|| v["route"].as_str())?
        .strip_prefix("/local/")?;
    Uuid::parse_str(id).ok()
}
pub fn current() -> Option<Chat> {
    let [json] = query(
        ".codex-global-state.sqlite",
        "SELECT value FROM settings WHERE key='desktop-last-route-v1' LIMIT 2",
    )?;
    let tid = route(&json)?;
    // Only interpolated value is a parsed UUID. The row is picked by id, so chats that share a
    // name are fine; an unnamed chat is shown by Codex under its title. Never read drafts.
    let [provider, model, effort, cwd, name] = query(
        "state_5.sqlite",
        &format!(
            "SELECT model_provider,model,reasoning_effort,cwd,COALESCE(name,title) FROM threads WHERE id='{tid}' AND archived=0 AND COALESCE(name,title)<>''"
        ),
    )?;
    Some(Chat {
        tid,
        provider,
        model,
        effort,
        cwd,
        name,
    })
}
#[cfg(test)]
#[test]
fn strict_local_routes() {
    let id = Uuid::new_v4();
    assert_eq!(
        route(&json!({"route":format!("/local/{id}")}).to_string()),
        Some(id)
    );
    assert_eq!(route(&json!(format!("/local/{id}")).to_string()), Some(id));
    for r in [
        "",
        "/",
        "/cloud/123",
        "/local/invalid",
        "/local/123/settings",
    ] {
        assert!(route(&json!({"route":r}).to_string()).is_none());
    }
}
