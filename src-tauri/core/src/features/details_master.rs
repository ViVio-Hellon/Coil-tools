//! マスタを見る(明1。元: `app/routes/master.py`)。**見るだけ。** 梱包資材マスタを直すのは総合ツール。
//!
//! 梱包明細履歴(`source=history`)は、見る前に「無ければ作る・送り残しを送る」があるので、履歴の持ち主(明2)に入れてある。

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use coil_biz::master_browse::{export_csv, find_master, source_of, Ask, Browser, Refusal, EXCEL_MAX_ROWS, READ_WAIT};
use coil_biz::pyos::{resolve_dir, tidy};
use coil_biz::user_settings::{Kind, UserSettings};
use serde_json::Value;

use super::{details_history, json_reply, refuse, text_of, Reply, Req};
use crate::config;

static BROWSER: LazyLock<Browser> = LazyLock::new(Browser::default);

fn source_name(req: &Req) -> String {
    if req.post { text_of(&req.json(), "source", "") } else { req.arg("source").into() }
}

pub fn is_master(req: &Req) -> bool {
    source_name(req) != "history"
}

/// 設定画面の置き場所(この PC)。無ければ None
fn chosen(req: &Req, key: &str) -> Option<PathBuf> {
    let file = req.facts["details"]["user_config"].as_str().unwrap_or("");
    let settings = UserSettings::new(file.into(), Kind::Details).load();
    settings.get(key).and_then(Value::as_str).and_then(|t| resolve_dir(t, config::app_root()))
}

/// 梱包資材マスタのフォルダ
pub fn shared_dir(req: &Req) -> PathBuf {
    chosen(req, "shared_dir").unwrap_or_else(|| tidy(Path::new(req.facts["details"]["shared_dir"].as_str().unwrap_or(""))))
}

/// 見るファイルを探す(共有を見るので、待つ側で呼ぶ)
fn finder(req: &Req) -> impl FnOnce() -> Result<PathBuf, Refusal> + Send + 'static {
    let master = is_master(req).then(|| (shared_dir(req), req.facts["details"]["master_db"].as_str().unwrap_or("").to_string()));
    let history = details_history::place(&req.facts);
    move || match master {
        Some((folder, name)) => find_master(&folder, &name),
        None => details_history::find(&history),
    }
}

pub fn browse(req: &Req) -> Reply {
    let ask = Ask {
        table: req.arg("table").into(),
        query: req.arg("q").into(),
        sort: req.arg("sort").into(),
        descending: req.arg("sort_dir") == "desc",
    };
    let master = is_master(req);
    let folder = if master { shared_dir(req) } else { details_history::place(&req.facts).folder };
    let mut body = BROWSER.browse(source_of(&source_name(req)), &folder, ask, READ_WAIT, finder(req));
    if !master {
        // 共有に見えるのは送った分だけ。送り残しがあれば数を言って、裏で送る
        body["pending"] = details_history::pending(req).into();
    }
    json_reply(200, &body)
}

pub fn export(req: &Req) -> Reply {
    let body = req.json();
    let ask = Ask {
        table: text_of(&body, "table", ""),
        query: text_of(&body, "q", ""),
        sort: text_of(&body, "sort", ""),
        descending: text_of(&body, "sort_dir", "asc") == "desc",
    };
    if !is_master(req) {
        details_history::send_now(req);        // 書き出す前に送る(いま出した分も入るように)
    }
    let run = || -> Result<Value, Refusal> {
        let path = finder(req)()?;
        let out = req.bridge.ask_owner("details.export_dir", &serde_json::json!({})).map_err(Refusal::plain)?;
        if let Some(why) = out["error"].as_str() {
            return Err(Refusal::plain(why));
        }
        let folder = PathBuf::from(out["folder"].as_str().unwrap_or(""));
        export_csv(source_of(&source_name(req)), &path, &ask, &folder, EXCEL_MAX_ROWS)
    };
    match run() {
        Ok(mut done) => {
            done["ok"] = true.into();
            json_reply(200, &done)
        }
        Err(why) => refuse(400, "master", &why.message),
    }
}
