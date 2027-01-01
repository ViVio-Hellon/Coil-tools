//! 「ログ」の画面(土4 のつなぎ。元: `app.py` の `_log_routes`)。
//!
//! ログのファイルとエラーの記録を**書く**のは、まだ Python(撤1 まで)。書いている場所は聞き、切り替えは頼む。
//! 設定(`settings.json`)を書くのは、ここだけになる

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use coil_biz::incidents::{mask_url, Incidents};
use coil_biz::local_settings::{self as ls, LOG_KEEP_DAYS_DEFAULT, LOG_KEEP_DAYS_MAX, LOG_KEEP_DAYS_MIN};
use coil_biz::log_distribution::Distribution;
use coil_biz::logs::{self, Logs, Place};
use coil_biz::pynum::strip;
use coil_biz::{log, pyjson};
use minijinja::context;
use serde_json::{json, Map, Value};

use super::super::{html_reply, json_reply, pena, refuse, text_of, Reply, Req};
use super::pages::{environment, url_for};
use super::APP;

const CLIENT_PER_MIN: usize = 60;
const CLIENT_MAX_BYTES: usize = 16 * 1024;

fn token(req: &Req) -> Option<Reply> {
    (!req.token_ok()).then(|| refuse(403, "bad_token", "この画面を開き直してください"))
}
fn place(req: &Req) -> Place {
    let f = &req.facts["shell"]["log"];
    let text = |k: &str| f[k].as_str().unwrap_or("").to_string();
    Place { app_root: text("app_root").into(), local_logs: text("local_logs").into(), settings: req.fact("settings").into(), env_dir: text("env_dir"), pc_name: text("pc_name"), tool_id: text("tool_id") }
}
fn distribution(req: &Req) -> Distribution {
    let f = &req.facts["shell"]["log"];
    let text = |k: &str| f[k].as_str().unwrap_or("").to_string();
    Distribution { dir: text("dist_dir").into(), app_root: text("app_root").into(), settings: req.fact("settings").into(), tool_id: text("tool_id"), node: text("node") }
}
/// いまのログの様子。`apply` なら、設定を読み直して書く場所を切り替えてもらう
fn status(req: &Req, apply: bool) -> Map<String, Value> {
    match req.bridge.ask_owner(if apply { "log.apply" } else { "log.status" }, &json!({})) {
        Ok(Value::Object(o)) => o,
        other => panic!("ログの様子を聞けません: {}", other.err().unwrap_or_default()),
    }
}
/// いま書いている場所を読む
fn current(req: &Req) -> Arc<Logs> {
    let dir = PathBuf::from(status(req, false)["real_dir"].as_str().unwrap_or(""));
    Arc::new(Logs::at(place(req), dir))
}
fn said(mut o: Map<String, Value>) -> Value {
    o.remove("real_dir");
    o.insert("ok".into(), json!(true));
    Value::Object(o)
}

pub fn page(req: &Req) -> Reply {
    let body = environment().get_template("log.html").and_then(|t| t.render(context! {
        url_for => url_for(req, &["css/log.css", "js/log.js", "js/error_report.js"]), display_name => req.fact("display_name"), token => req.bridge.token(),
        embed => req.arg("embed") == "1", settings_file => req.fact("settings"),
    }));
    html_reply(200, body.unwrap_or_else(|e| panic!("画面を作れません: {e:#}")))
}

/// 画面(ブラウザ)で起きたエラー
pub fn client_log(req: &Req) -> Reply {
    static TIMES: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
    if let Some(no) = token(req) {
        return no;
    }
    if req.body.len() > CLIENT_MAX_BYTES {
        return refuse(413, "too_large", "大きすぎます");
    }
    {
        let mut times = TIMES.lock().unwrap_or_else(|e| e.into_inner());
        times.retain(|t| t.elapsed() < Duration::from_secs(60));
        if times.len() >= CLIENT_PER_MIN {
            return refuse(429, "too_many", "しばらく受けません");
        }
        times.push(Instant::now());
    }
    let body = req.body();
    let cut = |t: String, n: usize| -> String { t.chars().take(n).collect() };
    let text = |k: &str, n: usize| cut(text_of(&body, k, ""), n);
    let (kind, message) = (cut(text_of(&body, "kind", "error"), 20), text("message", 500));
    let (source, page) = (cut(mask_url(&text_of(&body, "source", "")), 300), cut(mask_url(&text_of(&body, "page", "")), 300));
    if kind == "offline" {
        log::warn(APP, &format!("画面から: サーバに届かなかった通信 {}({} 回。{message})", if source.is_empty() { &page } else { &source }, text_of(&body, "count", "1")));
        return json_reply(200, &json!({"ok": true}));
    }
    let module = match text_of(&body, "module", "").as_str() {
        "details" => "梱包明細",
        "pena" => "ペナラベル",
        "material" => "資材計算",
        "shell" => "統合画面",
        _ => "",
    };
    let place = if source.is_empty() { String::new() } else { format!("{source}:{}:{}", text_of(&body, "line", ""), text_of(&body, "col", "")) };
    let facts = json!({"機能": module, "画面": page, "操作": text("action", 200), "例外": message, "場所": place, "スタック": text("stack", 4000),
                       "ブラウザ": cut(req.header("user-agent").into(), 200), "要求の印": logs::request()});
    let title = cut(format!("{}: {message}", if module.is_empty() { "画面" } else { module }), 300);
    let done = req.bridge.ask_owner("incident.screen", &json!({"title": title, "facts": facts, "key": format!("{kind}|{module}|{message}|{source}")}));
    json_reply(200, &json!({"ok": true, "error_id": done.unwrap_or_default()["error_id"].as_str().unwrap_or("")}))
}

pub fn log_status(req: &Req) -> Reply {
    token(req).unwrap_or_else(|| json_reply(200, &said(status(req, false))))
}

/// 残す日数(空・無しなら変えない)。Err は断りの文
fn keep_days(value: Option<&Value>) -> Result<Option<i64>, String> {
    let Some(v) = value.filter(|v| !v.is_null() && v.as_str() != Some("")) else { return Ok(None) };
    let days = match v {
        Value::Array(_) | Value::Object(_) => panic!("残す日数の形が違います"),        // Python も止まる(画面からは来ない)
        v => ls::int(v).ok_or("残す日数は数字で入れてください")?,
    };
    if (LOG_KEEP_DAYS_MIN..=LOG_KEEP_DAYS_MAX).contains(&days) { Ok(Some(days)) } else { Err(format!("残す日数は {LOG_KEEP_DAYS_MIN}〜{LOG_KEEP_DAYS_MAX} 日です")) }
}

/// 出力先・残す日数: `check`(確かめるだけ)/ `save` / `reset`(既定へ)。再起動は要らない
pub fn settings(req: &Req) -> Reply {
    if let Some(no) = token(req) {
        return no;
    }
    let (body, place) = (req.body(), place(req));
    let action = text_of(&body, "action", "save");
    let given = body.get("log_dir").filter(|v| coil_biz::pena::truthy(v)).map_or(String::new(), pyjson::py_str);
    let text = if action == "reset" { "" } else { strip(&given) };
    if text.chars().count() > 400 {
        return refuse(400, "bad_input", "長すぎます");
    }
    let target = if text.is_empty() { place.default_dir() } else { place.target_for(text) };
    let (problem, target) = (place.writable_problem(&target), target.display().to_string());
    if action == "check" {
        let message = if problem.is_empty() { format!("書けます。ここへ出します: {target}") } else { problem.clone() };
        return json_reply(200, &json!({"ok": problem.is_empty(), "target": target, "message": message}));
    }
    if !problem.is_empty() {
        return json_reply(400, &json!({"ok": false, "target": target, "message": format!("{problem}。保存しませんでした")}));
    }
    let keep = match keep_days(body.get("keep_days")) {
        Ok(k) => k,
        Err(why) => return refuse(400, "bad_input", &why),
    };
    let file = Path::new(req.fact("settings"));
    let saved = ls::save(file, ls::KEY_LOG_DIR, json!(text)).and_then(|()| match keep {
        None => Ok(()),
        Some(d) => ls::save(file, ls::KEY_LOG_KEEP_DAYS, if d == LOG_KEEP_DAYS_DEFAULT { Value::Null } else { json!(d) }),
    });
    if let Err(why) = saved {
        return json_reply(500, &json!({"ok": false, "message": format!("設定を書けませんでした: {why}")}));
    }
    let mut now = status(req, true);
    log::info(APP, &format!("ログの設定を保存しました: 出力先={} 残す日数={}", if text.is_empty() { "(このPCの既定)" } else { text }, now["keep_days"]));
    now.insert("message".into(), json!(format!("保存しました。ここへ出します: {}", now["dir"].as_str().unwrap_or(""))));
    json_reply(200, &said(now))
}

pub fn distribution_state(req: &Req) -> Reply {
    token(req).unwrap_or_else(|| json_reply(200, &said(summary(req))))
}
fn summary(req: &Req) -> Map<String, Value> {
    distribution(req).summary(req.facts["shell"]["log"]["dist_shown"].as_str().unwrap_or(""))
}
/// 配布設定(共通)を書き出す・読み込み直す・消す(管理者パスワードが要る)
pub fn distribution_action(req: &Req) -> Reply {
    if let Some(no) = token(req) {
        return no;
    }
    let body = req.body();
    let action = text_of(&body, "action", "");
    let Some(what) = [("export", "書き出しました"), ("remove", "消しました"), ("reapply", "読み込み直しました")].into_iter().find(|(k, _)| *k == action).map(|(_, l)| l) else {
        return refuse(400, "bad_input", "知らない操作です");
    };
    let given = if body.get("password").is_some_and(coil_biz::pena::truthy) { text_of(&body, "password", "") } else { String::new() };
    if !pena::password_ok(req.bridge, &req.facts, &given) {
        return json_reply(403, &json!({"ok": false, "field": "password", "message": "管理者パスワード（梱包明細と同じ）が違います。"}));
    }
    let d = distribution(req);
    let done = match action.as_str() {
        "export" => d.export(),
        "remove" => d.remove(),
        _ => d.reapply(),
    };
    let now = status(req, action == "reapply" && done.ok);              // 読み込んだ出力先へすぐ切り替える
    if done.ok {
        log::info(APP, &format!("配布設定(共通)を{what}: {}", if done.applied.is_empty() { "-".into() } else { done.applied.join("・") }));
    } else {
        log::warn(APP, &format!("配布設定(共通)の{action}: {}", done.message));
    }
    let mut now = now;
    now.remove("real_dir");
    let status = if done.ok { 200 } else if done.reason == "bad_input" { 400 } else { 500 };
    json_reply(status, &json!({"ok": done.ok, "message": done.message, "distribution": summary(req), "log": now}))
}

pub fn incidents(req: &Req) -> Reply {
    if let Some(no) = token(req) {
        return no;
    }
    let found = Incidents::new(current(req));
    let items: Vec<Value> = found.list_recent(200).into_iter().map(|i| json!({"id": i.id, "when": i.when, "kind": i.kind, "title": i.title, "module": i.module, "repeats": i.repeats})).collect();
    json_reply(200, &json!({"ok": true, "folder": found.folder().display().to_string(), "items": items}))
}
pub fn incident(req: &Req) -> Reply {
    if let Some(no) = token(req) {
        return no;
    }
    let (found, id) = (Incidents::new(current(req)), req.path.rsplit('/').next().unwrap_or(""));
    match found.read(id) {
        Some(text) => json_reply(200, &json!({"ok": true, "id": id, "path": found.path_for(id).display().to_string(), "text": text})),
        None => refuse(404, "not_found", "その番号の記録はありません"),
    }
}

/// ファイルの終わりの `max` バイトを行で
fn tail(path: &Path, max: u64) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut f = std::fs::File::open(path)?;
        let size = f.metadata()?.len();
        f.seek(SeekFrom::Start(size.saturating_sub(max)))?;
        let mut data = vec![];
        f.read_to_end(&mut data)?;
        Ok((data, size > max))
    };
    let Ok((data, cut)) = read() else { return vec![] };
    String::from_utf8_lossy(&data).lines().skip(usize::from(cut)).map(String::from).collect()
}
/// 今日のログの終わりのほう。`only=problems` なら警告とエラーだけ
pub fn recent(req: &Req) -> Reply {
    if let Some(no) = token(req) {
        return no;
    }
    let asked = req.arg("limit");
    let limit = if asked.is_empty() && !req.args.iter().any(|(k, _)| k == "limit") { 300 } else { ls::int(&json!(asked)).map_or(300, |n| n.clamp(50, 2000)) };
    let (logs, today) = (current(req), Local::now().date_naive());
    let path = logs.path_for(today);
    let mut lines: Vec<String> = logs.legacy_paths_for(today).iter().flat_map(|p| tail(p, 256 * 1024)).collect();
    lines.extend(tail(&path, 512 * 1024));
    if req.arg("only") == "problems" {
        lines.retain(|l| [" | WARNING | ", " | ERROR | ", " | CRITICAL | "].iter().any(|m| l.contains(m)));
    }
    let from = lines.len().saturating_sub(limit as usize);
    json_reply(200, &json!({"ok": true, "path": path.display().to_string(), "lines": lines[from..].iter().map(|l| mask_url(l)).collect::<Vec<_>>()}))
}
