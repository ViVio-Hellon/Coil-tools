//! 梱包明細の画面は1つだけ(明4。元: `meisai/screen.py`)。作業の状態はアプリに1つなので、2枚目には触らせない。
//!
//! 名前はタブごとに違い、再読込では変わらない(`screen.js`)。心拍が途切れたら空きとみなすが、
//! 裏に回った画面は心拍が間引かれるだけなので、居るものとして扱う。

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use coil_biz::log;
use coil_biz::pyjson;
use serde_json::{json, Value};

use super::{details_import::truthy, json_reply, refuse, text_of, Reply, Req};

const NAME: &str = "meisai.screen";
/// 心拍(20秒ごと)がこれだけ途切れたら、居ないものとする
const GRACE: Duration = Duration::from_secs(50);

struct Holder {
    id: String,
    seen: Instant,
    hidden: bool,
}
static HOLDER: Mutex<Option<Holder>> = Mutex::new(None);

fn holder() -> MutexGuard<'static, Option<Holder>> {
    HOLDER.lock().unwrap_or_else(|e| e.into_inner())
}

impl Holder {
    fn alive(&self) -> bool {
        self.hidden || self.seen.elapsed() <= GRACE
    }
    fn set_hidden(&mut self, hidden: bool) {
        if self.hidden != hidden {
            log::info(NAME, &format!("画面が{}に回った", if hidden { "裏" } else { "前" }));
        }
        self.hidden = hidden;
    }
    fn idle_sec(&self) -> i64 {
        self.seen.elapsed().as_secs_f64().round_ties_even() as i64
    }
}

/// 心拍。持ち主の心拍はどれだけ遅れても受ける。断るのは、別の画面が取った・手放させたときだけ
pub fn beat(id: &str, hidden: Option<bool>) -> bool {
    let mut now = holder();
    let Some(h) = now.as_mut().filter(|h| h.id == id) else { return false };
    h.seen = Instant::now();
    if let Some(hidden) = hidden {
        h.set_hidden(hidden);
    }
    true
}

/// スリープから戻った。止まっていた時間を数えない
pub fn note_wake(gap_sec: f64) {
    if let Some(h) = holder().as_mut() {
        h.seen = Instant::now();
        log::info(NAME, &format!("スリープから戻ったので空きの猶予を数え直す(約{gap_sec:.0}秒止まっていた)"));
    }
}

fn free(id: &str) {
    let mut now = holder();
    if now.as_ref().is_some_and(|h| h.id == id) {
        log::info(NAME, &format!("画面を閉じた: {id}"));
        *now = None;
    }
}

/// 心拍の便(`/api/alive`)から、画面の持ち主の分を取る。戻り値は「まだ持ち主か」
pub fn alive(req: &Req) -> bool {
    let body = req.json();
    let id = text_of(&body, "screen", "");
    if id.is_empty() {
        return true;                                  // 名乗らない相手(待機画面)は関わらない
    }
    if body.get("leaving").is_some_and(truthy) {
        free(&id);
        return false;
    }
    let hidden = match body.get("state").map(pyjson::py_str).as_deref() {
        Some("hidden") => Some(true),
        Some("visible") => Some(false),
        _ => None,
    };
    beat(&id, hidden)
}

// ------------------------------------------------------------------ 画面の口
fn ok() -> Reply {
    json_reply(200, &json!({"ok": true}))
}

/// この画面が使うと名乗る。同じ名前なら取り直せる(再読込)
pub fn claim(req: &Req) -> Reply {
    let id = text_of(&req.json(), "screen", "");
    if id.is_empty() {
        return refuse(400, "bad_screen", "画面が指定されていません");
    }
    let mut now = holder();
    match now.as_mut() {
        Some(h) if h.id == id => {
            h.seen = Instant::now();
            h.set_hidden(false);
        }
        Some(h) if h.alive() => {
            log::warn("meisai.app.routes.meisai", &format!("2枚目の画面を断った: {id}"));
            return json_reply(409, &json!({"error": {"code": "screen_busy", "message": "この画面はすでに開いています"},
                                           "idle_sec": h.idle_sec(), "grace_sec": GRACE.as_secs()}));
        }
        _ => {
            log::info(NAME, &format!("画面を開いた: {id}"));
            *now = Some(Holder { id, seen: Instant::now(), hidden: false });
        }
    }
    ok()
}

pub fn state(_req: &Req) -> Reply {
    let now = holder();
    let held = now.as_ref().filter(|h| h.alive());
    json_reply(200, &json!({"ok": true, "busy": held.is_some(), "idle_sec": held.map_or(0, Holder::idle_sec), "grace_sec": GRACE.as_secs()}))
}

/// 前の画面に手放させる。空けるだけで、次に開いた画面が取る
pub fn take_over(_req: &Req) -> Reply {
    if let Some(old) = holder().take() {
        log::info(NAME, &format!("画面を手放させた: {}", old.id));
    }
    ok()
}

pub fn release(req: &Req) -> Reply {
    free(&text_of(&req.json(), "screen", ""));
    ok()
}

/// 持ち主の確かめ(ほかの要求)
pub fn holds(req: &Req) -> bool {
    if super::ours(&req.facts, "明4") {
        return beat(req.header("x-tool-screen"), None);
    }
    let said = req.bridge.ask_owner("details.screen", &json!({"screen": req.header("x-tool-screen")}));
    said.is_ok_and(|v| v["ok"] == Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 裏に回った画面は空きにしない() {
        let old = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        let mut h = Holder { id: "a".into(), seen: old, hidden: false };
        assert!(!h.alive());
        h.hidden = true;
        assert!(h.alive());
        *holder() = Some(h);
        assert!(!beat("b", None), "別の画面の心拍で延命しない");
        assert!(beat("a", Some(false)), "遅れた心拍でも持ち主は締め出さない");
        assert!(holder().as_ref().unwrap().alive());
    }
}
