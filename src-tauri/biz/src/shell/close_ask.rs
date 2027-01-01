//! 外からの停止の前に、開いている統合画面へ出す「閉じて」の頼みと返事(元: `common/close_ask.py`)

use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::screens::cut;

pub const ASKING: &str = "開いているコイル梱包ツールの画面に、保存していない入力を確かめてから閉じるよう\
                          頼みました。確かめが済めば自分で終わります(画面に確認が出ていれば答えてください)";
pub const REFUSED: &str = "コイル梱包ツールの画面で「閉じない」が選ばれました(保存していない入力があります)";

/// この間に声のあった画面は居るとみなす(裏のタブは1分に1回まで間引かれる)
const PAGE_ALIVE_SEC: f64 = 75.0;
/// 停止要求の中で返事を待つ
pub const WAIT: Duration = Duration::from_secs(3);
/// これより遅い「閉じてよい」では止めない
const EXPIRE_SEC: f64 = 120.0;

#[derive(Default)]
struct State {
    pages: Vec<(String, f64)>,
    /// 閉じた画面(閉じる間際の問い合わせが後から着いても戻さない)
    left: HashSet<String>,
    seq: i64,
    asked_at: Option<f64>,
    answers: HashMap<String, String>,
    waiting: usize,
}
impl State {
    fn open(&self, now: f64) -> bool {
        self.asked_at.is_some_and(|at| now - at <= EXPIRE_SEC)
    }
    fn verdict(&self, pages: &[String]) -> &'static str {
        let states: Vec<&str> = pages.iter().filter(|p| self.pages.iter().any(|(k, _)| k == *p))
            .map(|p| self.answers.get(p).map_or("", String::as_str)).collect();
        match () {
            _ if states.contains(&"refused") => "refused",
            _ if states.iter().all(|s| *s == "ok") => "ok",
            _ => "working",
        }
    }
}

#[derive(Default)]
pub struct CloseAsk {
    state: Mutex<State>,
    changed: Condvar,
}

impl CloseAsk {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn seen(&self, page: &str, now: f64) {
        let (page, mut s) = (cut(page, 64), self.lock());
        if page.is_empty() || s.left.contains(&page) {
            return;
        }
        match s.pages.iter_mut().find(|(k, _)| *k == page) {
            Some(p) => p.1 = now,
            None => s.pages.push((page, now)),
        }
    }

    pub fn gone(&self, page: &str) {
        let (page, mut s) = (cut(page, 64), self.lock());
        if page.is_empty() {
            return;
        }
        s.pages.retain(|(k, _)| *k != page);
        s.answers.remove(&page);
        if s.left.len() > 200 {
            s.left.clear();
        }
        s.left.insert(page);
        self.changed.notify_all();
    }

    pub fn live(&self, now: f64) -> Vec<String> {
        self.lock().pages.iter().filter(|(_, at)| now - at <= PAGE_ALIVE_SEC).map(|(k, _)| k.clone()).collect()
    }

    /// その画面へ出ている頼みの番号。もう答えた・期限切れなら 0
    pub fn pending(&self, page: &str, now: f64) -> i64 {
        let s = self.lock();
        let answered = s.answers.get(&cut(page, 64)).is_some_and(|a| a == "ok" || a == "refused");
        if !s.open(now) || answered { 0 } else { s.seq }
    }

    /// 頼みを出す。期限内の頼みがあれば使い回す(「閉じない」と答えた画面があれば新しく頼む)
    pub fn ask(&self, now: f64) -> i64 {
        let mut s = self.lock();
        if !s.open(now) || s.answers.values().any(|a| a == "refused") {
            s.seq += 1;
            s.asked_at = Some(now);
            s.answers.clear();
        }
        s.seq
    }

    /// 画面の返事。その頼みがまだ生きていれば真
    pub fn answer(&self, page: &str, seq: i64, state: &str, now: f64) -> bool {
        let mut s = self.lock();
        if !s.open(now) || seq != s.seq {
            return false;
        }
        s.answers.insert(cut(page, 64), state.into());
        self.changed.notify_all();
        true
    }

    pub fn verdict(&self, pages: &[String]) -> &'static str {
        self.lock().verdict(pages)
    }

    pub fn wait(&self, pages: &[String], limit: Duration) -> &'static str {
        let end = Instant::now() + limit;
        let mut s = self.lock();
        s.waiting += 1;
        let verdict = loop {
            let (verdict, left) = (s.verdict(pages), end.saturating_duration_since(Instant::now()));
            if verdict != "working" || left.is_zero() {
                break verdict;
            }
            s = self.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        };
        s.waiting -= 1;
        verdict
    }

    pub fn someone_waiting(&self) -> bool {
        self.lock().waiting > 0
    }

    /// 止めると決めた(同じ頼みで2度止めない)
    pub fn done(&self) {
        let mut s = self.lock();
        s.seq += 1;
        s.asked_at = None;
        s.answers.clear();
    }
}
