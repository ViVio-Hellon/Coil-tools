//! 統合画面と、画面が自分で送ってくる口(元: `app.py` の `_shell_blueprint`・`_remote_stop_routes`)

use std::sync::{Arc, LazyLock};

use coil_biz::pena::truthy;
use coil_biz::shell::idle::Watch;
use coil_biz::shell::screens::Signal;
use coil_biz::{log, pyjson};
use minijinja::value::{Kwargs, Value as V};
use minijinja::{context, Environment};
use serde_json::{json, Map, Value};

use super::{held, importing, mono, shell, stop_soon, Shell, APP};
use crate::features::{details_page, details_screen, guard, html, html_reply, json_reply, manual, material, ours, redirect, refuse, static_url, text_of, theme, Guard, Reply, Req};

/// 画面を開いてよい(準備が済んだか、「待たずに使い始める」)。まだなら待機画面を Python が出す
pub fn can_open(req: &Req) -> bool {
    req.post || req.bridge.is_ready() || req.arg("go") == "1"
}

/// `templates/` の部品(説明書と同じ読み方 + `tojson`)
pub fn environment() -> &'static Environment<'static> {
    static ENV: LazyLock<Environment<'static>> = LazyLock::new(|| {
        let mut env = manual::environment();
        env.add_filter("tojson", details_page::to_json);
        env
    });
    &ENV
}
pub fn url_for(req: &Req, names: &[&str]) -> V {
    let urls: Vec<(String, String)> = names.iter().map(|n| (n.to_string(), static_url(req, n))).collect();
    V::from_function(move |to: String, args: Kwargs| -> Result<String, minijinja::Error> {
        let name: String = args.get("filename")?;
        args.assert_all_used()?;
        urls.iter().find(|u| to == "static" && u.0 == name).map(|u| u.1.clone())
            .ok_or_else(|| minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("知らない道: {to} {name}")))
    })
}

pub fn index(req: &Req) -> Reply {
    let f = &req.facts["shell"];
    let body = environment().get_template("index.html").and_then(|t| t.render(context! {
        url_for => url_for(req, &["css/shell.css", "js/shell.js", "js/error_report.js"]), display_name => req.fact("display_name"),
        version => req.facts["versions"]["app"], version_label => f["version_label"], token => req.bridge.token(), tabs => f["modules"],
        server_pid => std::process::id(), alive_poll_ms => html::HEARTBEAT_MS, health_poll_ms => f["health_poll_ms"], theme => theme::current(req),
    }));
    html_reply(200, body.unwrap_or_else(|e| panic!("画面を作れません: {e:#}")))
}

/// 機能の入口。準備中は待機画面へ、済んだら業務画面へ
pub fn details_entry(req: &Req) -> Reply {
    redirect(if req.bridge.is_ready() { "/details/meisai" } else { "/" })
}
pub fn material_entry(req: &Req) -> Reply {
    if req.bridge.is_ready() { redirect(&format!("/material/calc?t={}", req.bridge.token())) } else { redirect("/") }
}
pub fn favicon(_: &Req) -> Reply {
    Reply { status: 204, headers: vec![("Content-Type".into(), "image/x-icon".into())], body: vec![] }
}

// ------------------------------------------------------------------ 起動の確かめ
/// 変わらない値は Python が組み立てたもの。様子だけを足す
pub fn health(req: &Req) -> Reply {
    let module = req.path.trim_start_matches('/').split('/').next().unwrap_or("");
    let (key, up) = match module {
        "details" => ("health_details", "uptime_sec"),
        "material" => ("health_material", "uptime"),
        _ => ("health", "uptime_sec"),
    };
    let f = &req.facts["shell"];
    let mut out = f[key].as_object().cloned().unwrap_or_default();
    let (stage, error) = (req.bridge.stage(), if module == "material" { "error" } else { "startup_error" });
    let uptime = coil_biz::shell::remote_stop::now() - f["started_at"].as_f64().unwrap_or(0.0);
    for (k, v) in [("ready", json!(req.bridge.is_ready())), ("stage", json!(stage.text)), ("stage_key", json!(stage.key)), (error, json!(stage.error)),
                   (up, json!((uptime * 10.0).round_ties_even() / 10.0))] {
        out.insert(k.into(), v);
    }
    if key == "health" {
        out.insert("importing".into(), json!(importing(req.bridge, &req.facts)));
    }
    json_reply(200, &Value::Object(out))
}

// ------------------------------------------------------------------ 心拍
fn hidden_of(state: &str) -> Option<bool> {
    match state {
        "hidden" => Some(true),
        "visible" => Some(false),
        _ => None,
    }
}
fn yes(body: &Map<String, Value>, key: &str) -> bool {
    body.get(key).is_some_and(truthy)
}
/// 見張りに渡す。見張りが無ければ(デスクトップ版・起動の途中)偽
fn watched(s: &Shell, tell: impl FnOnce(&mut Watch, f64)) -> bool {
    held(&s.idle).as_mut().map(|w| tell(w, mono())).is_some()
}
fn said_why(name: &str, who: &str, body: &Map<String, Value>, state: &str) {
    let reason: String = text_of(body, "reason", "").chars().take(20).collect();
    // 定期の心拍と、窓に戻っただけのものは多いので残さない
    if !reason.is_empty() && reason != "timer" && reason != "focus" {
        log::info(name, &format!("{who}心拍: {reason} ({})", if state.is_empty() { "-" } else { state }));
    }
}

/// 統合画面の外枠・別のタブの心拍
pub fn alive(req: &Req) -> Reply {
    let (s, body) = (shell(req.bridge, &req.facts), req.body());
    let text = |k: &str| text_of(&body, k, "");
    let (client, state, replaces, leaving) = (text("client"), text("state"), text("replaces"), yes(&body, "leaving"));
    let hidden = hidden_of(&state);
    let who = if client.is_empty() || client.starts_with("shell-") { "統合画面の".into() } else { format!("別タブ {client}の") };
    said_why(APP, &who, &body, &state);
    let watching = watched(&s, |w, now| w.signal(&client, leaving, hidden, &replaces, now));
    let list = |k: &str| body.get(k).and_then(Value::as_array).map(Vec::as_slice);
    held(&s.pages).page(&Signal { client: &client, hidden, leaving, replaces: &replaces, labels: list("unsaved"), fields: list("fields") }, mono());
    if leaving && !client.is_empty() {
        s.remote.page_gone(&client);                            // 閉じた画面の答えはもう待たない
    }
    let page = text("page");                                    // ブラウザ版の統合画面だけが名乗る
    if !page.is_empty() {
        if leaving { s.asks.gone(&page) } else { s.asks.seen(&page, mono()) }
    }
    json_reply(200, &json!({"ok": true, "pid": std::process::id(), "watching": watching}))
}

/// 梱包明細の画面の心拍。裏表は持ち主の画面が決める(引き継がれた古いタブに揺らされない)
fn details_signal(s: &Shell, body: &Map<String, Value>, holds: bool) -> bool {
    let hidden = hidden_of(&text_of(body, "state", ""));
    watched(s, |w, now| if yes(body, "leaving") { w.leaving("", now) } else { w.beat("", hidden.filter(|_| holds), hidden == Some(true), now) })
}
pub fn details_alive(req: &Req) -> Reply {
    let body = req.body();
    said_why("meisai.app.routes.health", "", &body, &text_of(&body, "state", ""));
    let holds = details_screen::alive(req);
    let watching = details_signal(&shell(req.bridge, &req.facts), &body, holds);
    json_reply(200, &json!({"ok": true, "holds": holds, "pid": std::process::id(), "watching": watching}))
}
fn material_signal(s: &Shell, body: &Map<String, Value>) {
    let hidden = body.get("hidden").map(truthy);
    watched(s, |w, now| if yes(body, "closing") { w.leaving("", now) } else { w.beat("", hidden, hidden == Some(true), now) });
}
pub fn material_alive(req: &Req) -> Reply {
    material_signal(&shell(req.bridge, &req.facts), &req.body());
    json_reply(200, &json!({"ok": true, "own": material::alive(req)}))
}
/// 画面の持ち主を Python に戻してあるとき: Python の答えを見て、見張りにだけ知らせる
pub fn after_python(req: &Req, reply: &mut Reply) {
    let (details, body) = (req.path == "/details/api/alive", req.json());
    if !req.post || reply.status != 200 || ours(&req.facts, if details { "明4" } else { "資2" }) || !(details || req.path == "/material/api/alive") {
        return;
    }
    let s = shell(req.bridge, &req.facts);
    if !details {
        return material_signal(&s, &body);
    }
    let Ok(mut said) = serde_json::from_slice::<Value>(&reply.body) else { return };
    said["watching"] = json!(details_signal(&s, &body, said["holds"] != false));
    reply.body = pyjson::jsonify(&said).into_bytes();
}

// ------------------------------------------------------------------ 終わる
fn token(req: &Req) -> Option<Reply> {
    (!req.token_ok()).then(|| refuse(403, "bad_token", "この画面を開き直してください"))
}
fn with(req: &Req, work: impl FnOnce(&Arc<Shell>) -> Reply) -> Reply {
    token(req).unwrap_or_else(|| work(&shell(req.bridge, &req.facts)))
}

/// 統合画面が毎秒たずねる: 外から「閉じて」と頼まれていないか
pub fn close_ask(req: &Req) -> Reply {
    with(req, |s| {
        s.asks.seen(req.arg("page"), mono());
        json_reply(200, &json!({"ok": true, "seq": s.asks.pending(req.arg("page"), mono()), "stopping": s.stopping.load(std::sync::atomic::Ordering::SeqCst)}))
    })
}
pub fn close_answer(req: &Req) -> Reply {
    with(req, |s| {
        let body = req.body();
        let or_empty = |k: &str| if yes(&body, k) { text_of(&body, k, "") } else { String::new() };
        let (page, state) = (or_empty("page"), or_empty("state"));
        if !["working", "ok", "refused"].contains(&state.as_str()) {
            return refuse(400, "bad_state", "返事が読めません");
        }
        let seq = body.get("seq").and_then(coil_biz::local_settings::int).unwrap_or(0);
        s.asks.seen(&page, mono());
        log::info(APP, &format!("統合画面の返事: {state} (頼み {seq})"));
        if !s.asks.answer(&page, seq, &state, mono()) {
            return json_reply(200, &json!({"ok": true, "stopping": false, "message": "頼みは取り下げられていました"}));
        }
        if state != "ok" || s.asks.someone_waiting() {
            return json_reply(200, &json!({"ok": true, "stopping": state == "ok"}));
        }
        if s.asks.verdict(&s.asks.live(mono())) != "ok" {
            return json_reply(200, &json!({"ok": true, "stopping": false}));
        }
        s.stop_now(false, "外からの停止の頼み(画面が確かめたあと)")
    })
}
/// 止めてよいか。ここでは止めない
pub fn control_stop(req: &Req) -> Reply {
    with(req, |s| {
        let (code, message, pages) = s.judge(yes(&req.body(), "force"));
        json_reply(200, &json!({"ok": true, "code": code, "message": message, "pages": pages}))
    })
}
pub fn shutdown(req: &Req) -> Reply {
    if !req.token_ok() {
        return refuse(401, "bad_token", "この画面は無効になりました");
    }
    let (s, body) = (shell(req.bridge, &req.facts), req.body());
    let force = yes(&body, "force");
    s.refusal(force, yes(&body, "screens_ready")).unwrap_or_else(|| s.stop_now(force, "停止要求"))
}
/// 梱包明細・資材計算の停止口。関門は同じ、返事の形だけが違う
pub fn module_shutdown(req: &Req) -> Reply {
    // 合言葉が合っているときだけ、先に関門を通す(知らない相手に、何が走っているかを返さない)
    let kind = if req.path.starts_with("/details/") { Guard::Details } else { Guard::Material };
    let no = if req.token_ok() { super::gate(req, &req.body()) } else { None };
    if let Some(no) = no.or_else(|| guard(req, kind)) {
        return no;
    }
    stop_soon();
    if req.path.starts_with("/details/") {
        log::info("meisai.app.routes.health", "停止要求を受け付けました");
        return json_reply(200, &json!({"stopped": true, "message": "終了します"}));
    }
    log::info("coil_tool.app.routes.health", "停止要求を受け取りました");
    json_reply(200, &json!({"ok": true}))
}

// ------------------------------------------------------------------ 管理者以外停止モード
fn list(body: &Map<String, Value>, key: &str) -> Vec<Value> {
    body.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}
fn or_empty(body: &Map<String, Value>, key: &str) -> String {
    if yes(body, key) { text_of(body, key, "") } else { String::new() }
}
/// 画面が5秒ごとにたずねる。**共有は読まない**
pub fn remote_state(req: &Req) -> Reply {
    with(req, |s| {
        s.remote.page_seen(req.arg("page"), mono());
        json_reply(200, &json!({"ok": true, "request": s.remote.screen_state(), "notes": s.remote.notes()}))
    })
}
pub fn remote_report(req: &Req) -> Reply {
    with(req, |s| {
        let body = req.body();
        s.remote.report(&or_empty(&body, "page"), &list(&body, "labels"), &list(&body, "fields"), mono());
        json_reply(200, &json!({"ok": true, "request": s.remote.screen_state()}))
    })
}
pub fn remote_notes_seen(req: &Req) -> Reply {
    with(req, |s| {
        let shown: Vec<String> = list(&req.body(), "notes").iter().map(pyjson::py_str).collect();
        s.remote.notes_seen(&shown);
        s.keep.acknowledge(&shown);
        json_reply(200, &json!({"ok": true, "notes": s.remote.notes()}))
    })
}
pub fn remote_overview(req: &Req) -> Reply {
    with(req, |s| {
        let mut out = s.remote.overview();
        out["ok"] = json!(true);
        json_reply(200, &out)
    })
}
/// 出す・延ばす・解除する
pub fn remote_change(req: &Req) -> Reply {
    with(req, |s| {
        let body = req.body();
        let password = or_empty(&body, "password");
        let done = match req.path.rsplit('/').next() {
            Some("issue") => s.remote.issue(&password, &or_empty(&body, "reason")),
            Some("extend") => s.remote.extend(&password),
            _ => s.remote.clear(&password),
        };
        json_reply(if done.ok { 200 } else { 400 }, &done.to_json())
    })
}
