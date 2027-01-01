//! マスタと置き場所を直せる状態か(元: `admin_session.py`)。プロセスに1つ・保存しない・最後に使ってから決めた時間で閉まる

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::log;

const NAME: &str = "coil_tool.admin_session";

pub struct Session {
    opened: Mutex<Option<Instant>>,
    idle: Duration,
}

impl Session {
    pub fn new(idle: Duration) -> Self {
        Self { opened: Mutex::new(None), idle }
    }
    fn held(&self) -> MutexGuard<'_, Option<Instant>> {
        self.opened.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn open(&self) {
        *self.held() = Some(Instant::now());
        log::info(NAME, "マスタ編集の認証を通しました");
    }
    pub fn close(&self) {
        if self.held().take().is_some() {
            log::info(NAME, "マスタ編集の認証を閉じました");
        }
    }
    /// いま直せるか。確かめるたびに時間切れを数え直す
    pub fn is_open(&self) -> bool {
        let mut at = self.held();
        match *at {
            None => false,
            Some(t) if t.elapsed() > self.idle => {
                *at = None;
                log::info(NAME, "マスタ編集の認証が時間切れで閉じました");
                false
            }
            Some(_) => {
                *at = Some(Instant::now());
                true
            }
        }
    }
    /// 見るだけ(時間切れを延ばさない)。残りの秒数。閉じていれば None
    pub fn remains(&self) -> Option<u64> {
        let mut at = self.held();
        let left = (*at)?.elapsed();
        if left >= self.idle {
            *at = None;
            return None;
        }
        Some((self.idle - left).as_secs())
    }
}
