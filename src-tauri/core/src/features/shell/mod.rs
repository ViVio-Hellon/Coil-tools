//! 統合画面の裏側(統2・統3): 画面の生き死に・止めてよいかの判定・管理者以外停止モード・停止の控え。
//! 元: `app.py` `common/control_state.py` `idle_exit.py` `remote_stop.py` `stop_keep.py`。
//!
//! ```text
//! 画面の心拍 ─▶ idle(自動終了。ブラウザ版だけ)・pages(保存していない入力)・asks(閉じる頼み)
//! 見張り3つ  ─▶ 2秒: だれも見ていない / 1秒: 残っているものを外枠へ / 5秒: 共有の「お願い」
//! 止める     ─▶ control::request_exit(外枠が Python も終わらせる)
//! ```
//! 起動の待機画面・起動してよいかの確かめ・ログのファイルを書くことは、まだ Python が持つ(撤1 まで)

pub mod logs;
pub mod pages;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use coil_biz::shell::close_ask::{CloseAsk, ASKING, REFUSED, WAIT};
use coil_biz::shell::idle::{Watch, GRACE_SEC, IDLE_SEC, TICK_SEC};
use coil_biz::shell::remote_stop::{self, Me, RemoteStop, Site};
use coil_biz::shell::screens::{add_new, Pages};
use coil_biz::shell::stop_keep::{Restored, StopKeep};
use coil_biz::log;
use serde_json::{json, Value};

use super::{details_import, details_screen, json_reply, material, ours, pena, Reply, Req};
use crate::bridge::Bridge;
use crate::control::{self, Answer};

const APP: &str = super::APP;
const IDLE_LOG: &str = "coil_packing_tools.idle_exit";
const STATE_LOG: &str = "coil_packing_tools.control_state";
/// 応答を返しきってから止める
const STOP_DELAY: Duration = Duration::from_millis(400);
const UNKNOWN: &str = "画面が答えないので、保存していない入力があるか分かりません。窓を確かめてください";

/// 単調時計の秒
fn mono() -> f64 {
    static BORN: LazyLock<Instant> = LazyLock::new(Instant::now);
    BORN.elapsed().as_secs_f64()
}
fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn here(facts: &Value) -> bool {
    ours(facts, "統2")
}

struct Owner(Weak<Bridge>);
impl Owner {
    fn live(&self) -> Option<(Arc<Bridge>, Arc<Value>)> {
        let bridge = self.0.upgrade()?;
        let facts = bridge.facts()?;
        Some((bridge, facts))
    }
}
impl Site for Owner {
    fn master_dir(&self) -> PathBuf {
        self.live().map_or_else(PathBuf::new, |(b, f)| material::master_place(&b, &f).0)
    }
    fn master_db(&self) -> Option<PathBuf> {
        self.live().and_then(|(b, f)| material::master_place(&b, &f).1)
    }
    fn password_ok(&self, given: &str) -> bool {
        self.live().is_some_and(|(b, f)| pena::password_ok(&b, &f, given))
    }
}

pub struct Shell {
    bridge: Weak<Bridge>,
    browser: bool,
    /// 自動終了の見張り。立てるまでは None(デスクトップ版では立てない)
    idle: Mutex<Option<Watch>>,
    pages: Mutex<Pages>,
    asks: CloseAsk,
    pub remote: RemoteStop,
    keep: StopKeep,
    /// 管理者以外停止の見張りを始めた(終わるときに後始末が要る)
    watching: AtomicBool,
    /// 外から止めると決めた(画面が「終了しました」に替わるために聞く)
    stopping: AtomicBool,
}

static HELD: Mutex<Option<Arc<Shell>>> = Mutex::new(None);

pub fn shell(bridge: &Arc<Bridge>, facts: &Value) -> Arc<Shell> {
    held(&HELD).get_or_insert_with(|| {
        let f = &facts["shell"];
        let text = |k: &str| f[k].as_str().unwrap_or("").to_string();
        let kind = bridge.kind();
        let me = Me { pc: text("pc"), login: text("login"), kind: kind.into(), mode: text("mode"), version: facts["versions"]["app"].as_str().unwrap_or("").into() };
        Arc::new(Shell {
            bridge: Arc::downgrade(bridge), browser: kind == "browser", idle: Mutex::new(None), pages: Mutex::default(), asks: CloseAsk::default(),
            remote: RemoteStop::new(Box::new(Owner(Arc::downgrade(bridge))), me), keep: StopKeep::new(text("keep_dir").into()),
            watching: AtomicBool::new(false), stopping: AtomicBool::new(false),
        })
    }).clone()
}
/// 持ち主がこちらなら
fn mine(bridge: &Arc<Bridge>) -> Option<Arc<Shell>> {
    let facts = bridge.facts().filter(|f| here(f))?;
    Some(shell(bridge, &facts))
}

impl Shell {
    fn live(&self) -> Option<(Arc<Bridge>, Arc<Value>)> {
        Owner(self.bridge.clone()).live()
    }

    // -------------------------------------------------------------- 残っているもの
    /// いま走っている、途中で止めると困る処理の名前(あるのは資材計算の取り込みだけ)
    fn busy(&self) -> Vec<String> {
        let Some((bridge, facts)) = self.live() else { return vec![] };
        if ours(&facts, "資4") {
            return material::running(&bridge, &facts).into_iter().collect();
        }
        let said = bridge.ask_owner("shell.busy", &json!({})).unwrap_or_default();
        said["busy"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
    }
    fn unsaved(&self, live_only: bool) -> Vec<String> {
        held(&self.pages).unsaved(live_only, mono())
    }
    fn left(&self) -> (Vec<String>, bool) {
        let mut out = self.unsaved(true);
        out.extend(self.busy());
        (out, self.remote.asked())
    }
    /// 保存していない入力を控えに書く
    fn save(&self) -> Result<Vec<String>, Vec<String>> {
        let (mut names, values) = self.remote.screen_values();
        let (more, more_values) = held(&self.pages).values();
        add_new(&mut names, &more);
        let material = self.live().ok_or(()).and_then(|(bridge, facts)| {
            if ours(&facts, "資2") {
                Ok(Some(material::work_now(&bridge, &facts)))
            } else {
                bridge.ask_owner("material.kept_state", &json!({})).map(Some).map_err(|why| log::error(STATE_LOG, &format!("資材計算の作業状態を読めませんでした: {why}")))
            }
        });
        self.keep.save(names, if values.is_empty() { more_values } else { values }, material)
    }

    // -------------------------------------------------------------- 止めてよいか(連携契約 v1 §6)
    fn decide(&self, force: bool) -> (i32, String) {
        let refusal = self.remote.stop_refusal();
        if force {
            // 管理者以外停止モード中は、打ちかけの控えを残してから止める。残せなければ止めない
            if refusal.is_some() || self.remote.asked() {
                match self.save() {
                    Err(_) => return (1, format!("管理者以外停止モード中で、保存していない入力の控えを残せないので止めませんでした(控えの場所: {})", self.keep.dir.display())),
                    Ok(saved) if !saved.is_empty() => return (0, format!("控えに残して終了します: {}", saved.join("、"))),
                    Ok(_) => {}
                }
            }
            return (0, "終了します".into());
        }
        if let Some(why) = refusal {
            return (3, why);
        }
        let (names, running) = (self.unsaved(true), self.busy());
        if !names.is_empty() {
            return (3, format!("保存していない入力があります: {}", names.join("、")));
        }
        if !running.is_empty() {
            return (3, format!("処理中です: {}", running.join("、")));
        }
        let pages = held(&self.pages);
        if !self.browser && pages.ever && pages.live(mono()) == 0 {
            return (3, UNKNOWN.into());
        }
        (0, "終了します".into())
    }
    /// (コード, 文, 開いている画面の数)
    fn judge(&self, force: bool) -> (i32, String, usize) {
        let (code, message) = self.decide(force);
        log::info(STATE_LOG, &format!("外からの停止の頼み(force={}): {code} {message}", if force { "True" } else { "False" }));
        if code == 0 {
            self.stopping.store(true, Ordering::SeqCst);
        }
        (code, message, if self.browser { held(&self.pages).live(mono()) } else { 0 })
    }

    // -------------------------------------------------------------- 止める(画面の「終了」・各機能の停止口)
    fn busy_reply(running: &[String]) -> Reply {
        json_reply(409, &json!({"ok": false, "stopped": false, "stopping": false, "reason": "busy", "running": running,
                                "message": format!("実行中の処理があります: {}", running.join(", "))}))
    }
    /// 断るなら、その返事。処理中 → 開いている画面に確かめる、の順
    fn refusal(&self, force: bool, screens_ready: bool) -> Option<Reply> {
        let running = self.busy();
        if force {
            return None;
        }
        if !running.is_empty() {
            return Some(Self::busy_reply(&running));
        }
        let pages = self.asks.live(mono());
        if screens_ready || pages.is_empty() {
            return None;
        }
        self.asks.ask(mono());
        log::info(APP, &format!("外からの停止の頼み: 統合画面({}枚)に確かめてもらいます", pages.len()));
        let (reason, text) = match self.asks.wait(&pages, WAIT) {
            "ok" => return None,
            "refused" => ("refused", REFUSED),
            _ => ("asking", ASKING),
        };
        Some(json_reply(409, &json!({"ok": false, "stopped": false, "reason": reason, "running": [text], "message": text})))
    }
    fn stop_now(&self, force: bool, why: &str) -> Reply {
        let running = if force { vec![] } else { self.busy() };
        if !running.is_empty() {
            log::info(APP, &format!("{why}: 実行中の処理があるので止めません ({})", running.join(", ")));
            return Self::busy_reply(&running);
        }
        log::info(APP, &format!("{why}を受け付けました (force={})", if force { "True" } else { "False" }));
        self.asks.done();
        stop_soon();
        json_reply(200, &json!({"stopped": true, "stopping": true, "message": "終了します"}))
    }

    // -------------------------------------------------------------- 見張り
    /// だれも見ていなければ終わる(ブラウザ版だけ)
    fn start_idle(self: &Arc<Self>) {
        if !self.browser || held(&self.idle).replace(Watch::default()).is_some() {
            return;
        }
        log::info(IDLE_LOG, &format!("自動終了の見張りを始めました(無通信 {IDLE_SEC:.0}秒 / 閉じたら {GRACE_SEC:.0}秒)"));
        let (me, mut waiting) = (self.clone(), false);
        spawn("idle-watch", Duration::from_secs_f64(TICK_SEC), false, move || {
            let (gap, why) = {
                let mut idle = held(&me.idle);
                let Some(w) = idle.as_mut() else { return false };
                (w.check_wake(remote_stop::now(), mono()), w.overdue(mono()))
            };
            if gap > 0.0 {
                me.on_wake(gap);
            }
            let Some(why) = why else {
                waiting = false;
                return true;
            };
            if !me.busy().is_empty() {
                log::info(IDLE_LOG, "誰も見ていませんが、処理中なので待ちます");
                return true;
            }
            // 閉じた合図の無い画面に入力が残っていれば待つ(契約 §6)
            if !me.unsaved(false).is_empty() {
                if !waiting {
                    log::info(IDLE_LOG, "誰も見ていませんが、保存していない入力があるので、終了せずに待ちます");
                }
                waiting = true;
                return true;
            }
            log::info(IDLE_LOG, &format!("誰も見ていないので終了します({why})"));
            control::request_exit(0);
            false
        });
    }
    /// スリープから戻った。画面の空きの猶予も数え直す
    fn on_wake(&self, gap: f64) {
        let Some((bridge, facts)) = self.live() else { return };
        if ours(&facts, "明4") {
            details_screen::note_wake(gap);
        } else {
            bridge.tell_owner("shell.wake", &json!({"gap": gap}));
        }
    }
    /// 残っているものを、変わるたびに外枠へ(`--status` の busy)
    fn start_report(self: &Arc<Self>) {
        let (me, mut last) = (self.clone(), None);
        spawn("control-state", Duration::from_secs(1), true, move || {
            held(&me.pages).skip_sleep(remote_stop::now(), mono());
            let now = me.left();
            if last.as_ref() != Some(&now) {
                control::set_left(now.0.clone(), now.1);
                last = Some(now);
            }
            true
        });
    }
    /// 前の控えを戻して知らせ、管理者以外停止のお願いを見張る
    fn start_remote(self: &Arc<Self>) {
        if self.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        for note in self.keep.restore(&|state| me.put_back(state)) {
            self.remote.note(&note);
        }
        spawn("remote-stop", remote_stop::POLL, true, move || {
            let stop = me.remote.tick(remote_stop::now(), mono(), &|| me.busy(), &|| me.save().unwrap_or_else(|saved| saved));
            if stop {
                control::request_exit(0);
            }
            !stop
        });
    }
    fn put_back(&self, state: &Value) -> Restored {
        let Some((bridge, facts)) = self.live() else { return Restored::NotYet };
        if ours(&facts, "資2") {
            return if material::put_back(&bridge, &facts, state) { Restored::Done } else { Restored::Busy };
        }
        match bridge.ask_owner("shell.put_material", &json!({"state": state})).unwrap_or_default()["done"].as_str() {
            Some("done") => Restored::Done,
            Some("busy") => Restored::Busy,
            Some("broken") => Restored::Broken,
            _ => Restored::NotYet,
        }
    }
}

/// 決まった間隔で動かす。`work` が偽を返したら終わり。1回の失敗では止めない
fn spawn(name: &str, every: Duration, at_once: bool, mut work: impl FnMut() -> bool + Send + 'static) {
    let started = thread::Builder::new().name(name.into()).spawn(move || {
        if !at_once {
            thread::sleep(every);
        }
        while !control::exiting() && std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut work)).unwrap_or(true) {
            thread::sleep(every);
        }
    });
    if let Err(e) = started {
        log::error(STATE_LOG, &format!("見張りを始められません({name}): {e}"));
    }
}

/// 応答を返しきってから止める
fn stop_soon() {
    thread::spawn(|| {
        thread::sleep(STOP_DELAY);
        control::request_exit(0);
    });
}

// ------------------------------------------------------------------ 外枠・起動の側から
/// 起動の途中の合図: `shell.watch`(画面を数え始める)→ `shell.start`(3機能の準備が済んだ)
pub fn on_kick(bridge: &Weak<Bridge>, what: &str) {
    let (bridge, what) = (bridge.clone(), what.to_string());
    thread::spawn(move || {
        let Some(bridge) = bridge.upgrade() else { return };
        if let Some(s) = mine(&bridge) {
            let work = std::panic::AssertUnwindSafe(|| if what == "shell.watch" {
                s.start_report();
                s.start_idle();
            } else {
                s.start_remote();
            });
            if std::panic::catch_unwind(work).is_err() {
                log::warn(APP, &format!("見張りを始める途中で失敗しました: {what}"));
            }
        }
        let _ = bridge.ask_owner("done", &json!({"what": what}));
    });
}

/// 止めてよいか。持ち主が Python のまま(起動の途中・設定で戻した)なら None
pub fn judge(bridge: &Arc<Bridge>, force: bool, limit: Duration) -> Option<Result<(Answer, usize), String>> {
    let s = mine(bridge)?;
    let (tell, said) = std::sync::mpsc::channel();
    // 共有フォルダが固まっていても、頼んだ側を待たせきりにしない
    thread::spawn(move || {
        let started = std::time::Instant::now();
        let (code, message, pages) = s.judge(force);
        // 外から頼まれたことを、Python が答えていたときと同じ行で残す
        log::info(APP, &format!("\"POST /api/control/stop\" 200 {}ms", started.elapsed().as_millis()));
        let _ = tell.send((Answer::new(code, message), pages));
    });
    Some(said.recv_timeout(limit).map_err(|_| "時間切れ".to_string()))
}

/// `ready` を出す直前。残っているものを先に知らせる(すぐ `--status` を呼ばれても食い違わない)
pub fn before_ready(bridge: &Arc<Bridge>) {
    if let Some(s) = mine(bridge) {
        let (left, asked) = s.left();
        control::set_left(left, asked);
    }
}

/// 終わるとき: 共有に置いた「動いています」を片付ける
pub fn leave() {
    let s = held(&HELD).clone();
    if let Some(s) = s.filter(|s| s.watching.load(Ordering::SeqCst)) {
        s.remote.leave();
    }
}

/// 機能の停止口(ペナラベル)も同じ関門を通す
pub fn gate(req: &Req, body: &serde_json::Map<String, Value>) -> Option<Reply> {
    let yes = |k: &str| body.get(k).is_some_and(coil_biz::pena::truthy);
    let refused = shell(req.bridge, &req.facts).refusal(yes("force"), yes("screens_ready"));
    if refused.is_some() {
        log::info(APP, &format!("機能の停止口を断りました({})", req.path));
    }
    refused
}
pub fn stop_from_module() {
    stop_soon();
}

/// 起動時の取り込みがまだ続いている機能の名前
fn importing(bridge: &Arc<Bridge>, facts: &Value) -> Vec<String> {
    let rust = (ours(facts, "明3"), ours(facts, "資4"));
    let said: Vec<String> = if rust == (true, true) { vec![] } else {
        bridge.ask_owner("shell.importing", &json!({})).unwrap_or_default()["labels"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
    };
    let on = |label: &str, rust: bool, now: bool| if rust { now } else { said.iter().any(|s| s == label) };
    [("梱包明細", on("梱包明細", rust.0, details_import::booting())), ("資材計算", on("資材計算", rust.1, material::booting()))]
        .into_iter().filter(|(_, yes)| *yes).map(|(label, _)| label.to_string()).collect()
}
