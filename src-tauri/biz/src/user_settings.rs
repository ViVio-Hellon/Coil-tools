//! 梱包明細・資材計算の、利用者ごとの設定(土5。元: 各機能の `user_settings.py`)。
//!
//! 2つは決まりが少し違う(Python のまま)。
//! - 梱包明細 … 壊れていたら「<名前>.壊れていた_日時」へ退けて空から。別名で書いてから置き換える
//! - 資材計算 … 壊れていたら保存を断る。まとめて1回書く

use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{Map, Value as J};

use crate::log;
use crate::pyjson::{dumps_indent, py_str};
use crate::pyos::{is_held, os_error, read_text, replace_text, write_text};
use crate::source_copy::with_suffix;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Details,
    Material,
}

/// 書くのは1つずつ(同じファイルを何か所からも開く)
static ONE: Mutex<()> = Mutex::new(());

pub struct UserSettings {
    path: PathBuf,
    kind: Kind,
    /// ログに値を出さない鍵
    hidden: &'static [&'static str],
}

impl UserSettings {
    pub fn new(path: PathBuf, kind: Kind) -> Self {
        let hidden: &[&str] = if kind == Kind::Details { &["admin_password", "shared_cache"] } else { &[] };
        Self { path, kind, hidden }
    }

    fn name(&self) -> &'static str {
        if self.kind == Kind::Details { "meisai.user_settings" } else { "coil_tool.user_settings" }
    }

    /// 無いときだけ空。あるのに読めなければ理由。書く前はこちら
    pub fn load_strict(&self) -> Result<Map<String, J>, String> {
        let text = match patient(|| read_text(&self.path)) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(format!("設定ファイルを読めません: {}", os_error(&e, &self.path))),
            Err(_) => "壊れている".into(),              // UTF-8 ではない
        };
        if let Ok(J::Object(o)) = serde_json::from_str(&text) {
            return Ok(o);
        }
        if self.kind == Kind::Material {
            return Err(format!("設定ファイルを読めません: {}", self.path.display()));
        }
        let aside = with_suffix(&self.path, &format!(".壊れていた_{}", chrono::Local::now().format("%Y%m%d_%H%M%S")));
        crate::pyos::rename(&self.path, &aside)
            .map_err(|e| format!("設定ファイルが壊れていて、退けることもできません: {}", os_error(&e, &self.path)))?;
        log::warn(self.name(), &format!("設定ファイルが壊れていたので退けました: {}", aside.display()));
        Ok(Map::new())
    }

    /// 読めなければ空(既定で動く)。ファイルには触らない
    pub fn load(&self) -> Map<String, J> {
        match patient(|| read_text(&self.path)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
            Err(e) => self.unread(&os_error(&e, &self.path)),
            Ok(text) => match serde_json::from_str(&text) {
                Ok(J::Object(o)) => o,
                Ok(_) => Map::new(),
                Err(e) => self.unread(&e.to_string()),
            },
        }
    }

    fn unread(&self, why: &str) -> Map<String, J> {
        log::warn(self.name(), &format!("設定ファイルを読めませんでした(既定値で続行): {why}"));
        Map::new()
    }

    /// まとめて書く。今の設定を読めない・書けないなら false
    pub fn save(&self, values: &[(&str, J)]) -> bool {
        let done = self.change(|data| {
            for (k, v) in values {
                data.insert(k.to_string(), v.clone());
            }
            true
        });
        if done {
            let said: Vec<String> = values.iter()
                .map(|(k, v)| format!("{k}={}", if self.hidden.contains(k) { "(伏せます)".into() } else { py_str(v) })).collect();
            log::info(self.name(), &format!("設定を保存しました: {}", said.join(", ")));
        }
        done
    }

    /// 消して既定へ戻す。無ければ書かない
    pub fn clear(&self, key: &str) -> bool {
        let mut had = false;
        let done = self.change(|data| {
            had = data.shift_remove(key).is_some();
            had
        });
        if done && had && self.kind == Kind::Material {
            log::info(self.name(), &format!("設定を既定へ戻しました: {key}"));
        }
        done
    }

    /// `edit` が false なら書かない
    fn change(&self, edit: impl FnOnce(&mut Map<String, J>) -> bool) -> bool {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let run = || -> Result<(), String> {
            let mut data = self.load_strict()?;
            if !edit(&mut data) {
                return Ok(());
            }
            let text = dumps_indent(&J::Object(data), 2);
            let done = if self.kind == Kind::Details {
                patient(|| replace_text(&self.path, &text))
            } else {
                self.path.parent().map_or(Ok(()), crate::pyos::make_dirs).and_then(|_| write_text(&self.path, &text))
            };
            done.map_err(|e| format!("書けませんでした: {}", os_error(&e, &self.path)))
        };
        run().map_err(|why| log::warn(self.name(), &format!("設定を保存しませんでした: {why}"))).is_ok()
    }
}

/// 別のプログラム(Python の側)が読んでいる一瞬は、開けない・置き換えられないことがある。少し待って繰り返す
fn patient<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..10 {
        match work() {
            Err(e) if is_held(&e) => std::thread::sleep(std::time::Duration::from_millis(30)),
            other => return other,
        }
    }
    work()
}
