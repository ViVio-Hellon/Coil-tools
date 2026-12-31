//! 入力画面を1つに限る(ペ3。元: `services/screen_guard.py`)。
//!
//! 作業の状態(検査番号・重量・本数)は1組しか無い。画面を2枚開くと、**画面に出ている番号と、刷られる番号が食い違う**。
//! 生存の知らせが途切れたら空きとみなす。ただし「裏に回る」と知らせた画面は、12時間は空きとみなさない(裏のタブは時計が間引かれる)。

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use serde_json::{json, Value as J};

use crate::log;
use crate::pynum::strip;

const LOG: &str = "modules.packing_pena_label.app.services.screen_guard";
/// 知らせが途切れてから空きとみなすまで(表・裏)
const TTL: f64 = 20.0;
const BACKGROUND_TTL: f64 = 12.0 * 3600.0;

type Clock = Box<dyn Fn() -> Duration + Send + Sync>;

#[derive(Default)]
struct Held {
    id: String,
    seen: Duration,
    since: Option<DateTime<Local>>,
    /// 裏に回った時(表なら None)
    hidden: Option<(Duration, DateTime<Local>)>,
}

impl Held {
    fn ttl(&self) -> f64 {
        if self.hidden.is_some() { BACKGROUND_TTL } else { TTL }
    }
    fn expired(&self, now: Duration) -> bool {
        self.id.is_empty() || now.saturating_sub(self.seen).as_secs_f64() > self.ttl()
    }
    fn idle(&self, now: Duration) -> f64 {
        (now.saturating_sub(self.seen).as_secs_f64() * 10.0).round() / 10.0
    }
    fn since(&self, pattern: &str) -> String {
        self.since.map_or(String::new(), |t| t.format(pattern).to_string())
    }
    fn hidden_since(&self, pattern: &str) -> Option<String> {
        self.hidden.map(|(_, t)| t.format(pattern).to_string())
    }
    fn note(&mut self, visible: Option<bool>, now: Duration, reason: &str) {
        match (visible, self.hidden) {
            (Some(false), None) => {
                self.hidden = Some((now, Local::now()));
                log::debug(LOG, &format!("入力画面が裏に回りました: {} ({reason})", self.id));
            }
            (Some(true), Some((at, _))) => {
                self.hidden = None;
                // タブを切り替えるたびには残さない
                let away = now.saturating_sub(at).as_secs_f64();
                if away > TTL {
                    let reason = if reason.is_empty() { "-" } else { reason };
                    log::info(LOG, &format!("入力画面が表に戻りました: {}（裏にあった時間 {away:.0} 秒, {reason}）", self.id));
                }
            }
            _ => {}
        }
    }
    fn granted(&self) -> J {
        json!({"granted": true, "screenId": self.id, "heldSince": self.since("%H:%M:%S"), "ttlSec": TTL, "backgroundTtlSec": BACKGROUND_TTL})
    }
}

pub struct ScreenGuard {
    /// 進むだけの時計(PC の時刻合わせで飛ばない)
    clock: Clock,
    held: Mutex<Held>,
}

impl Default for ScreenGuard {
    fn default() -> Self {
        let start = Instant::now();
        Self::with_clock(Box::new(move || start.elapsed()))
    }
}

impl ScreenGuard {
    pub fn with_clock(clock: Clock) -> Self {
        Self { clock, held: Mutex::default() }
    }
    fn held(&self) -> (Duration, MutexGuard<'_, Held>) {
        let now = (self.clock)();
        (now, self.held.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// 使用権を求める。`force` は「この画面で使う」を押したとき
    pub fn claim(&self, id: &str, force: bool, visible: Option<bool>) -> J {
        let id = strip(id);
        if id.is_empty() {
            return json!({"granted": false, "reason": "画面IDがありません"});
        }
        let (now, mut h) = self.held();
        if h.id == id {
            h.seen = now;
        } else if force || h.expired(now) {
            let old = std::mem::replace(&mut *h, Held { id: id.into(), seen: now, since: Some(Local::now()), hidden: None });
            if !old.id.is_empty() {
                log::info(LOG, &format!("入力画面を切り替えました: {} -> {id}", old.id));
            }
        } else {
            let mut out = json!({"granted": false, "reason": "別の画面で開いています", "heldSince": h.since("%H:%M:%S"),
                                 "idleSec": h.idle(now), "holderHidden": h.hidden.is_some()});
            if let Some(at) = h.hidden_since("%H:%M:%S") {
                out["hiddenSince"] = json!(at);
            }
            return out;
        }
        h.note(visible, now, "claim");
        h.granted()
    }

    /// 生存の知らせ。失っているときは「ほかの画面が取った」か「空いているだけ」かも返す
    pub fn heartbeat(&self, id: &str, visible: Option<bool>) -> J {
        let (now, mut h) = self.held();
        if h.id.is_empty() || h.id != strip(id) {
            return json!({"granted": false, "heldByOther": !h.expired(now)});
        }
        h.seen = now;
        h.note(visible, now, "ping");
        json!({"granted": true, "heldByOther": false})
    }

    /// 裏に回る・表に戻る知らせ。持ち主からのものだけ
    pub fn set_visibility(&self, id: &str, visible: bool, reason: &str) -> J {
        let (now, mut h) = self.held();
        if h.id.is_empty() || h.id != strip(id) {
            return json!({"granted": false, "heldByOther": !h.expired(now)});
        }
        h.seen = now;
        h.note(Some(visible), now, reason);
        json!({"granted": true, "heldByOther": false, "hidden": h.hidden.is_some()})
    }

    pub fn release(&self, id: &str) {
        let (_, mut h) = self.held();
        if !h.id.is_empty() && h.id == strip(id) {
            *h = Held::default();
        }
    }

    /// この画面が書いてよいか(誰も使っていないなら誰でもよい)
    pub fn is_active(&self, id: &str) -> bool {
        let (now, h) = self.held();
        h.expired(now) || h.id == strip(id)
    }

    /// 診断の画面(使っていなければ None)
    pub fn info(&self) -> Option<Info> {
        const AT: &str = "%Y-%m-%d %H:%M:%S";
        let (now, h) = self.held();
        (!h.expired(now)).then(|| Info { since: h.since(AT), idle: h.idle(now), ttl: h.ttl(), hidden_since: h.hidden_since(AT) })
    }
}

pub struct Info {
    pub since: String,
    pub idle: f64,
    pub ttl: f64,
    pub hidden_since: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn 裏に回した画面は取られず_途切れた画面は空く() {
        let t = Arc::new(AtomicU64::new(100));
        let clock = t.clone();
        let g = ScreenGuard::with_clock(Box::new(move || Duration::from_secs(clock.load(Ordering::SeqCst))));
        let pass = |s| t.fetch_add(s, Ordering::SeqCst);
        assert_eq!(g.claim(" a ", false, Some(true))["granted"], true);
        assert_eq!(g.claim("b", false, None)["granted"], false);
        assert!(g.is_active("a") && !g.is_active("b"));
        g.set_visibility("a", false, "hide");
        pass(11 * 3600);
        let no = g.claim("b", false, None);
        assert_eq!((&no["granted"], &no["holderHidden"]), (&json!(false), &json!(true)));
        g.set_visibility("a", true, "show");
        pass(20);
        assert_eq!(g.heartbeat("b", None)["heldByOther"], true);
        pass(1);
        assert_eq!(g.heartbeat("b", None)["heldByOther"], false);
        assert!(g.info().is_none() && g.is_active("b"));
        assert_eq!(g.claim("b", false, None)["granted"], true);
        assert_eq!(g.heartbeat("a", None), json!({"granted": false, "heldByOther": true}));
        assert_eq!(g.claim("a", true, None)["granted"], true);
        g.release("b");
        assert!(g.info().is_some());
        g.release("a");
        assert!(g.info().is_none());
    }
}
