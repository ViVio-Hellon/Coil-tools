//! 画面から直には呼べない頼みの答え(ログのファイル・エラーの記録・置き場所の一覧・配布用フォルダ)。
//! 各機能は `Bridge::ask_owner` で頼む。ログのファイルを書くのは、ここだけ

use std::sync::Arc;

use chrono::Local;
use coil_biz::incidents::{self, Report};
use coil_biz::log_distribution::Distribution;
use coil_biz::logs::Place;
use coil_biz::pyos::{make_dirs, resolve_dir};
use coil_biz::storage_places::place;
use coil_biz::{admin_password, local_settings as ls};
use serde_json::{json, Value};

use crate::bridge::Bridge;
use crate::{config, dist_folder, features};

/// 共有に管理者パスワードを置いていないときの既定(塩を付けて撹拌した値。元の値はどこにも書かない)
const DEFAULT_PASSWORD: &str = "pbkdf2$200000$fNlcEPfBtPGs71GYwfKIXw==$W4a11gzepCyk4FRDEVprLlEs9kY986Lq1AbJFJrrDnA=";

pub fn log_place(facts: &Value) -> Place {
    let f = &facts["shell"]["log"];
    let text = |k: &str| f[k].as_str().unwrap_or("").to_string();
    Place { app_root: text("app_root").into(), local_logs: text("local_logs").into(), settings: facts["settings"].as_str().unwrap_or("").into(),
            env_dir: text("env_dir"), pc_name: text("pc_name"), tool_id: text("tool_id") }
}
pub fn log_distribution(facts: &Value) -> Distribution {
    let f = &facts["shell"]["log"];
    let text = |k: &str| f[k].as_str().unwrap_or("").to_string();
    Distribution { dir: text("dist_dir").into(), app_root: text("app_root").into(), settings: facts["settings"].as_str().unwrap_or("").into(),
                   tool_id: text("tool_id"), node: text("node") }
}

fn is_default_password(given: &str) -> bool {
    match config::env_text("PACKING_DETAILS_ADMIN_PASSWORD") {
        Some(own) => own == given,
        None => admin_password::matches(given, DEFAULT_PASSWORD),
    }
}

/// エラーの記録に添える、この端末と版
fn environment(b: &Bridge, facts: &Value) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, String::from);
    let versions = facts["versions"].as_object().into_iter().flatten().map(|(k, v)| format!("{k} {}", text(v))).collect::<Vec<_>>().join(" / ");
    let log = b.logs().map_or(String::new(), |l| l.dir().display().to_string());
    [("PC", text(&facts["shell"]["log"]["pc_name"])), ("Windows の利用者", text(&facts["shell"]["login"])), ("OS", crate::places::os_name()),
     ("ログの置き場所", log), ("版", versions), ("起動してから", format!("{} 秒", b.uptime().round() as i64)), ("ポート", text(&facts["pena"]["port"]))]
        .into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}
fn incident(b: &Bridge, facts: &Value, kind: &str, title: &str, shown: &str, about: &Value, key: &str) -> String {
    let id = incidents::new_id(Local::now());
    let title: String = title.chars().take(300).collect();
    let report = Report { kind, title: &title, shown: &shown.replace("{id}", &id), cause: None, facts: about.as_object().cloned().unwrap_or_default() };
    b.incidents().map_or(id.clone(), |i| i.record(&report, &id, key, &environment(b, facts)))
}

fn log_state(b: &Bridge, facts: &Value, apply: bool) -> Result<Value, String> {
    let logs = b.logs().ok_or("ログをまだ開いていません")?;
    if apply {
        logs.apply_settings();
    }
    let own = ls::load(&logs.place.settings);
    let (dir, text) = (logs.dir().display().to_string(), |k: &str| facts["shell"]["log"][k].clone());
    Ok(json!({
        "dir": dir, "default_dir": logs.place.default_dir().display().to_string(), "configured": own.get(ls::KEY_LOG_DIR).and_then(Value::as_str).unwrap_or(""), "problem": logs.problem(),
        "env_override": text("env_dir"), "pc_name": text("pc_name"), "tool_name": facts["display_name"], "tool_id": text("tool_id"),
        "today_file": logs.path_for(Local::now().date_naive()).display().to_string(),
        "keep_days": ls::log_keep_days(&own), "keep_days_default": ls::LOG_KEEP_DAYS_DEFAULT, "keep_days_min": ls::LOG_KEEP_DAYS_MIN,
        "keep_days_max": ls::LOG_KEEP_DAYS_MAX, "real_dir": dir,
    }))
}

/// 梱包明細の CSV の出力先。設定 export_dir → 既定(既定を使うときだけ、前の置き場所から写す)
fn export_dir(b: &Arc<Bridge>, facts: &Value, make: bool) -> Value {
    let chosen = features::details_settings::details(b, facts).text("export_dir");
    let folder = match resolve_dir(&chosen, config::app_root()) {
        Some(dir) => dir,
        None => {
            let dir = std::path::PathBuf::from(facts["details"]["export_dir"].as_str().unwrap_or(""));
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| coil_biz::startup::carry_exports(&config::app_root().join("export").join("packing_details"), &dir));
            dir
        }
    };
    if make {
        if let Err(e) = make_dirs(&folder) {
            return json!({"error": format!("書き出し先のフォルダを作れません: {} ({e})", folder.display())});
        }
    }
    json!({"folder": folder.display().to_string()})
}

/// 「データの置き場所」の表に出す、3機能に共通の行
fn places(b: &Arc<Bridge>, facts: &Value) -> Result<Value, String> {
    let logs = b.logs().ok_or("ログをまだ開いていません")?;
    let (dir, problem) = (logs.dir().display().to_string(), logs.problem());
    let set = !ls::load(&logs.place.settings).get(ls::KEY_LOG_DIR).and_then(Value::as_str).unwrap_or("").is_empty();
    let note = if !problem.is_empty() { problem } else if set {
        "出力先を設定しています（その下のツールIDのフォルダに、PC名入りの名前で書きます）".into()
    } else { String::new() };
    let dist = log_distribution(facts);
    let file = dist.dir.join(coil_biz::log_distribution::SETTINGS_NAME);
    let missing = if file.exists() { "" } else { "まだありません（書き出すと作ります）" };
    Ok(json!({
        "export_dir": export_dir(b, facts, false)["folder"], "log_dir": dir,
        "log": place("ログ", &dir, "動いた記録とエラーの記録（3機能共通。なぜなぜ分析に使う）。出力先・残す日数は上の帯の「ログ」で変えられます", &note),
        "log_dist": place("配布設定（共通）", file.display(), &format!("上の帯の「ログ」→「出力先の設定」で書き出した値（{}）。3機能共通",
                                                             coil_biz::log_distribution::labels().collect::<Vec<_>>().join("・")), missing),
    }))
}

pub fn answer(b: &Arc<Bridge>, name: &str, body: &Value) -> Result<Value, String> {
    let facts = b.facts().ok_or("起動しています")?;
    let text = |k: &str| body[k].as_str().unwrap_or("").to_string();
    Ok(match name {
        "done" => {
            b.mark_done(&text("what"));
            json!({})
        }
        "details.boot_import_done" => {
            b.mark_done("details.boot_import");
            json!({})
        }
        "incident" => {
            const SAID: &str = "処理中にエラーが起きました(エラー番号 {id})。同じ操作をもう一度してもだめなときは、この番号を伝えてください(上の帯の「ログ」で中身を見られます)。";
            let id = incident(b, &facts, "server", &text("title"), SAID, &body["facts"], "");
            json!({"message": SAID.replace("{id}", &id), "error_id": id})
        }
        "incident.screen" => json!({"error_id": incident(b, &facts, "screen", &text("title"), "画面でエラーが起きました(記録しました)", &body["facts"], &text("key"))}),
        "pena.incident" => {
            const SAID: &str = "処理に失敗しました(エラー番号 {id})";
            let id = incident(b, &facts, "server", &format!("ペナラベル {}: {}", text("path"), text("why")), SAID, &body["facts"], "");
            json!({"message": SAID.replace("{id}", &id), "error_id": id})
        }
        "log.status" => log_state(b, &facts, false)?,
        "log.apply" => log_state(b, &facts, true)?,
        "details.export_dir" => export_dir(b, &facts, body["look"] != true),
        "details.places" => places(b, &facts)?,
        "details.default_password" => json!({"ok": is_default_password(&text("password"))}),
        "details.forget_located" => json!({}),
        "pena.dist_build" => dist_folder::reply(&facts, body),
        other => return Err(format!("知らない頼みです: {other}")),
    })
}
