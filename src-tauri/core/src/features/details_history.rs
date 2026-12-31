//! 明細の履歴と作業の記録(明2。元: `app/routes/history.py` `records.py`)。
//!
//! 共有の `梱包明細履歴.sqlite3` を書くのはここだけ。手元DB に「送れた」の印を付けるのは、手元DB の持ち主(明4)。

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, LazyLock};
use std::time::Duration;

use coil_biz::master_browse::Refusal;
use coil_biz::pyos::{resolve_dir, tidy};
use coil_biz::slip_history::{page, pending_count, Find, History, Place, Sent};
use coil_biz::user_settings::{Kind, UserSettings};
use coil_biz::{edit_history, log, markdown::escape, records, report};
use serde_json::{json, Map, Value};

use super::{details_master::shared_dir, details_work, html_reply, json_reply, refuse, text_of, Reply, Req};
use crate::bridge::Bridge;
use crate::config;

const NAME: &str = "meisai.app.routes.history";
static HISTORY: LazyLock<Arc<History>> = LazyLock::new(Arc::default);
/// 届かなかった分を送り直す間隔
const SEND_EVERY: Duration = Duration::from_secs(300);
/// 「いま送る」で待つ上限。その先は裏で続く
const SEND_WAIT: Duration = Duration::from_secs(15);

pub fn settings(facts: &Value) -> Map<String, Value> {
    UserSettings::new(facts["details"]["user_config"].as_str().unwrap_or("").into(), Kind::Details).load()
}

/// 履歴の置き場所。設定 history_dir → shared_dir → 既定
pub fn place(facts: &Value) -> Place {
    let (own, known) = (settings(facts), &facts["details"]);
    let fact = |k: &str| known[k].as_str().unwrap_or("");
    let chosen = |k: &str| own.get(k).and_then(Value::as_str).and_then(|t| resolve_dir(t, config::app_root()));
    Place {
        folder: chosen("history_dir").or_else(|| chosen("shared_dir")).unwrap_or_else(|| tidy(Path::new(fact("shared_dir")))),
        name: fact("history_db").into(),
        local: fact("db").into(),
        who: facts["who"].as_str().unwrap_or("").into(),
    }
}

// ------------------------------------------------------------------ 送る
fn mark(bridge: &Bridge) -> impl Fn(&[(String, i64)]) -> Result<(), String> + '_ {
    |rows| match bridge.facts().filter(|f| super::ours(f, "明4")) {
        Some(facts) => details_work::mark_sent(&facts, rows),
        None => bridge.ask_owner("details.history_sent", &json!({"rows": rows})).map(|_| ()),
    }
}

fn send_with(bridge: &Bridge, facts: &Value) -> Sent {
    HISTORY.send(&place(facts), &mark(bridge))
}

pub fn send_now(req: &Req) -> Sent {
    send_with(req.bridge, &req.facts)
}

/// 裏で送り続ける。最初の合図で始まり、合図ですぐ・届かなければ5分ごとに。戻り値が合図
pub fn start(bridge: &Arc<Bridge>) -> impl Fn() + Send + 'static {
    let (tx, rx) = mpsc::channel::<()>();
    let weak = Arc::downgrade(bridge);
    let started = std::thread::Builder::new().name("history-send".into()).spawn(move || {
        if rx.recv().is_err() {
            return;
        }
        loop {
            let Some(bridge) = weak.upgrade() else { return };
            if let Some(facts) = bridge.facts() {
                let run = std::panic::AssertUnwindSafe(|| send_with(&bridge, &facts));
                if std::panic::catch_unwind(run).is_err() {
                    log::error("meisai.slip_history", "明細の履歴の送りで思わぬ失敗(続けます)");
                }
            }
            drop(bridge);
            if rx.recv_timeout(SEND_EVERY) == Err(mpsc::RecvTimeoutError::Disconnected) {
                return;
            }
            while rx.try_recv().is_ok() {}      // たまった合図は1回にまとめる
        }
    });
    if let Err(e) = started {
        log::error("meisai.slip_history", &format!("履歴を送る裏の仕事を始められません: {e}"));
    }
    move || {
        let _ = tx.send(());
    }
}

/// 送り残しの数。あれば裏で送る
pub fn pending(req: &Req) -> i64 {
    let n = pending_count(&place(&req.facts)).unwrap_or(0);
    if n > 0 {
        req.bridge.kick("details.history");
    }
    n
}

/// マスタ管理で見る履歴の場所。無ければ作る
pub fn find(place: &Place) -> Result<PathBuf, Refusal> {
    match HISTORY.ensure_shared(place) {
        Ok(_) => Ok(place.path()),
        Err(e) if !e.said => Err(Refusal::plain(format!("共有の履歴を作れません: {}", e.message))),
        Err(_) if !place.folder.is_dir() => Err(Refusal::place(format!("共有フォルダに届きません: {}", place.folder.display()))),
        Err(e) => Err(Refusal::plain(e.message)),
    }
}

// ------------------------------------------------------------------ 画面の口
fn current(req: &Req) -> Map<String, Value> {
    let dir = req.bridge.ask_owner("details.export_dir", &json!({"look": true})).unwrap_or(Value::Null);
    HISTORY.status(&place(&req.facts), dir["folder"].as_str().unwrap_or(""), Duration::from_secs(3))
        .unwrap_or_else(|e| panic!("手元の履歴を読めません: {}", e.message))
}

pub fn status(req: &Req) -> Reply {
    json_reply(200, &Value::Object(current(req)))
}

pub fn send(req: &Req) -> Reply {
    let (tx, rx) = mpsc::channel();
    let (bridge, facts) = (req.bridge.clone(), req.facts.clone());
    std::thread::spawn(move || tx.send(send_with(&bridge, &facts)));
    let message = match rx.recv_timeout(SEND_WAIT) {
        Err(_) => "共有の応えを待っています。送り終わるまで裏で続けます。".into(),
        Ok(s) if s.busy => "いま裏で送っているところです。少し待ってから様子を見てください。".into(),
        Ok(s) if !s.error.is_empty() => format!("送れませんでした(あとで送り直します): {}", s.error),
        Ok(s) if s.sent > 0 => format!("{}枚送りました。", s.sent),
        Ok(_) => "送るものはありませんでした。".to_string(),
    };
    let mut body = current(req);
    body.insert("ok".into(), true.into());
    body.insert("message".into(), message.into());
    json_reply(200, &Value::Object(body))
}

fn wanted(req: &Req) -> Find {
    let body = req.json();
    let of = |k: &str| text_of(&body, k, "");
    Find { from: of("from"), to: of("to"), lot: of("lot"), fuban: of("fuban") }
}

pub fn search(req: &Req) -> Reply {
    match HISTORY.search(&place(&req.facts), &wanted(req), Duration::from_secs(5), &mark(req.bridge)) {
        Ok(found) => json_reply(200, &found),
        Err(e) if e.said => refuse(400, "history", &e.message),
        Err(e) => panic!("手元の履歴を読めません: {}", e.message),
    }
}

pub fn export(req: &Req) -> Reply {
    send_now(req);          // この PC の送り残しも入るように
    let folder = || {
        let out = req.bridge.ask_owner("details.export_dir", &json!({}))?;
        match out["error"].as_str() {
            Some(why) => Err(why.to_string()),
            None => Ok(PathBuf::from(out["folder"].as_str().unwrap_or(""))),
        }
    };
    match HISTORY.export(&place(&req.facts), &wanted(req), folder) {
        Ok(done) => json_reply(200, &done),
        Err(e) => refuse(400, "history", &e.message),
    }
}

pub fn test_mode(req: &Req) -> bool {
    settings(&req.facts).get("test_mode") == Some(&Value::Bool(true))
}

/// 履歴から明細票を作り直す(`?ids=…`)。読むだけ
pub fn sheets(req: &Req) -> Reply {
    let ids: Vec<String> = req.arg("ids").split(',').map(str::to_string).collect();
    let (sheets, source) = match HISTORY.load(&place(&req.facts), &ids, Duration::from_secs(5)) {
        Ok(found) => found,
        Err(e) => return html_reply(404, format!(
            "<!DOCTYPE html><html lang=\"ja\"><head><meta charset=\"utf-8\"><title>履歴の紙面</title></head><body>\
             <h1>紙面を作り直せませんでした</h1><p>{}</p></body></html>", escape(&e.message))),
    };
    let qa = req.bridge.ask_owner("details.qa", &json!({})).unwrap_or_else(|e| panic!("右上の文字を読めません: {e}"));
    let html = page(&sheets, qa["qa"].as_str().unwrap_or(""), source, report::test_mode_badge(test_mode(req)));
    log::info(NAME, &format!("履歴から紙面を作り直しました: {}枚({source})", sheets.len()));
    let _ = req.bridge.ask_owner("details.record", &json!({"kind": "履歴の紙面を開いた", "payload": {
        "slips": sheets.iter().map(|s| s.slip.name()).collect::<Vec<_>>(),
        "historyIds": sheets.iter().map(|s| s.id.clone()).collect::<Vec<_>>()}}));
    html_reply(200, html)
}

/// 作業の記録と、資材マスタの編集履歴。読むだけ
pub fn records(req: &Req) -> Reply {
    let known = &req.facts["details"];
    let items = records::recent(Path::new(known["records"].as_str().unwrap_or("")), chrono::Local::now().date_naive());
    let status = req.bridge.ask_owner("details.record_status", &json!({})).unwrap_or(Value::Null);
    let edits = edit_history::read(&shared_dir(req), known["master_db"].as_str().unwrap_or(""), records::LIMIT as i64);
    html_reply(200, records::page(&items, &status, &edits, test_mode(req)))
}
