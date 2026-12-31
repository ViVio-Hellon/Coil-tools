//! 仕掛台帳の取り込み(明3。元: `app/routes/meisai.py` の取り込み・`__init__.py` の起動時・`common/auto_refresh.py` の梱包明細)。
//!
//! 手元DB の台帳の表と `取り込み記録` に書くのはここだけ。作業の表は `details_work`。
//! 明4 を Python に戻すと、1つの DB に2つのプロセスが書く(表は重ならず、待ち時間も同じ)。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, Instant};

use coil_biz::data_sync::{has_lot_data, import_all, newer_sources, source_marks, stamps, Outcome, Sources};
use coil_biz::log;
use coil_biz::pynum::strip;
use coil_biz::pyos::{resolve_dir, tidy};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};

use super::{details_history::settings, details_work, json_reply, Reply, Req};
use crate::bridge::Bridge;
use crate::config;

const NAME: &str = "meisai.app.routes.meisai";
/// 「新しい台帳があります」を確かめるときに待つ上限(画面を待たせない)
const NEWER_WAIT: Duration = Duration::from_secs(3);

/// 取り込みは同時に1つ(ボタン・起動時・15分おき)
static IMPORTING: Mutex<()> = Mutex::new(());
/// 起動時の取り込みの間
static BOOTING: AtomicBool = AtomicBool::new(false);
static PROGRESS: Mutex<Progress> = Mutex::new(Progress { running: false, pct: 0, message: String::new(), started: None, finished: None });

struct Progress {
    running: bool,
    pct: i64,
    message: String,
    started: Option<Instant>,
    finished: Option<Instant>,
}
fn show() -> MutexGuard<'static, Progress> {
    PROGRESS.lock().unwrap_or_else(|e| e.into_inner())
}
/// 取り込みが途中で止まっても「取り込み中」のまま残さない
struct Running;
impl Drop for Running {
    fn drop(&mut self) {
        let mut p = show();
        (p.running, p.pct, p.finished) = (false, 100, Some(Instant::now()));
    }
}

fn names(facts: &Value, key: &str) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    facts["details"][key].as_array().into_iter().flatten().map(|p| (text(&p[0]), text(&p[1]))).collect()
}

/// 設定画面の置き場所と名前。無ければ既定
pub fn sources(facts: &Value) -> Sources {
    let own = settings(facts);
    let typed = |k: &str| own.get(k).and_then(Value::as_str).map(strip).filter(|t| !t.is_empty());
    let dir = |k: &str, fact: &str| typed(k).and_then(|t| resolve_dir(t, config::app_root())).or_else(|| {
        facts["details"][fact].as_str().filter(|t| !t.is_empty()).map(|t| tidy(Path::new(t)))
    });
    let mut konpo = names(facts, "konpo_files");
    if let (Some(name), Some(file)) = (typed("konpo_db_file"), konpo.first_mut()) {
        file.1 = name.into();
    }
    let second = [("仕掛ロット", "lot_db2_file_lot"), ("仕掛引当", "lot_db2_file_hiki"), ("仕掛受注", "lot_db2_file_odr"),
                  ("仕掛当工程", "lot_db2_file_ls4")];
    Sources {
        app_dir: config::app_root().into(),
        lot_dir: dir("lot_db_dir", "lot_dir").unwrap_or_default(),
        lot: names(facts, "lot_files"),
        konpo_dir: dir("konpo_db_dir", "konpo_dir").unwrap_or_default(),
        konpo,
        second_dir: dir("lot_db_dir_2", "lot_dir2"),
        second: second.iter().filter_map(|(t, k)| Some((t.to_string(), typed(k)?.to_string()))).collect(),
    }
}

/// 手元DB(表は Python が起動時に作ってある)
fn local(facts: &Value) -> Connection {
    let open = || {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(facts["details"]["db"].as_str().unwrap_or(""), flags)?;
        conn.busy_timeout(Duration::from_millis(4000))?;
        conn.pragma_update(None, "foreign_keys", 1)?;
        Ok::<_, rusqlite::Error>(conn)
    };
    open().unwrap_or_else(|e| panic!("手元のDBを開けません: {e}"))
}
fn must<T>(got: Result<T, String>) -> T {
    got.unwrap_or_else(|why| panic!("手元のDBを使えません: {why}"))
}

// ------------------------------------------------------------------ 画面の口
pub fn progress(_req: &Req) -> Reply {
    let p = show();
    let end = p.finished.filter(|_| !p.running).unwrap_or_else(Instant::now);
    let elapsed = p.started.map_or(json!(0), |s| json!((end.saturating_duration_since(s).as_secs_f64() * 10.0).round() / 10.0));
    json_reply(200, &json!({"running": p.running, "pct": p.pct, "message": p.message, "elapsed": elapsed}))
}

/// 前に取り込んだあと、取り込み元が変わったか(大きさと更新時刻を見るだけ)
pub fn check(req: &Req) -> Reply {
    let (conn, src) = (local(&req.facts), sources(&req.facts));
    let mut body = json!({"ok": true, "newer": [], "checked": false, "stamps": must(stamps(&conn, &src, None)),
                          "has_data": must(has_lot_data(&conn))});
    if show().running || BOOTING.load(Ordering::SeqCst) {
        return json_reply(200, &body);
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(source_marks(&src)));
    if let Ok(marks) = rx.recv_timeout(NEWER_WAIT) {
        let newer = must(newer_sources(&conn, &marks));
        body["message"] = json!(if newer.is_empty() { String::new() } else { format!("新しい台帳があります（{}）。", newer.join("・")) });
        body["newer"] = json!(newer);
        body["checked"] = json!(true);
    }
    json_reply(200, &body)
}

/// 取り込み元から読み直す。`{"only": "lot"}` は仕掛台帳の3つ、`"konpo"` は梱包課共有の1つだけ
pub fn import(req: &Req) -> Reply {
    let body = req.json();
    let part = body.get("only").filter(|v| truthy(v)).map_or(String::new(), coil_biz::pyjson::py_str);
    let only: Option<Vec<String>> = match part.as_str() {
        "" => None,
        "lot" => Some(names(&req.facts, "lot_files").into_iter().map(|p| p.0).collect()),
        "konpo" => Some(names(&req.facts, "konpo_files").into_iter().map(|p| p.0).collect()),
        _ => return json_reply(400, &json!({"error": {"code": "bad_part", "message": "どの取り込み元かが分かりません。", "field": "only"}})),
    };
    let _turn = details_work::one_at_a_time();        // 出力などの書く要求と並ぶ
    if let Some(no) = details_work::other_lot(req, &details_work::work()) {
        return no;
    }
    let force = body.get("force").is_some_and(truthy);
    if force {
        let _ = req.bridge.ask_owner("details.forget_located", &json!({}));
    }
    let _one = IMPORTING.lock().unwrap_or_else(|e| e.into_inner());
    *show() = Progress { running: true, pct: 0, message: "取り込み元を探しています...".into(), started: Some(Instant::now()), finished: None };
    let running = Running;
    let (conn, src) = (local(&req.facts), sources(&req.facts));
    let got = must(import_all(&conn, &src, force, only.as_deref(), &|pct, message| {
        let mut p = show();
        (p.pct, p.message) = (pct, message.into());
    }));
    drop(running);
    let note = if got.imported.is_empty() { Value::from("") } else { stale(req, &conn) };
    let imported: Map<String, Value> = got.imported.iter().map(|(t, n)| (t.clone(), json!(n))).collect();
    json_reply(200, &json!({
        "ok": got.ok(), "summary": got.summary(), "imported": imported, "errors": got.errors, "notes": got.notes, "note": note,
        "stamps": must(stamps(&conn, &src, Some(&src.find()))),
    }))
}

pub fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false)) && *v != json!("") && *v != json!([]) && *v != json!({}) && v.as_f64() != Some(0.0)
}

/// 開いているロットは古いままだと断る文。作業の持ち主に聞く
fn stale(req: &Req, conn: &Connection) -> Value {
    if super::ours(&req.facts, "明4") {
        return details_work::work().stale_note(conn).into();
    }
    req.bridge.ask_owner("details.import_note", &json!({})).unwrap_or_else(|e| panic!("開いているロットを確かめられません: {e}"))["note"].take()
}

/// 起動時の取り込みの間か
pub fn booting() -> bool {
    BOOTING.load(Ordering::SeqCst)
}

// ------------------------------------------------------------------ 裏の取り込み
fn in_background(bridge: &Weak<Bridge>, name: &str, work: impl FnOnce(&Bridge, &Value) + Send + 'static) {
    let bridge = bridge.clone();
    let started = std::thread::Builder::new().name(name.into()).spawn(move || {
        if let Some(bridge) = bridge.upgrade() {
            let facts = bridge.facts().unwrap_or_default();
            work(&bridge, &facts);
        }
    });
    if let Err(e) = started {
        log::error(NAME, &format!("裏の取り込みを始められません: {e}"));
    }
}

fn run(facts: &Value, only: Option<&[String]>) -> Result<Outcome, String> {
    let work = std::panic::AssertUnwindSafe(|| import_all(&local(facts), &sources(facts), false, only, &|_, _| {}));
    std::panic::catch_unwind(work).unwrap_or_else(|_| Err("思わぬ失敗".into()))
}

/// 起動時の取り込み。**失敗しても、終わったことは必ず知らせる**(起動の待ち画面から進めなくなる)
pub fn boot(bridge: &Weak<Bridge>) {
    BOOTING.store(true, Ordering::SeqCst);
    in_background(bridge, "details-auto-import", |bridge, facts| {
        {
            let _one = IMPORTING.lock().unwrap_or_else(|e| e.into_inner());
            match run(facts, None) {
                Ok(got) => {
                    log::info("meisai.launcher", &format!("起動時の自動取り込み: {}", got.summary()));
                    got.errors.iter().for_each(|note| log::warn("meisai.launcher", &format!("取り込み: {note}")));
                }
                Err(why) => log::warn("meisai.launcher", &format!("起動時の自動取り込みに失敗しました: {why}")),
            }
        }
        BOOTING.store(false, Ordering::SeqCst);
        let _ = bridge.ask_owner("details.boot_import_done", &json!({}));
    });
}

/// 15分おきの見比べ。変わった表だけ取り込み直す
pub fn refresh(bridge: &Weak<Bridge>) {
    const NAME: &str = "coil_packing_tools.auto_refresh";
    in_background(bridge, "details-refresh", |_, facts| {
        let _one = match IMPORTING.try_lock() {
            Ok(one) => one,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return log::info(NAME, "梱包明細: 取り込み中なので、今回の見比べは見送ります"),
        };
        let look = std::panic::AssertUnwindSafe(|| newer_sources(&local(facts), &source_marks(&sources(facts))));
        let got = match std::panic::catch_unwind(look).unwrap_or_else(|_| Err("思わぬ失敗".into())) {
            Ok(newer) if newer.is_empty() => return,
            Ok(newer) => {
                log::info(NAME, &format!("梱包明細: 参照パスの台帳が変わったので手元へ取り込み直します({})", newer.join("・")));
                run(facts, Some(&newer))
            }
            Err(why) => Err(why),
        };
        match got {
            Ok(got) => {
                got.errors.iter().for_each(|note| log::warn(NAME, &format!("梱包明細の自動の取り込み直し: {note}")));
                log::info(NAME, &format!("梱包明細の自動の取り込み直し: {}", got.summary()));
            }
            Err(why) => log::warn(NAME, &format!("梱包明細: 参照パスとの見比べに失敗しました(次の回にまた見ます): {why}")),
        }
    });
}
