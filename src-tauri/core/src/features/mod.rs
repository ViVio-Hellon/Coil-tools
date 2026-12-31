//! Rust に切り替えた機能(docs/Rust移行台帳.md の区切りごと)。
//!
//! ```text
//! answer ─▶ TABLE に道がある? ─無─▶ None(Python へ中継)
//!              │有
//!              ├ 設定で Python に戻してある? ─▶ None
//!              └▶ 守り(別のページ・合言葉・画面の持ち主) → 機能 → 差し込み(色・窓・心拍・エラーの知らせ)
//! ```
//! 応答は Python(Flask)のものと1文字まで同じにする(`tools/rust_routes.py` が並べて比べる)。
//! ログの行と画面の持ち主は、持ち主が Python のままなので頼む(`Bridge::ask_owner`)。

mod details_master;
mod docs;
mod html;
mod manual;
mod theme;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Instant, SystemTime};

use coil_biz::{incidents, local_settings, log, logs, pyjson};
use serde_json::{json, Map, Value};

use crate::bridge::{Bridge, Reply};
use crate::config;
use crate::router::{percent_decode, Via};

const APP: &str = "coil_packing_tools.app";

/// 受けた要求1件
pub struct Req<'a> {
    pub bridge: &'a Arc<Bridge>,
    pub via: Via,
    pub post: bool,
    /// 元の文字に戻した道
    pub path: String,
    pub facts: Arc<Value>,
    args: Vec<(String, String)>,
    headers: &'a [(String, String)],
    body: &'a [u8],
}

impl Req<'_> {
    /// `?名前=値`(最初の1つ。無ければ空)
    pub fn arg(&self, name: &str) -> &str {
        self.args.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
    }
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }
    /// 本文の JSON。JSON でなければ空
    pub fn json(&self) -> Map<String, Value> {
        let kind = self.header("content-type").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        if kind != "application/json" && !(kind.starts_with("application/") && kind.ends_with("+json")) {
            return Map::new();
        }
        match serde_json::from_slice(self.body) {
            Ok(Value::Object(o)) => o,
            _ => Map::new(),
        }
    }
    pub fn fact(&self, name: &str) -> &str {
        self.facts[name].as_str().unwrap_or("")
    }
    fn token_ok(&self) -> bool {
        let given = ["x-tool-token", "x-app-token"].iter().map(|n| self.header(n)).find(|v| !v.is_empty()).unwrap_or(self.arg("t"));
        let want = self.bridge.token();
        // 違いの場所が時間から分からないように、最後まで比べる
        given.len() == want.len() && given.bytes().zip(want.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0
    }
    fn same_origin(&self) -> bool {
        matches!(self.header("sec-fetch-site"), "" | "same-origin" | "none")
    }
}

/// 文字の JSON の値を Python の `str(body.get(名前, 既定))` にする
pub fn text_of(body: &Map<String, Value>, name: &str, default: &str) -> String {
    body.get(name).map_or(default.into(), pyjson::py_str)
}

// ------------------------------------------------------------------ 答えの形
pub fn json_reply(status: u16, body: &Value) -> Reply {
    reply(status, "application/json", pyjson::jsonify(body))
}
/// 梱包明細・統合画面の断り
pub fn refuse(status: u16, code: &str, message: &str) -> Reply {
    json_reply(status, &json!({"error": {"code": code, "message": message}}))
}
pub fn html_reply(status: u16, body: String) -> Reply {
    reply(status, "text/html; charset=utf-8", body)
}
fn reply(status: u16, kind: &str, body: String) -> Reply {
    Reply { status, headers: vec![("Content-Type".into(), kind.into())], body: body.into_bytes() }
}
/// 別の道へ移す(Flask の `redirect` と同じ本文)
pub fn redirect(to: &str) -> Reply {
    let mut r = html_reply(302, format!(
        "<!doctype html>\n<html lang=en>\n<title>Redirecting...</title>\n<h1>Redirecting...</h1>\n<p>You should be redirected \
         automatically to the target URL: <a href=\"{to}\">{to}</a>. If not, click the link.\n"));
    r.headers.push(("Location".into(), to.into()));
    r
}

// ------------------------------------------------------------------ どの道が、どの区切りか
type Handler = fn(&Req) -> Reply;

/// 守り方
#[derive(Clone, Copy, PartialEq)]
enum Guard {
    /// 画面そのもの・業務データを含まない文書
    Open,
    /// 梱包明細の API(別のページ・合言葉・画面の持ち主)
    Details,
}

struct Route {
    /// 台帳の番号。設定の `python_features` に書くと Python に戻る
    part: &'static str,
    /// (GET で受けるか, POST で受けるか)
    get: Option<Handler>,
    post: Option<Handler>,
    guard: Guard,
    path: fn(&str) -> bool,
    /// この条件に合わない要求は Python に任せる
    when: fn(&Req) -> bool,
}

fn always(_: &Req) -> bool {
    true
}

static TABLE: [Route; 5] = [
    Route { part: "統1", get: Some(manual::page), post: None, guard: Guard::Open, path: manual::is_path, when: always },
    Route { part: "統1", get: Some(theme::state), post: Some(theme::save), guard: Guard::Open, path: |p| p == "/api/theme", when: always },
    Route { part: "明1", get: Some(docs::page), post: None, guard: Guard::Open, path: docs::is_path, when: always },
    Route { part: "明1", get: Some(details_master::browse), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/master/browse", when: details_master::is_ours },
    Route { part: "明1", get: None, post: Some(details_master::export), guard: Guard::Details,
            path: |p| p == "/details/api/master/export", when: details_master::is_ours },
];

/// Python に戻してある区切り。この PC の設定と config/app.json を足し合わせる。起動のときに1回だけ読む
fn kept_in_python(facts: &Value) -> &'static [String] {
    static KEPT: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    KEPT.get_or_init(|| {
        let mut out: Vec<String> = Vec::new();
        let mine = local_settings::load(&PathBuf::from(facts["settings"].as_str().unwrap_or("")));
        for list in [mine.get("python_features"), Some(config::python_features())].into_iter().flatten() {
            out.extend(list.as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|s| s.trim().to_string()));
        }
        if !out.is_empty() {
            log::info(APP, &format!("設定で Python の処理に戻している区切り: {}", out.join(" ")));
        }
        out
    })
}

/// ログの行を、ログの持ち主(Python)に頼むようにする
pub fn install(bridge: &Arc<Bridge>) {
    let bridge = Arc::downgrade(bridge);
    log::set_sink(Some(Box::new(move |name, level, text| {
        if let Some(b) = bridge.upgrade() {
            b.tell_owner("log", &json!({"name": name, "level": level.name(), "text": text, "request": logs::request()}));
        }
    })));
}

/// Rust に切り替えた機能なら答える。まだなら None(Python へ)
pub fn answer(bridge: &Arc<Bridge>, via: Via, method: &str, path: &str, query: &str, headers: &[(String, String)], body: &[u8]) -> Option<Reply> {
    let facts = bridge.facts()?;
    let post = match method {
        "GET" => false,
        "POST" => true,
        _ => return None,
    };
    let path = percent_decode(path)?;
    let route = TABLE.iter().find(|r| (r.path)(&path) && if post { r.post } else { r.get }.is_some())?;
    if kept_in_python(&facts).iter().any(|k| k == route.part || k == "all") {
        return None;
    }
    let req = Req { bridge, via, post, path, facts, args: parse_query(query), headers, body };
    if !(route.when)(&req) {
        return None;
    }
    let started = Instant::now();
    logs::set_request(&request_mark());
    let handler = if post { route.post? } else { route.get? };
    let mut reply = guard(&req, route.guard).unwrap_or_else(|| run(handler, &req));
    if !post && reply.status == 200 && header_of(&reply, "content-type").starts_with("text/html") {
        reply.body = html::dress(&req, String::from_utf8_lossy(&reply.body).into_owned()).into_bytes();
    }
    for (k, v) in [("X-Content-Type-Options", "nosniff"), ("X-Frame-Options", "SAMEORIGIN"), ("Referrer-Policy", "no-referrer"),
                   ("Cache-Control", "no-store"), ("Pragma", "no-cache"), ("Expires", "0"), ("X-Answered-By", "rust")] {
        reply.headers.push((k.into(), v.into()));
    }
    trail(method, &req, query, &reply, started);
    logs::set_request("");
    Some(reply)
}

fn header_of<'a>(reply: &'a Reply, name: &str) -> &'a str {
    reply.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
}

/// 思わぬ止まり方をしても、ほかの要求は動かし続ける。画面には理由の文を出す
fn run(handler: Handler, req: &Req) -> Reply {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(req))).unwrap_or_else(|why| {
        let why = why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        let title = format!("{} {}: {why}", if req.post { "POST" } else { "GET" }, req.path);
        let said = req.bridge.ask_owner("incident", &json!({"title": title})).unwrap_or(Value::Null);
        let (id, message) = (&said["error_id"], said["message"].as_str().unwrap_or("処理中にエラーが起きました。"));
        json_reply(500, &json!({"ok": false, "reason": "internal_error", "message": message,
                                "error": {"code": "internal_error", "message": message}, "error_id": id}))
    })
}

fn guard(req: &Req, kind: Guard) -> Option<Reply> {
    let site = req.header("sec-fetch-site");
    if req.post && !req.same_origin() {
        log::warn("app", &format!("別のページからの送信を拒否: {site} {}", req.path));
        return Some(refuse(403, "cross_origin", "別のページからは利用できません"));
    }
    if kind == Guard::Open {
        return None;
    }
    if !req.same_origin() {
        log::warn("meisai.app", &format!("別オリジンからの要求を拒否: {site} {}", req.path));
        return Some(refuse(403, "cross_origin", "別のページからは利用できません"));
    }
    if !req.token_ok() {
        log::warn("meisai.app", &format!("トークン不一致で拒否: {}", req.path));
        return Some(refuse(401, "bad_token", "この画面は無効になりました。アプリを開き直してください"));
    }
    let mine = req.bridge.ask_owner("details.screen", &json!({"screen": req.header("x-tool-screen")}));
    if mine.is_ok_and(|v| v["ok"] == true) {
        return None;
    }
    log::warn("meisai.app", &format!("画面を持っていない要求を拒否: {}", req.path));
    Some(refuse(409, "screen_taken", "この画面はもう使われていません。同じアプリを2枚開いたときは、あとから引き継いだほうだけが使えます"))
}

/// 要求を1行残す。断りは、画面に出した文も残す(Python の `_install_error_trail` と同じ行)
fn trail(method: &str, req: &Req, query: &str, reply: &Reply, started: Instant) {
    let full = format!("{}?{query}", req.path);
    let url = incidents::mask_url(full.trim_end_matches('?'));
    log::info(APP, &format!("\"{method} {url}\" {} {}ms", reply.status, started.elapsed().as_millis()));
    if reply.status >= 400 {
        let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        let shown = body["message"].as_str().or(body["error"]["message"].as_str()).unwrap_or("");
        let shown: String = shown.chars().take(300).collect();
        if !shown.is_empty() || reply.status >= 500 {
            let shown = if shown.is_empty() { "(文言なし)" } else { &shown };
            log::warn(APP, &format!("断り・失敗 {} {method} {url}: {shown}", reply.status));
        }
    }
}

fn request_mark() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let mixed = (now ^ NEXT.fetch_add(1, Ordering::Relaxed).rotate_left(17)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("R-{:06X}", mixed >> 40)
}

/// `a=1&b=%E3%81%82+x` を分ける
fn parse_query(query: &str) -> Vec<(String, String)> {
    let plain = |t: &str| {
        let t = t.replace('+', " ");
        percent_decode(&t).unwrap_or(t)
    };
    query.split('&').filter(|kv| !kv.is_empty()).map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (plain(k), plain(v))
    }).collect()
}

/// 静的ファイルの版(`<版>-<中身の指紋8文字>`。Python の `security.static_version` と同じ)
pub fn static_url(req: &Req, name: &str) -> String {
    type Kept = HashMap<PathBuf, (SystemTime, u64, String)>;
    static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);
    let version = req.facts["versions"]["app"].as_str().unwrap_or("");
    let path = config::app_root().join("static").join(name);
    let print = || -> std::io::Result<String> {
        use sha1::Digest;
        let meta = std::fs::metadata(&path)?;
        let (at, size) = (meta.modified()?, meta.len());
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((a, n, p)) = kept.get(&path) {
            if *a == at && *n == size {
                return Ok(p.clone());
            }
        }
        let sum = sha1::Sha1::digest(std::fs::read(&path)?);
        let text: String = sum.iter().take(4).map(|b| format!("{b:02x}")).collect();
        kept.insert(path.clone(), (at, size, text.clone()));
        Ok(text)
    };
    let stamp = print().map_or(String::new(), |p| format!("-{p}"));
    format!("/static/{name}?v={version}{stamp}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 問い合わせの文字を分ける() {
        let got = parse_query("source=master&q=%E3%81%82+b&q=x&t=");
        assert_eq!(got[1], ("q".into(), "あ b".into()));
        assert_eq!(got.len(), 4);
    }
}
