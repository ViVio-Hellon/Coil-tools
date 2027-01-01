//! 統合アプリの設定(土5。元: `common/local_settings.py`)。ログの出力先・残す日数・画面の色
//!
//! **あるのに読めないときは書かない・消さない**(「設定が無い」と取り違えない)

use std::io;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Map, Value as J};

use crate::log;
use crate::pynum::{digit, is_space};
use crate::pyjson::dumps_indent;
use crate::pyos::{os_error, read_text, replace_text};

pub const KEY_LOG_DIR: &str = "log_dir";
pub const KEY_LOG_KEEP_DAYS: &str = "log_keep_days";
pub const KEY_THEME: &str = "theme";
pub const LOG_KEEP_DAYS_DEFAULT: i64 = 180;
pub const LOG_KEEP_DAYS_MIN: i64 = 14;
pub const LOG_KEEP_DAYS_MAX: i64 = 3650;

pub type Settings = Map<String, J>;
static LOCK: Mutex<()> = Mutex::new(());

/// 無いときだけ空。あるのに読めない・壊れているときは理由
pub fn load_strict(path: &Path) -> Result<Settings, String> {
    let fail = |why: String| format!("統合アプリの設定({})を読めません: {why}", path.display());
    let text = match read_text(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::new()),
        Err(e) => return Err(fail(os_error(&e, path))),
    };
    match serde_json::from_str(&text) {
        Ok(J::Object(o)) => Ok(o),
        Ok(_) => Err(fail("中身が表(辞書)の形ではありません".into())),
        Err(e) => Err(fail(e.to_string())),
    }
}

/// 読めなければ空(既定で動く)
pub fn load(path: &Path) -> Settings {
    load_strict(path).unwrap_or_else(|why| {
        log::warn("coil_packing_tools.settings", &format!("統合アプリの設定を読めませんでした(既定で続けます): {why}"));
        Settings::new()
    })
}

/// 1つ書く。Null・空の文字は消す
pub fn save(path: &Path, key: &str, value: J) -> Result<(), String> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut data = load_strict(path)?;
    if value.is_null() || value.as_str() == Some("") {
        data.shift_remove(key);
    } else {
        data.insert(key.into(), value);
    }
    replace_text(path, &dumps_indent(&J::Object(data), 2)).map_err(|e| os_error(&e, path))
}

/// Python の `int(値)`。数にならなければ None
pub fn int(value: &J) -> Option<i64> {
    match value {
        J::Bool(b) => Some(*b as i64),
        J::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),   // 大きすぎる数は端に止まる
        J::String(s) => {
            let t = s.trim_matches(is_space);
            let (minus, t) = match t.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            let chars: Vec<char> = t.chars().collect();
            let mut n: i64 = 0;
            for (i, c) in chars.iter().enumerate() {
                if *c == '_' {
                    // 数字と数字の間に1つだけ
                    if i == 0 || chars[i - 1] == '_' || i + 1 == chars.len() {
                        return None;
                    }
                    continue;
                }
                n = n.saturating_mul(10).saturating_add(digit(*c)? as i64);
            }
            (!chars.is_empty()).then_some(if minus { -n } else { n })
        }
        _ => None,
    }
}

pub fn log_keep_days(settings: &Settings) -> i64 {
    match settings.get(KEY_LOG_KEEP_DAYS) {
        None => LOG_KEEP_DAYS_DEFAULT,
        Some(v) => int(v).map_or(LOG_KEEP_DAYS_DEFAULT, |d| d.clamp(LOG_KEEP_DAYS_MIN, LOG_KEEP_DAYS_MAX)),
    }
}

pub fn theme(settings: &Settings) -> &str {
    let value = settings.get(KEY_THEME).and_then(J::as_str).unwrap_or("auto");
    if ["auto", "light", "dark"].contains(&value) { value } else { "auto" }
}
