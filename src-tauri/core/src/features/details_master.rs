//! マスタを見る(明1。元: `app/routes/master.py`)。**見るだけ。** 梱包資材マスタを直すのは総合ツール。
//!
//! 梱包明細履歴のほうは、見る前に「無ければ作る・送り残しを送る」があるので、履歴の持ち主(明2)と一緒に切り替える。
//! それまで `source=history` は Python が答える。

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use coil_biz::master_browse::{export_csv, find_master, source_of, Ask, Browser, Refusal, EXCEL_MAX_ROWS, READ_WAIT};
use coil_biz::pyos::{resolve_dir, tidy};
use coil_biz::user_settings::{Kind, UserSettings};
use serde_json::Value;

use super::{json_reply, refuse, text_of, Reply, Req};
use crate::config;

static BROWSER: LazyLock<Browser> = LazyLock::new(Browser::default);

fn source_name(req: &Req) -> String {
    if req.post { text_of(&req.json(), "source", "") } else { req.arg("source").into() }
}

pub fn is_ours(req: &Req) -> bool {
    source_name(req) != "history"
}

/// 梱包資材マスタのフォルダ。設定画面の値(この PC)を優先する
fn shared_dir(req: &Req) -> PathBuf {
    let facts = &req.facts["details"];
    let settings = UserSettings::new(facts["user_config"].as_str().unwrap_or("").into(), Kind::Details).load();
    let chosen = settings.get("shared_dir").and_then(Value::as_str).and_then(|t| resolve_dir(t, config::app_root()));
    chosen.unwrap_or_else(|| tidy(Path::new(facts["shared_dir"].as_str().unwrap_or(""))))
}

fn master_name(req: &Req) -> String {
    req.facts["details"]["master_db"].as_str().unwrap_or("").to_string()
}

pub fn browse(req: &Req) -> Reply {
    let ask = Ask {
        table: req.arg("table").into(),
        query: req.arg("q").into(),
        sort: req.arg("sort").into(),
        descending: req.arg("sort_dir") == "desc",
    };
    let (folder, name) = (shared_dir(req), master_name(req));
    let place = folder.clone();
    json_reply(200, &BROWSER.browse(source_of(&source_name(req)), &folder, ask, READ_WAIT, move || find_master(&place, &name)))
}

pub fn export(req: &Req) -> Reply {
    let body = req.json();
    let ask = Ask {
        table: text_of(&body, "table", ""),
        query: text_of(&body, "q", ""),
        sort: text_of(&body, "sort", ""),
        descending: text_of(&body, "sort_dir", "asc") == "desc",
    };
    let run = || -> Result<Value, Refusal> {
        let path = find_master(&shared_dir(req), &master_name(req))?;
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
