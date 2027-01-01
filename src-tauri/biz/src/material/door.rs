//! 使ってよい画面は1つだけ(元: `app/screen.py`)。
//!
//! 作業状態はプロセスに1つなので、2枚目の画面は開いたときに断る。「この画面で使う」を押せば入れ替わる。
//! 心拍が途切れたら空きとみなすが、**裏に回っている画面は空きにしない**(ブラウザが心拍を間引くため)

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Value as J};

use crate::log;
use crate::pynum::strip;

const LOG: &str = "coil_tool.app.screen";

struct Claim {
    screen: String,
    since: Instant,
    seen: Instant,
    hidden: bool,
}
impl Claim {
    fn new(screen: &str) -> Self {
        Self { screen: screen.into(), since: Instant::now(), seen: Instant::now(), hidden: false }
    }
    fn age(&self) -> i64 {
        self.since.elapsed().as_secs_f64().round_ties_even() as i64
    }
}

pub struct Door {
    claim: Mutex<Option<Claim>>,
    stale: Duration,
}

impl Door {
    /// `beat` は心拍の間隔。3回途切れたら空き
    pub fn new(beat: Duration) -> Self {
        Self { claim: Mutex::new(None), stale: beat * 3 }
    }
    /// いま使っている画面(心拍が切れていれば空き)
    fn live(&self) -> MutexGuard<'_, Option<Claim>> {
        let mut held = self.claim.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_ref().is_some_and(|c| !c.hidden && c.seen.elapsed() > self.stale) {
            *held = None;
        }
        held
    }

    /// この画面で使わせてほしい。`takeover` は人が押したときだけ
    pub fn claim(&self, screen: &str, takeover: bool) -> (u16, J) {
        let screen = strip(screen);
        if screen.is_empty() {
            return (400, json!({"ok": false, "reason": "no_screen", "message": "画面の符牒がありません", "other_age": 0}));
        }
        let mut held = self.live();
        match held.as_mut() {
            // 同じ画面の読み直し。開いた時刻は動かさない
            Some(c) if c.screen == screen => (c.seen, c.hidden) = (Instant::now(), false),
            Some(c) if !takeover => {
                return (409, json!({"ok": false, "reason": "screen_taken", "message": "このアプリはすでに別の画面で開いています。", "other_age": c.age()}));
            }
            old => {
                match old {
                    Some(c) => log::info(LOG, &format!("画面を取り上げました: {} → {screen}", c.screen)),
                    None => log::info(LOG, &format!("画面を通しました: {screen}")),
                }
                *held = Some(Claim::new(screen));
            }
        }
        (200, json!({"ok": true}))
    }

    /// 心拍。まだ自分のものなら true。空いていれば継ぐ(裏に回った合図では継がない)
    pub fn beat(&self, screen: &str, hidden: Option<bool>) -> bool {
        let screen = strip(screen);
        if screen.is_empty() {
            return false;
        }
        let mut held = self.live();
        match held.as_mut() {
            None => {
                if hidden != Some(true) {
                    *held = Some(Claim::new(screen));
                }
                true
            }
            Some(c) if c.screen == screen => {
                c.seen = Instant::now();
                c.hidden = hidden.unwrap_or(c.hidden);
                true
            }
            Some(_) => false,
        }
    }

    /// 閉じた。自分が持っているときだけ手放す
    pub fn release(&self, screen: &str) {
        let screen = strip(screen);
        let mut held = self.claim.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_ref().is_some_and(|c| c.screen == screen) {
            *held = None;
            log::info(LOG, &format!("画面を手放しました: {screen}"));
        }
    }

    /// いま使ってよい画面か。誰も居なければ通す
    pub fn owns(&self, screen: &str) -> bool {
        self.live().as_ref().is_none_or(|c| c.screen == strip(screen))
    }

    /// 誰か開いているか(断られた画面が空きを待つために見る)
    pub fn state(&self, screen: &str) -> J {
        let held = self.live();
        let mine = held.as_ref().is_some_and(|c| c.screen == strip(screen));
        json!({"ok": true, "busy": held.is_some() && !mine, "mine": mine, "other_age": held.as_ref().map_or(0, Claim::age)})
    }
}
