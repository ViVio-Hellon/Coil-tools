//! 梱包明細の設定まわりが共通で使うもの(明5): この PC の設定・置き場所・だれが。
//!
//! 部品ごとに `impl Details` を足す(`shared_settings` `qa_mark` `admin_password` `edit_history` `work_record` `distribution`)

use std::path::PathBuf;

use serde_json::Value as J;

use crate::pynum::strip;
use crate::pyos::{resolve_dir, tidy};
use crate::user_settings::{Kind, UserSettings};

pub struct Details {
    pub own: UserSettings,
    pub app_root: PathBuf,
    /// 梱包資材マスタのフォルダの既定
    pub shared_default: PathBuf,
    pub master_db: String,
    pub pc: String,
    pub login: String,
    /// 統合ツールの版・梱包明細の版
    pub app_version: String,
    pub version: String,
    /// 作業の記録(この PC)
    pub records: PathBuf,
    /// 既定の管理者パスワードか。値はここでは持たず、持ち主に聞く
    pub is_default_password: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

/// 断り。`reason` は種類(文言から推し量らない)
#[derive(Debug, Clone, PartialEq)]
pub struct No {
    pub reason: &'static str,
    pub message: String,
}
impl No {
    pub fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self { reason, message: message.into() }
    }
}
pub const NEED_PASSWORD: &str = "need_password";
pub const SHARED: &str = "shared_unreachable";

impl Details {
    pub fn new(user_config: PathBuf, app_root: PathBuf) -> Self {
        Self {
            own: UserSettings::new(user_config, Kind::Details), app_root, shared_default: PathBuf::new(),
            master_db: crate::shared_settings::MASTER_DB_NAME.into(), pc: String::new(), login: String::new(),
            app_version: String::new(), version: String::new(), records: PathBuf::new(), is_default_password: Box::new(|_| false),
        }
    }
    pub fn get(&self, key: &str) -> J {
        self.own.load().shift_remove(key).unwrap_or(J::Null)
    }
    /// 文字の設定(前後の空白を除く)。無ければ空
    pub fn text(&self, key: &str) -> String {
        self.get(key).as_str().map_or(String::new(), |t| strip(t).to_string())
    }
    /// 置き場所の設定。無ければ None
    pub fn place(&self, key: &str) -> Option<PathBuf> {
        resolve_dir(&self.text(key), &self.app_root)
    }
    /// 梱包資材マスタのフォルダ(共有)
    pub fn shared_dir(&self) -> PathBuf {
        self.place("shared_dir").unwrap_or_else(|| tidy(&self.shared_default))
    }
    /// 控えの JSON のフォルダ。既定はマスタと同じ
    pub fn json_dir(&self) -> PathBuf {
        self.place("shared_json_dir").unwrap_or_else(|| self.shared_dir())
    }
    /// 明細の履歴のフォルダ。既定はマスタと同じ
    pub fn history_dir(&self) -> PathBuf {
        self.place("history_dir").unwrap_or_else(|| self.shared_dir())
    }
    /// 「PC名 / ログインID」
    pub fn who(&self) -> String {
        [&self.pc, &self.login].into_iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" / ")
    }
}

/// Python の `repr(文字)`(ログの行)
pub(crate) fn repr(t: &str) -> String {
    let q = if t.contains('\'') && !t.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in t.chars() {
        match c {
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c == q => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}
