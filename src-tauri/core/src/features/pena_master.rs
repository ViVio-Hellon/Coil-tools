//! ペナラベルのマスタ管理の口(ペ1。元: `app/routes/api.py` の `/api/master/*`)。
//!
//! 画面の使用権・設定(資材マスタの場所)・計算は、まだ Python が持ち主なので聞く・知らせる(`pena.*`)。

use std::sync::{Arc, Weak};

use coil_biz::pena::master_admin::{self as admin, Fail, Who};
use coil_biz::pena::size_extra::py_int;
use coil_biz::pena::{to_value, truthy};
use coil_biz::{log, pyjson};
use serde_json::{json, Map, Value};

use super::{details_settings, json_reply, ours, Reply, Req};
use crate::bridge::Bridge;

const ROOT: &str = "/pena/api/master/";
/// 本文の上限(元: `server.py` の MAX_BODY)
const MAX_BODY: usize = 1024 * 1024;

fn tail(path: &str) -> &str {
    path.trim_end_matches('/').strip_prefix(ROOT).unwrap_or("")
}
pub fn is_path(path: &str) -> bool {
    ["tables", "rows", "save", "delete"].contains(&tail(path))
}

/// 起動のとき、資材マスタに編集履歴の仕掛けを入れる(共有が遅くても起動を待たせない)
pub fn start(bridge: &Weak<Bridge>) {
    let bridge = bridge.clone();
    std::thread::spawn(move || {
        let Some(bridge) = bridge.upgrade() else { return };
        match context(&bridge, "") {
            Ok(now) => admin::install_triggers(&now.path, &now.who.pc),
            Err(why) => log::warn("modules.packing_pena_label.server", &format!("編集履歴の仕掛けを入れられませんでした: {why}")),
        }
    });
}

struct Now {
    path: String,
    who: Who,
    /// この画面が書いてよいか(名乗らない相手は画面ではないので、よい)
    active: bool,
}
fn context(bridge: &Arc<Bridge>, screen: &str) -> Result<Now, String> {
    let said = bridge.ask_owner("pena.context", &json!({"screen": screen}))?;
    let who = |k: &str| said["who"][k].as_str().unwrap_or("").to_string();
    Ok(Now {
        path: said["db_path"].as_str().unwrap_or("").into(),
        who: Who { pc: who("pc"), line: who("line"), user: who("user"), mode: who("mode") },
        active: said["active"] == true,
    })
}

/// `str(body.get(名前) or 既定)`
fn text(body: &Map<String, Value>, name: &str, default: &str) -> String {
    body.get(name).filter(|v| truthy(v)).map_or(default.into(), pyjson::py_str)
}

/// POST の本文。種類の見出しは見ない。空なら {}
fn body_of(req: &Req) -> Result<Map<String, Value>, Reply> {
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

fn password_ok(req: &Req, given: &str) -> bool {
    if ours(&req.facts, "明5") {
        return details_settings::details(req.bridge, &req.facts).verify(given);
    }
    matches!(req.bridge.ask_owner("pena.password", &json!({"password": given})), Ok(v) if v["ok"] == true)
}

fn refused(kind: &str, message: &str) -> Reply {
    json_reply(admin::status(kind), &json!({"ok": false, "level": "warn", "refuse": kind, "message": message}))
}
fn failed(req: &Req, why: &str) -> Reply {
    let said = req.bridge.ask_owner("pena.incident", &json!({"path": format!("POST {}", req.path), "why": why})).unwrap_or(Value::Null);
    let id = said["error_id"].as_str().unwrap_or("");
    json_reply(500, &json!({"ok": false, "level": "error", "errorId": id, "message": format!("処理に失敗しました: {why}(エラー番号 {id})")}))
}

pub fn answer(req: &Req) -> Reply {
    let body = match body_of(req) {
        Ok(b) => b,
        Err(no) => return no,
    };
    let what = tail(&req.path);
    let writes = matches!(what, "save" | "delete");
    let now = match context(req.bridge, &text(&body, "screenId", "")) {
        Ok(n) => n,
        Err(why) => return failed(req, &why),
    };
    if writes && !now.active {
        return json_reply(409, &json!({
            "ok": false, "level": "error", "screenTaken": true,
            "message": "この画面は使用中ではありません。\n別の画面で操作されています。この画面を使うには読み込み直してください。",
        }));
    }
    let table = text(&body, "table", "");
    let done = match what {
        "tables" => {
            let why = admin::why_not(&now.path);
            Ok(json!({"ok": true, "tables": admin::tables(&now.path), "editable": why.is_empty(), "whyNot": why, "sourcePath": now.path}))
        }
        "rows" => admin::page(&now.path, &table, &text(&body, "keyword", ""), &text(&body, "sort", ""), &text(&body, "sortDir", "asc")).map(|mut page| {
            page.insert("ok".into(), true.into());
            page.into()
        }),
        _ => match write(req, &now, &body, &table, what == "save") {
            Ok(done) => done,
            Err(no) => return no,
        },
    };
    match done {
        Ok(body) => json_reply(200, &body),
        Err(Fail::Refused(kind, message)) => refused(kind, &message),
        Err(Fail::Broken(why)) => failed(req, &why),
    }
}

/// 直す・消す。全員の計算と印刷に響くので、合言葉が要る
fn write(req: &Req, now: &Now, body: &Map<String, Value>, table: &str, save: bool) -> Result<Result<Value, Fail>, Reply> {
    if !password_ok(req, &text(body, "password", "")) {
        return Err(json_reply(403, &json!({"ok": false, "level": "warn", "needPassword": true, "refuse": admin::NOT_ALLOWED,
                                           "message": "マスタの書き換えには合言葉が要ります。"})));
    }
    let given = body.get("rowId").unwrap_or(&Value::Null);
    let new = save && (given.is_null() || given == "" || given == "new");
    let id = if given.is_array() || given.is_object() { None } else { py_int(&to_value(given)) };
    if id.is_none() && !new {
        return Err(refused(admin::BAD_VALUE, "行の指定が不正です"));
    }
    let mut done = if save {
        admin::save_row(&now.path, table, id.filter(|_| !new), body.get("values").unwrap_or(&Value::Null), &now.who)
    } else {
        admin::delete_row(&now.path, table, id.unwrap_or(0), &now.who)
    };
    if let Ok(body) = &mut done {
        if let Err(why) = req.bridge.ask_owner("pena.master_changed", &json!({})) {
            log::warn("modules.packing_pena_label.server", &format!("直したマスタを読み直せませんでした: {why}"));
        }
        body["level"] = "info".into();
    }
    Ok(done)
}
