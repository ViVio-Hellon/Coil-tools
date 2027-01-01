//! ペナラベルの画面とボタンの口(ペ3・ペ4。元: `modules/packing_pena_label/server.py`)。
//!
//! 画面と計算は `coil_biz::pena`。ここは受け渡しだけ。状態DB・この端末の設定・配布設定に書くのは、ここだけになる。
//! まだ Python に聞くのは、ログの場所・配布用フォルダを作ること・止めること

use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use coil_biz::log;
use coil_biz::pena::coil_outer::{Results, KEEP};
use coil_biz::pena::config::Place;
use coil_biz::pena::pages::{Outside, Pages, Pena, Site};
use coil_biz::pena::{html_escape, master_admin};
use coil_biz::pynum::{digit, strip};
use serde_json::{json, Map, Value};

use super::{details_import, details_settings, html_reply, json_reply, material, ours, shell, Reply, Req};
use crate::bridge::Bridge;

const LOG: &str = "modules.packing_pena_label.server";
/// 本文の上限(入力画面しかないので小さくてよい)
const MAX_BODY: usize = 1024 * 1024;
/// 合言葉の要らない口(まだ知らない相手が叩く・`sendBeacon` は見出しを付けられない)
const OPEN: [&str; 5] = ["health", "screen/claim", "screen/ping", "screen/release", "screen/state"];
/// 数秒ごとに来るので、細かいログのときだけ残す
const QUIET: [&str; 4] = ["health", "screen/ping", "screen/state", "progress"];

fn api_name(path: &str) -> Option<&str> {
    path.strip_prefix("/pena/api/").map(|p| p.trim_end_matches('/'))
}
pub fn is_page(path: &str) -> bool {
    path.starts_with("/pena/") && api_name(path).is_none()
}
pub fn is_api(path: &str) -> bool {
    api_name(path).is_some()
}
pub fn needs_token(path: &str) -> bool {
    api_name(path).is_none_or(|p| !OPEN.contains(&p))
}
pub fn is_quiet(path: &str) -> bool {
    api_name(path).is_some_and(|p| QUIET.contains(&p))
}

// ------------------------------------------------------------------ 動いているもの
static HELD: Mutex<Option<Arc<Pena>>> = Mutex::new(None);

struct Owner(Weak<Bridge>);

impl Owner {
    fn ask(&self, name: &str, body: &Value) -> Result<Value, String> {
        self.0.upgrade().ok_or("止まるところです")?.ask_owner(name, body)
    }
}
impl Outside for Owner {
    fn password_ok(&self, given: &str) -> bool {
        self.0.upgrade().is_some_and(|b| b.facts().is_some_and(|facts| password_ok(&b, &facts, given)))
    }
    fn log_places(&self) -> Result<[Value; 2], String> {
        let mut said = self.ask("details.places", &json!({}))?;
        Ok(["log", "log_dist"].map(|k| said[k].take()))
    }
    fn build_folder(&self, body: &Map<String, Value>) -> Result<Value, String> {
        let of = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
        self.ask("pena.dist_build", &json!({"out": of("out"), "withSettings": body.get("withSettings").unwrap_or(&json!(true)), "force": of("force"), "zip": of("zip")}))
    }
    fn stop(&self) -> bool {
        if self.0.upgrade().and_then(|b| b.facts()).is_some_and(|f| shell::here(&f)) {
            log::info(LOG, "停止要求を受け付けました。サーバーを停止します。");
            shell::stop_from_module();
            return true;
        }
        self.ask("pena.stop", &json!({})).is_ok_and(|v| v["ok"] == true)
    }
}

pub fn password_ok(bridge: &Arc<Bridge>, facts: &Value, given: &str) -> bool {
    if ours(facts, "明5") {
        return details_settings::details(bridge, facts).verify(given);
    }
    matches!(bridge.ask_owner("pena.password", &json!({"password": given})), Ok(v) if v["ok"] == true)
}

fn open(bridge: &Arc<Bridge>, facts: &Value) -> Result<Pena, String> {
    let known = &facts["pena"];
    let of = |k: &str| known[k].as_str().unwrap_or("").to_string();
    let place = Place {
        root: of("root").into(), app_root: of("app_root").into(), local: of("local").into(), app_name: of("app_name"), version: of("version"), build: of("build"),
        code_stamp: of("code_stamp"), app_version: facts["versions"]["app"].as_str().unwrap_or("").into(), pc: of("pc"), user: of("user"), node: of("node"),
        distribution: of("distribution").into(), distribution_shown: of("distribution_shown"), default_out: of("default_out"), port: known["port"].as_i64().unwrap_or(0), log_dir: of("log_dir"),
    };
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let site = Site {
        base: "/pena".into(), token: bridge.token().into(), started: chrono::Local::now(), pid: std::process::id(),
        about: known["about"].as_array().into_iter().flatten().map(|r| [0, 1, 2].map(|i| text(&r[i]))).collect(),
        // 窓の通し試験だけが立てる印(WebDriver は、本物の印刷の画面を押せない)
        autoprint: std::env::var("COIL_PACKING_TOOLS_E2E_NO_AUTOPRINT").as_deref() != Ok("1"),
    };
    let owner = Arc::downgrade(bridge);
    let lots = move || {
        let bridge = owner.upgrade().ok_or("止まるところです")?;
        let facts = bridge.facts().ok_or("起動しています")?;
        let (first, second) = if ours(&facts, "資4") { material::results(&bridge, &facts) } else {
            let said = bridge.ask_owner("pena.results", &json!({}))?;
            let place = |v: &Value| (text(&v[0]).into(), text(&v[1]));
            (place(&said["first"]), said["second"].is_array().then(|| place(&said["second"])))
        };
        Ok((details_import::sources(&facts), Results { first, second, keep: KEEP }))
    };
    Pena::open(place, site, Box::new(Owner(Arc::downgrade(bridge))), Box::new(lots))
}

/// 1つだけ開く(状態DB・画面の持ち主を2つにしない)
fn pena(bridge: &Arc<Bridge>, facts: &Value) -> Result<Arc<Pena>, String> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = held.as_ref() {
        return Ok(p.clone());
    }
    let new = Arc::new(open(bridge, facts)?);
    *held = Some(new.clone());
    Ok(new)
}

/// 起動のとき: 配布設定を読み、編集履歴の仕掛けを入れ、資材マスタを一度読んでおく。終わったら Python に知らせる
pub fn boot(bridge: &Weak<Bridge>) {
    let bridge = bridge.clone();
    std::thread::spawn(move || {
        let Some(bridge) = bridge.upgrade() else { return };
        let opened = bridge.facts().ok_or("起動しています".to_string()).and_then(|facts| pena(&bridge, &facts));
        match opened {
            Ok(p) => {
                let path = p.wf.db_path();
                if master_admin::why_not(&path).is_empty() {
                    master_admin::install_triggers(&path, &p.wf.cfg().place.pc);
                }
                let read = p.wf.materials().load(false);
                if let Err(why) = read {
                    log::warn(LOG, &format!("資材マスタの初回読込に失敗しました: {why}"));
                }
            }
            Err(why) => log::warn(LOG, &format!("ペナラベルの準備ができませんでした: {why}")),
        }
        let _ = bridge.ask_owner("done", &json!({"what": "pena.boot"}));
    });
}

// ------------------------------------------------------------------ 受け渡し
/// POST の本文。種類の見出しは見ない。空なら {}
pub fn body_of(req: &Req) -> Result<Map<String, Value>, Reply> {
    let no = |status, message: &str| Err(json_reply(status, &json!({"ok": false, "message": message})));
    if !req.post || req.body.is_empty() {
        return Ok(Map::new());
    }
    if req.body.len() > MAX_BODY {
        return no(413, "リクエストが大きすぎます");
    }
    match serde_json::from_slice(req.body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => no(400, "リクエスト形式が不正です"),
        Err(_) => no(400, "リクエストを解釈できません"),
    }
}
/// エラーの記録を作って、番号を返す
fn incident(req: &Req, why: &str) -> String {
    let title = format!("{} {}", if req.post { "POST" } else { "GET" }, req.path.trim_start_matches("/pena"));
    let kind = if why.starts_with("invalid literal") { "ValueError: " } else { "" };      // 一覧に出る文を Python と同じに
    let said = req.bridge.ask_owner("pena.incident", &json!({"path": title, "why": format!("{kind}{why}"), "facts": super::incident_facts(req)})).unwrap_or(Value::Null);
    said["error_id"].as_str().unwrap_or("").into()
}
pub fn failed(req: &Req, why: &str) -> Reply {
    let id = incident(req, why);
    json_reply(500, &json!({"ok": false, "level": "error", "errorId": id, "message": format!("処理に失敗しました: {why}(エラー番号 {id})")}))
}

pub fn api(req: &Req) -> Reply {
    let body = match body_of(req) {
        Ok(b) => b,
        Err(no) => return no,
    };
    if api_name(&req.path) == Some("shutdown") {
        if let Some(no) = stop_refused(req, &body) {
            return no;
        }
    }
    match pena(req.bridge, &req.facts).and_then(|p| p.api(api_name(&req.path).unwrap_or(""), &body)) {
        Ok((status, body)) => json_reply(status, &body),
        Err(why) => failed(req, &why),
    }
}

/// 止める前の関門(処理中 → 開いている画面に確かめる)。どの機能の停止口も同じ
fn stop_refused(req: &Req, body: &Map<String, Value>) -> Option<Reply> {
    if shell::here(&req.facts) {
        return shell::gate(req, body);
    }
    let said = req.bridge.ask_owner("shell.refusal", &json!({"body": body, "path": req.path})).unwrap_or_default();
    said["status"].as_u64().map(|status| json_reply(status as u16, &said["body"]))
}

/// 口でない道への POST
pub fn post_elsewhere(req: &Req) -> Reply {
    body_of(req).map_or_else(|no| no, |_| json_reply(404, &json!({"ok": false, "message": "不明なエンドポイントです"})))
}

fn error_page(status: u16, message: &str) -> Reply {
    html_reply(status, format!(
        "<!doctype html><meta charset='utf-8'><title>エラー</title><body style=\"font-family:Meiryo,sans-serif;padding:24px\"><h1>{status}</h1><p>{}</p>\
         <p><a href='/pena/'>メイン画面へ戻る</a> / <a href='/pena/diag'>診断</a></p>", html_escape(message)))
}

fn font(root: &Path, name: &str) -> Reply {
    let known = name.to_lowercase();
    let plain = (known.ends_with(".ttf") || known.ends_with(".otf")) && !name.contains(['/', '\\']);
    match plain.then(|| std::fs::read(root.join("assets").join("fonts").join(name))) {
        Some(Ok(body)) => Reply { status: 200, headers: vec![("Content-Type".into(), "font/ttf".into())], body },
        _ => error_page(404, "フォントが見つかりません。"),
    }
}

pub fn page(req: &Req) -> Reply {
    let path = req.path.trim_start_matches("/pena/").trim_end_matches('/');
    if path == "favicon.ico" {
        return Reply { status: 204, headers: vec![("Content-Type".into(), "image/x-icon".into())], body: vec![] };
    }
    if path.starts_with("static/") {
        return error_page(404, "ファイルが見つかりません。");
    }
    let done = pena(req.bridge, &req.facts).and_then(|p| {
        if let Some(name) = path.strip_prefix("fonts/") {
            return Ok(font(&p.wf.cfg().place.root, name));
        }
        // 起動ページの中にタブとして差し込むときは、中身だけ返す
        let pages = Pages { p: &p, pane: req.arg("pane") == "1" };
        let number = |t: &str| -> Option<i64> {
            (!t.is_empty()).then(|| t.chars().try_fold(0i64, |n, c| Some(n.saturating_mul(10).saturating_add(digit(c)?.into()))))?
        };
        let obs = || -> Vec<i64> {
            let master = p.wf.master();
            req.arg("ob").split(',').filter_map(|t| number(strip(t))).filter(|n| master.get(*n).is_some()).collect()
        };
        let html = match path {
            "" => pages.index(),
            "tare" => pages.tare(false),
            "tare/print" => pages.tare(true),
            "list" => pages.list_page(false),
            "list/print" => pages.list_page(true),
            "breakdown" => pages.breakdown(number(req.arg("coil"))),
            "labels" => pages.labels(&obs(), false),
            "labels/print" | "labels/sheet" => {
                let (obs, print) = (obs(), path == "labels/print");
                if obs.is_empty() {
                    return Ok(error_page(400, if print { "印刷対象が指定されていません。" } else { "対象が指定されていません。" }));
                }
                if print { pages.label_print(&obs, req.arg("guides") == "1") } else { pages.labels(&obs, true) }
            }
            "labels/calibration" => pages.label_calibration(),
            "all-size" => pages.all_size(),
            "all-size/print" => pages.all_size_print(req.arg("combo")),
            "settings" => pages.settings(),
            "diag" => pages.diag(),
            "print-log" => pages.print_log(),
            _ => return Ok(error_page(404, "ページが見つかりません。")),
        }?;
        Ok(html_reply(200, html))
    });
    done.unwrap_or_else(|why| {
        let id = incident(req, &why);
        error_page(500, &format!("画面の生成に失敗しました: {why}(エラー番号 {id})"))
    })
}
