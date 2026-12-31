//! ペナラベルのマスタ管理の口(ペ1。元: `app/routes/api.py` の `/api/master/*`)。
//!
//! 画面の使用権・設定(資材マスタの場所)・計算は、Python に戻してあるときだけここを通り、聞く・知らせる(`pena.*`)。全部 Rust が持つときは `pena`。

use std::sync::{Arc, Weak};

use coil_biz::log;
use coil_biz::pena::api::{master, screen_taken, MasterCall};
use coil_biz::pena::master_admin::{self as admin, Who};
use coil_biz::pena::truthy;
use coil_biz::pyjson::py_str;
use serde_json::json;

use super::{json_reply, pena, Reply, Req};
use crate::bridge::Bridge;

const ROOT: &str = "/pena/api/master/";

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

pub fn answer(req: &Req) -> Reply {
    let body = match pena::body_of(req) {
        Ok(b) => b,
        Err(no) => return no,
    };
    let what = tail(&req.path);
    let screen = body.get("screenId").filter(|v| truthy(v)).map_or(String::new(), py_str);
    let now = match context(req.bridge, &screen) {
        Ok(n) => n,
        Err(why) => return pena::failed(req, &why),
    };
    if matches!(what, "save" | "delete") && !now.active {
        return json_reply(409, &screen_taken());
    }
    let done = master(what, &body, &MasterCall {
        path: &now.path, who: &now.who, password_ok: &|given| pena::password_ok(req.bridge, &req.facts, given),
        changed: &|| {
            if let Err(why) = req.bridge.ask_owner("pena.master_changed", &json!({})) {
                log::warn("modules.packing_pena_label.server", &format!("直したマスタを読み直せませんでした: {why}"));
            }
        },
    });
    match done {
        Ok((status, body)) => json_reply(status, &body),
        Err(why) => pena::failed(req, &why),
    }
}
