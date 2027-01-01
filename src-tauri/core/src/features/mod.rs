//! Rust に切り替えた機能(docs/Rust移行台帳.md の区切りごと)。
//!
//! ```text
//! answer ─▶ TABLE に道がある? ─無─▶ None(Python へ中継)
//!              │有
//!              ├ 設定で Python に戻してある? ─▶ None
//!              └▶ 守り(別のページ・合言葉・画面の持ち主) → 機能 → 差し込み(色・窓・心拍・エラーの知らせ)
//! ```
//! 応答は Python(Flask)のものと1文字まで同じにする(`tools/rust_routes.py` が並べて比べる)。
//! ログの行は、持ち主が Python のままなので頼む(`Bridge::ask_owner`)。

mod details_history;
mod details_import;
mod details_master;
mod details_page;
mod details_screen;
mod details_settings;
mod details_work;
mod docs;
mod html;
mod manual;
mod material;
mod pena;
mod pena_master;
pub mod shell;
mod theme;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Instant, SystemTime};

use coil_biz::{incidents, log, logs, pyjson, query};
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
    /// 本文。まとまり(辞書)でない物が来たら、Python と同じく止まる(エラーの記録が残り 500 になる)
    pub fn body(&self) -> Map<String, Value> {
        if let Ok(v) = serde_json::from_slice::<Value>(self.body) {
            if !v.is_object() && coil_biz::pena::truthy(&v) {
                panic!("AttributeError: 送られた物の形が違います");
            }
        }
        self.json()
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
    /// 梱包明細の帳票(別のタブで開くので、画面の持ち主でなくてよい)
    Paper,
    /// ペナラベルの API(断りの形が違う。画面の持ち主は、書く口だけがそれぞれ確かめる)
    Pena,
    /// 資材計算の API と帳票(断りの形が違う)
    Material,
}

struct Route {
    /// 台帳の番号。設定の `python_features` に書くと Python に戻る
    part: &'static str,
    /// (GET で受けるか, POST で受けるか)
    get: Option<Handler>,
    post: Option<Handler>,
    guard: Guard,
    path: fn(&str) -> bool,
    /// この条件に合わない要求は、次の行(無ければ Python)に任せる
    when: fn(&Req) -> bool,
}

fn always(_: &Req) -> bool {
    true
}

/// 切り替えた区切り(Python に「持ち主は Rust」と知らせる)
pub const PARTS: &[&str] = &["統1", "明1", "明2", "明3", "明4", "明5", "ペ1", "ペ3", "ペ4", "資2", "資3", "資4", "統2", "統3"];

/// 道が1つだけの行
macro_rules! at {
    ($part:literal, GET $f:expr, $guard:ident, $path:literal) => {
        Route { part: $part, get: Some($f), post: None, guard: Guard::$guard, path: |p| p == $path, when: always }
    };
    ($part:literal, POST $f:expr, $guard:ident, $path:literal) => {
        Route { part: $part, get: None, post: Some($f), guard: Guard::$guard, path: |p| p == $path, when: always }
    };
}

static TABLE: [Route; 80] = [
    // 統2(統合画面・終わり方・ログ)と統3(管理者以外停止)は、画面の数と未保存の入力を共に使うので一緒に切り替える
    Route { part: "統2", get: Some(shell::pages::index), post: None, guard: Guard::Open, path: |p| p == "/", when: shell::pages::can_open },
    at!("統2", GET shell::pages::favicon, Open, "/favicon.ico"),
    at!("統2", GET shell::pages::health, Open, "/api/health"),
    at!("統2", GET shell::pages::health, Open, "/details/api/health"),
    at!("統2", GET shell::pages::health, Open, "/material/api/health"),
    at!("統2", POST shell::pages::alive, Open, "/api/alive"),
    at!("統2", GET shell::pages::details_entry, Open, "/details/"),
    at!("統2", GET shell::pages::material_entry, Open, "/material/"),
    at!("統2", GET shell::pages::close_ask, Open, "/api/close-ask"),
    at!("統2", POST shell::pages::close_answer, Open, "/api/close-answer"),
    at!("統2", POST shell::pages::control_stop, Open, "/api/control/stop"),
    at!("統2", POST shell::pages::shutdown, Open, "/api/shutdown"),
    at!("統2", POST shell::pages::module_shutdown, Open, "/details/api/shutdown"),
    at!("統2", POST shell::pages::module_shutdown, Open, "/material/api/shutdown"),
    at!("統2", GET shell::logs::page, Open, "/log"),
    at!("統2", POST shell::logs::client_log, Open, "/api/client-log"),
    at!("統2", GET shell::logs::log_status, Open, "/api/log/status"),
    at!("統2", POST shell::logs::settings, Open, "/api/log/settings"),
    at!("統2", GET shell::logs::distribution_state, Open, "/api/log/distribution"),
    at!("統2", POST shell::logs::distribution_action, Open, "/api/log/distribution"),
    at!("統2", GET shell::logs::incidents, Open, "/api/log/incidents"),
    at!("統2", GET shell::logs::recent, Open, "/api/log/recent"),
    Route { part: "統2", get: None, post: Some(shell::pages::details_alive), guard: Guard::Open, path: |p| p == "/details/api/alive", when: |r| ours(&r.facts, "明4") },
    Route { part: "統2", get: None, post: Some(shell::pages::material_alive), guard: Guard::Open, path: |p| p == "/material/api/alive", when: |r| ours(&r.facts, "資2") },
    Route { part: "統2", get: Some(shell::logs::incident), post: None, guard: Guard::Open,
            path: |p| p.strip_prefix("/api/log/incidents/").is_some_and(|i| !i.is_empty() && !i.contains('/')), when: always },
    at!("統3", GET shell::pages::remote_state, Open, "/api/remote-stop/state"),
    at!("統3", POST shell::pages::remote_report, Open, "/api/remote-stop/report"),
    at!("統3", POST shell::pages::remote_notes_seen, Open, "/api/remote-stop/notes-seen"),
    at!("統3", GET shell::pages::remote_overview, Open, "/api/remote-stop/overview"),
    Route { part: "統3", get: None, post: Some(shell::pages::remote_change), guard: Guard::Open,
            path: |p| ["issue", "extend", "clear"].iter().any(|w| p.strip_prefix("/api/remote-stop/") == Some(w)), when: always },
    Route { part: "統1", get: Some(manual::page), post: None, guard: Guard::Open, path: manual::is_path, when: always },
    Route { part: "統1", get: Some(theme::state), post: Some(theme::save), guard: Guard::Open, path: |p| p == "/api/theme", when: always },
    Route { part: "明1", get: Some(docs::page), post: None, guard: Guard::Open, path: docs::is_path, when: always },
    Route { part: "明1", get: Some(details_master::browse), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/master/browse", when: details_master::is_master },
    Route { part: "明1", get: None, post: Some(details_master::export), guard: Guard::Details,
            path: |p| p == "/details/api/master/export", when: details_master::is_master },
    Route { part: "明2", get: Some(details_master::browse), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/master/browse", when: always },
    Route { part: "明2", get: None, post: Some(details_master::export), guard: Guard::Details,
            path: |p| p == "/details/api/master/export", when: always },
    Route { part: "明2", get: Some(details_history::status), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/history/status", when: always },
    Route { part: "明2", get: None, post: Some(details_history::send), guard: Guard::Details,
            path: |p| p == "/details/api/history/send", when: always },
    Route { part: "明2", get: None, post: Some(details_history::search), guard: Guard::Details,
            path: |p| p == "/details/api/history/search", when: always },
    Route { part: "明2", get: None, post: Some(details_history::export), guard: Guard::Details,
            path: |p| p == "/details/api/history/export", when: always },
    Route { part: "明2", get: Some(details_history::sheets), post: None, guard: Guard::Paper,
            path: |p| p == "/details/report/history", when: always },
    Route { part: "明2", get: Some(details_history::records), post: None, guard: Guard::Paper,
            path: |p| p == "/details/report/records", when: always },
    Route { part: "明3", get: Some(details_import::progress), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/import/progress", when: always },
    Route { part: "明3", get: Some(details_import::check), post: None, guard: Guard::Details,
            path: |p| p == "/details/api/import/check", when: always },
    Route { part: "明3", get: None, post: Some(details_import::import), guard: Guard::Details,
            path: |p| p == "/details/api/import", when: always },
    Route { part: "明4", get: Some(details_page::page), post: None, guard: Guard::Open,
            path: |p| p == "/details/meisai", when: always },
    Route { part: "明4", get: None, post: Some(details_screen::claim), guard: Guard::Paper,
            path: |p| p == "/details/api/screen/claim", when: always },
    Route { part: "明4", get: None, post: Some(details_screen::take_over), guard: Guard::Paper,
            path: |p| p == "/details/api/screen/take-over", when: always },
    Route { part: "明4", get: None, post: Some(details_screen::release), guard: Guard::Paper,
            path: |p| p == "/details/api/screen/release", when: always },
    Route { part: "明4", get: Some(details_screen::state), post: None, guard: Guard::Paper,
            path: |p| p == "/details/api/screen/state", when: always },
    Route { part: "明4", get: None, post: Some(details_work::open_lot), guard: Guard::Details,
            path: |p| p == "/details/api/lot", when: always },
    Route { part: "明4", get: None, post: Some(details_work::clear_lot), guard: Guard::Details,
            path: |p| p == "/details/api/clear-lot", when: always },
    Route { part: "明4", get: None, post: Some(details_work::clear_all), guard: Guard::Details,
            path: |p| p == "/details/api/clear-all", when: always },
    Route { part: "明4", get: None, post: Some(details_work::zen_kotei), guard: Guard::Details,
            path: |p| p == "/details/api/zen-kotei", when: always },
    Route { part: "明4", get: None, post: Some(details_work::jou_su), guard: Guard::Details,
            path: |p| p == "/details/api/jou-su", when: always },
    Route { part: "明4", get: None, post: Some(details_work::weights), guard: Guard::Details,
            path: |p| p == "/details/api/weights", when: always },
    Route { part: "明4", get: None, post: Some(details_work::strands), guard: Guard::Details,
            path: |p| p == "/details/api/strands", when: always },
    Route { part: "明4", get: None, post: Some(details_work::reverse), guard: Guard::Details,
            path: |p| p == "/details/api/reverse", when: always },
    Route { part: "明4", get: None, post: Some(details_work::stack_max), guard: Guard::Details,
            path: |p| p == "/details/api/stack-max", when: always },
    Route { part: "明4", get: None, post: Some(details_work::stack), guard: Guard::Details,
            path: |p| p == "/details/api/stack", when: always },
    Route { part: "明4", get: None, post: Some(details_work::unstack), guard: Guard::Details,
            path: |p| p == "/details/api/unstack", when: always },
    Route { part: "明4", get: None, post: Some(details_work::discard), guard: Guard::Details,
            path: |p| p == "/details/api/discard", when: always },
    Route { part: "明4", get: None, post: Some(details_work::output), guard: Guard::Details,
            path: |p| p == "/details/api/output", when: always },
    Route { part: "明4", get: None, post: Some(details_work::edit_output), guard: Guard::Details,
            path: |p| p == "/details/api/edit-output", when: always },
    Route { part: "明4", get: None, post: Some(details_work::edit_cancel), guard: Guard::Details,
            path: |p| p == "/details/api/edit-cancel", when: always },
    Route { part: "明4", get: None, post: Some(details_work::printed), guard: Guard::Details,
            path: |p| p == "/details/api/printed", when: always },
    Route { part: "明4", get: Some(details_work::qa), post: None, guard: Guard::Paper,
            path: |p| p == "/details/report/qa-mark", when: always },
    Route { part: "明4", get: Some(details_work::slip_check), post: None, guard: Guard::Paper,
            path: |p| p == "/details/report/slip-check", when: always },
    Route { part: "明4", get: Some(details_work::sheet), post: None, guard: Guard::Paper,
            path: details_work::is_sheet, when: always },
    Route { part: "明4", get: Some(details_work::sheets), post: None, guard: Guard::Paper,
            path: details_work::is_sheets, when: always },
    Route { part: "明4", get: None, post: Some(details_work::edits), guard: Guard::Paper,
            path: details_work::is_edits, when: always },
    Route { part: "明5", get: Some(details_settings::get), post: Some(details_settings::post), guard: Guard::Details,
            path: |p| p.starts_with("/details/api/settings"), when: details_settings::known },
    // ペ1・ペ3・ペ4 は状態DB と設定を共に使う。全部こちらが持つときは、マスタ管理の口もここで答える
    Route { part: "ペ3", get: Some(pena::api), post: Some(pena::api), guard: Guard::Pena, path: pena::is_api, when: |r| ours(&r.facts, "ペ3") },
    Route { part: "ペ3", get: Some(pena::page), post: None, guard: Guard::Open, path: pena::is_page, when: always },
    Route { part: "ペ3", get: None, post: Some(pena::post_elsewhere), guard: Guard::Open, path: pena::is_page, when: always },
    Route { part: "ペ1", get: Some(pena_master::answer), post: Some(pena_master::answer), guard: Guard::Pena, path: pena_master::is_path, when: always },
    // 資2(計算)・資3(チェックリストと発注票)・資4(設定とマスタ管理)は、作業状態と手元DB を共に使うので1つの行で持つ
    Route { part: "資2", get: Some(material::page), post: None, guard: Guard::Open, path: material::is_page, when: always },
    Route { part: "資3", get: Some(material::report), post: None, guard: Guard::Material, path: material::is_report, when: material::known },
    Route { part: "資4", get: Some(material::api), post: Some(material::api), guard: Guard::Material, path: material::is_api, when: material::known },
];

/// ログの行をログの持ち主(Python)に頼み、裏の仕事の合図を受ける
pub fn install(bridge: &Arc<Bridge>) {
    let send = details_history::start(bridge);
    let weak = Arc::downgrade(bridge);
    bridge.set_on_kick(move |what| match what {
        "details.history" => send(),
        "details.boot_import" => details_import::boot(&weak),
        "details.distribution" => details_settings::boot(&weak),
        "details.refresh" => details_import::refresh(&weak),
        "pena.boot" => pena::boot(&weak),
        "pena.start" => pena_master::start(&weak),
        "shell.watch" | "shell.start" => shell::on_kick(&weak, what),
        what if what.starts_with("material.") => material::on_kick(&weak, what),
        _ => {
            if let Some(gap) = what.strip_prefix("details.wake:") {
                details_screen::note_wake(gap.parse().unwrap_or(0.0));
            }
        }
    });
    let bridge = Arc::downgrade(bridge);
    log::set_sink(Some(Box::new(move |name, level, text| {
        if let Some(b) = bridge.upgrade() {
            b.tell_owner("log", &json!({"name": name, "level": level.name(), "text": text, "request": logs::request()}));
        }
    })));
}

/// その区切りの持ち主が Rust か(設定で Python に戻していない)
pub fn ours(facts: &Value, part: &str) -> bool {
    facts["python_features"].as_array().is_some_and(|kept| !kept.iter().any(|k| k == part || k == "all"))
}

/// Python に答えてもらう要求のうち、**画面の持ち主の分だけ**をこちらで済ませる(持ち主は明4)。
/// 持ち主でない画面の操作は、Python へ渡さずに断る。心拍には「まだ持ち主か」を添える
pub fn before_python(bridge: &Arc<Bridge>, via: Via, method: &str, path: &str, query: &str, headers: &mut Vec<(String, String)>, body: &[u8]) -> Option<Reply> {
    const HOLDS: &str = "X-Screen-Holds";
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case(HOLDS));
    let facts = bridge.facts()?;
    let path = percent_decode(path)?;
    if path == "/material/api/alive" && method == "POST" && ours(&facts, "資2") {
        let holds = {
            let req = Req { bridge, via, post: true, path, facts, args: query::parse(query), headers, body };
            req.same_origin().then(|| material::alive(&req))
        }?;
        headers.push((HOLDS.into(), if holds { "1" } else { "0" }.into()));
        return None;
    }
    if path == "/pena/api/shutdown" && method == "POST" && shell::here(&facts) {
        // ペナラベルを Python に戻した形。開いている画面と打ちかけの入力を知っているのは Rust だけなので、先に関門を通す
        let req = Req { bridge, via, post: true, path, facts, args: query::parse(query), headers, body };
        if !req.same_origin() || !req.token_ok() {
            return None;
        }
        let started = Instant::now();
        logs::set_request(&request_mark());
        let refused = shell::gate(&req, &req.json()).map(|mut reply| {
            finish(&req.path, &mut reply);
            trail(method, &req, query, &reply, started);
            reply
        });
        logs::set_request("");
        return refused;
    }
    if !path.starts_with("/details/api/") || path == "/details/api/health" || !ours(&facts, "明4") {
        return None;
    }
    let mut holds = None;
    {
        let req = Req { bridge, via, post: method == "POST", path, facts, args: query::parse(query), headers, body };
        if !req.same_origin() {
            return None;                              // 断るのは Python(文言もログも同じ)
        }
        if req.path == "/details/api/alive" {
            if req.post {
                holds = Some(details_screen::alive(&req));
            }
        } else if req.token_ok() && !details_screen::holds(&req) {
            let started = Instant::now();
            logs::set_request(&request_mark());
            let mut reply = screen_taken(&req);
            finish(&req.path, &mut reply);
            trail(method, &req, query, &reply, started);
            logs::set_request("");
            return Some(reply);
        }
    }
    if let Some(holds) = holds {
        headers.push((HOLDS.into(), if holds { "1" } else { "0" }.into()));
    }
    None
}

/// Python が答えた心拍を、画面を数える側(統2)にも知らせる
pub fn after_python(bridge: &Arc<Bridge>, via: Via, method: &str, path: &str, query: &str, headers: &[(String, String)], body: &[u8], reply: &mut Reply) {
    if let (Some(facts), Some(path)) = (bridge.facts().filter(|f| shell::here(f)), percent_decode(path)) {
        shell::pages::after_python(&Req { bridge, via, post: method == "POST", path, facts, args: query::parse(query), headers, body }, reply);
    }
}

/// Rust に切り替えた機能なら答える。まだなら None(Python へ)
pub fn answer(bridge: &Arc<Bridge>, via: Via, method: &str, path: &str, query: &str, headers: &[(String, String)], body: &[u8]) -> Option<Reply> {
    let facts = bridge.facts()?;
    let post = match method {
        "GET" => false,
        "POST" => true,
        "HEAD" if path.starts_with("/pena/") && !path.starts_with("/pena/static/") => false,
        _ => return None,
    };
    let path = percent_decode(path)?;
    let req = Req { bridge, via, post, path, facts, args: query::parse(query), headers, body };
    let route = TABLE.iter().find(|r| (r.path)(&req.path) && if post { r.post } else { r.get }.is_some() && (r.when)(&req))?;
    if !ours(&req.facts, route.part) {
        return None;
    }
    let started = Instant::now();
    logs::set_request(&request_mark());
    let handler = if post { route.post? } else { route.get? };
    let mut reply = guard(&req, route.guard).unwrap_or_else(|| run(handler, &req));
    if !post && reply.status == 200 && header_of(&reply, "content-type").starts_with("text/html") {
        reply.body = html::dress(&req, String::from_utf8_lossy(&reply.body).into_owned()).into_bytes();
    }
    finish(&req.path, &mut reply);
    trail(method, &req, query, &reply, started);
    logs::set_request("");
    Some(reply)
}

/// どの答えにも付ける見出し
fn finish(path: &str, reply: &mut Reply) {
    // 版の付いていないフォントなどは、使う前に確かめてもらう
    let keep: &[(&str, &str)] = if path.contains("/static/") || path.contains("/fonts/") { &[("Cache-Control", "no-cache")] } else {
        &[("Cache-Control", "no-store"), ("Pragma", "no-cache"), ("Expires", "0")]
    };
    for (k, v) in keep.iter().copied().chain([("X-Content-Type-Options", "nosniff"), ("X-Frame-Options", "SAMEORIGIN"), ("Referrer-Policy", "no-referrer"),
                   ("X-Answered-By", "rust")]) {
        reply.headers.push((k.into(), v.into()));
    }
}

fn header_of<'a>(reply: &'a Reply, name: &str) -> &'a str {
    reply.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
}

/// 思わぬ止まり方をしても、ほかの要求は動かし続ける。画面には理由の文を出す
fn run(handler: Handler, req: &Req) -> Reply {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(req))).unwrap_or_else(|why| {
        let why = why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        let facts = incident_facts(req);
        let title = format!("{} {} {}: {why}", facts["機能"].as_str().unwrap_or(""), if req.post { "POST" } else { "GET" }, req.path);
        let said = req.bridge.ask_owner("incident", &json!({"title": title, "facts": facts})).unwrap_or(Value::Null);
        let (id, message) = (&said["error_id"], said["message"].as_str().unwrap_or("処理中にエラーが起きました。"));
        json_reply(500, &json!({"ok": false, "reason": "internal_error", "message": message,
                                "error": {"code": "internal_error", "message": message}, "error_id": id}))
    })
}

/// エラーの記録に残す、要求の事実(どの画面から・何を・どの値で。元: `incidents.request_facts`。合言葉は書く側が隠す)
fn incident_facts(req: &Req) -> Value {
    let part = req.path.split('/').nth(1).unwrap_or("");
    let label = match part {
        "details" => "梱包明細",
        "pena" => "ペナラベル",
        "material" => "資材計算",
        _ => "統合画面",
    };
    let query = req.args.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let url = format!("{}?{query}", req.path);
    let screen = Some(req.header("x-tool-screen")).filter(|s| !s.is_empty()).unwrap_or(req.arg("screen"));
    let mut out = json!({"要求": format!("{} {}", if req.post { "POST" } else { "GET" }, incidents::mask_url(url.trim_end_matches('?'))),
                         "要求の印": logs::request(), "機能": label, "画面の名乗り": screen, "開いていた画面": incidents::mask_url(req.header("referer")),
                         "ブラウザ": req.header("user-agent").chars().take(200).collect::<String>()});
    let sent: Value = serde_json::from_slice(req.body).unwrap_or(Value::Null);
    if !sent.is_null() && sent != json!({}) && sent != "" {
        out["送られた値"] = sent;
    }
    if let Value::Object(o) = &mut out {
        o.retain(|_, v| v != "");
    }
    out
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
    if kind == Guard::Pena {
        let no = |reason: &str, message: &str| Some(json_reply(403, &json!({"ok": false, "reason": reason, "message": message})));
        return if !req.same_origin() {
            no("cross_origin", "別のページからは利用できません")
        } else if pena::needs_token(&req.path) && !req.token_ok() {
            no("bad_token", "この画面を開き直してください")
        } else {
            None
        };
    }
    if kind == Guard::Material {
        return material::guard(req);
    }
    if !req.same_origin() {
        log::warn("meisai.app", &format!("別オリジンからの要求を拒否: {site} {}", req.path));
        return Some(refuse(403, "cross_origin", "別のページからは利用できません"));
    }
    if !req.token_ok() {
        log::warn("meisai.app", &format!("トークン不一致で拒否: {}", req.path));
        return Some(refuse(401, "bad_token", "この画面は無効になりました。アプリを開き直してください"));
    }
    if kind == Guard::Paper {
        return None;
    }
    (!details_screen::holds(req)).then(|| screen_taken(req))
}

fn screen_taken(req: &Req) -> Reply {
    log::warn("meisai.app", &format!("画面を持っていない要求を拒否: {}", req.path));
    refuse(409, "screen_taken", "この画面はもう使われていません。同じアプリを2枚開いたときは、あとから引き継いだほうだけが使えます")
}

/// 要求を1行残す。断りは、画面に出した文も残す(Python の `_install_error_trail` と同じ行)
fn trail(method: &str, req: &Req, query: &str, reply: &Reply, started: Instant) {
    let full = format!("{}?{query}", req.path);
    let url = incidents::mask_url(full.trim_end_matches('?'));
    // 画面の名乗りは何度も来るので、細かいログのときだけ
    let quiet = req.path.contains("/api/screen/") || ["/api/health", "/api/alive", "/api/progress", "/api/client-log"].iter().any(|t| req.path.ends_with(t));
    let level = if quiet { log::Level::Debug } else { log::Level::Info };
    if req.path.starts_with("/pena/") {
        let level = if pena::is_quiet(&req.path) { log::Level::Debug } else { log::Level::Info };
        log::write("modules.packing_pena_label.server", level, &format!("127.0.0.1 \"{method} {url}\" {}", reply.status));
    } else {
        log::write(APP, level, &format!("\"{method} {url}\" {} {}ms", reply.status, started.elapsed().as_millis()));
    }
    if reply.status >= 400 {
        let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
        if ["error_id", "errorId"].iter().any(|k| body[*k].as_str().is_some_and(|id| !id.is_empty())) {
            return;                                   // エラーの記録に、もう書いてある
        }
        let shown = body["message"].as_str().filter(|m| !m.is_empty()).or(body["error"]["message"].as_str()).unwrap_or("");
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

/// 静的ファイルの版(`<版>-<中身の指紋8文字>`。Python の `security.static_version` と同じ)
pub fn static_url(req: &Req, name: &str) -> String {
    static_of("", "static", req.facts["versions"]["app"].as_str().unwrap_or(""), name)
}

/// `base` の入口の静的ファイル(`folder` は入れてあるフォルダ)
pub fn static_of(base: &str, folder: &str, version: &str, name: &str) -> String {
    type Kept = HashMap<PathBuf, (SystemTime, u64, String)>;
    static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);
    let path = config::app_root().join(folder).join(name);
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
    format!("{base}/static/{name}?v={version}{stamp}")
}

#[cfg(test)]
mod tests {

    #[test]
    fn 問い合わせの文字を分ける() {
        let got = coil_biz::query::parse("source=master&q=%E3%81%82+b&q=x&t=");
        assert_eq!(got[1], ("q".into(), "あ b".into()));
        assert_eq!(got.len(), 4);
    }
}
