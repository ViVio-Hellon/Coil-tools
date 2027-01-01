//! 資材計算の置き場所と設定(元: `config.py`・`user_settings.py`)。設定を変えるとすぐ効くよう、使うたびに読む

use std::path::{Path, PathBuf};

use serde_json::{Map, Value as J};

use crate::pynum::strip;
use crate::pyos::resolve_dir;
use crate::user_settings::{Kind, UserSettings};

pub const LINES: [&str; 2] = ["LS4", "NS1"];
pub const DEFAULT_LINE: &str = "LS4";
/// チェックリストの行数
pub const ROWS: i64 = 15;
/// 仕掛台帳のうち、このツールが読む2つと、第2パスのファイル名の設定の鍵
pub const LOT_TABLES: [(&str, &str); 2] = [("仕掛引当", "lot_db2_file_hiki"), ("仕掛受注", "lot_db2_file_odr")];
/// ファイル名に使えない文字(Windows)
pub const BAD_FILE_CHARS: &str = "\\/:*?\"<>|";

/// Python が教える、変わらない値
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub app_root: PathBuf,
    pub db: PathBuf,
    pub user_config: PathBuf,
    pub cache: PathBuf,
    pub master_dir: PathBuf,
    pub master_db: String,
    pub lot_dir: PathBuf,
    pub lot_dir2: Option<PathBuf>,
    /// 手元の表名 → 第1パスのファイル名(SIKALOT は診断だけに使う)
    pub lot_files: Vec<(String, String)>,
    pub konpo_dir: PathBuf,
    pub konpo_file: String,
    /// 名簿が読めないときの担当者
    pub workers: Vec<String>,
    pub spec_url: String,
    pub display_name: String,
    pub version: String,
    /// このPCの名前(配布設定の読んでください に書く)
    pub node: String,
    pub distribution: PathBuf,
    pub distribution_shown: String,
    pub auto_import: bool,
}

pub struct Config {
    pub known: Known,
    pub own: UserSettings,
}

/// いまの設定での置き場所(1回の仕事の間は同じものを使う)
#[derive(Debug, Clone)]
pub struct Places {
    pub master_dir: PathBuf,
    /// 第1パス → 第2パス(あれば)
    pub lot_dirs: Vec<PathBuf>,
    pub lot2: Vec<(String, String)>,
    pub konpo_dir: PathBuf,
    pub konpo_file: String,
    pub ls4_file2: String,
}

fn typed<'a>(own: &'a Map<String, J>, key: &str) -> Option<&'a str> {
    own.get(key).and_then(J::as_str).map(strip).filter(|t| !t.is_empty())
}

impl Config {
    pub fn new(known: Known) -> Self {
        let own = UserSettings::new(known.user_config.clone(), Kind::Material);
        Self { known, own }
    }

    pub fn resolve(&self, text: &str) -> Option<PathBuf> {
        resolve_dir(text, &self.known.app_root)
    }

    /// 第2パスのフォルダ(空なら None)
    fn spare_dir(&self, own: &Map<String, J>) -> Option<PathBuf> {
        match typed(own, "lot_db_dir_2") {
            Some(t) => self.resolve(t),
            None => self.known.lot_dir2.clone(),
        }
    }
    pub fn second_dir(&self) -> Option<PathBuf> {
        self.spare_dir(&self.own.load())
    }

    pub fn places(&self) -> Places {
        let own = self.own.load();
        let dir = |key: &str, default: &Path| typed(&own, key).and_then(|t| self.resolve(t)).unwrap_or_else(|| default.into());
        let k = &self.known;
        let mut lot_dirs = vec![dir("lot_db_dir", &k.lot_dir)];
        lot_dirs.extend(self.spare_dir(&own).filter(|s| *s != lot_dirs[0]));
        let lot2 = k.lot_files.iter().map(|(table, name)| {
            let key = LOT_TABLES.iter().find(|(t, _)| t == table).map_or("", |(_, key)| key);
            (table.clone(), typed(&own, key).unwrap_or(name).to_string())
        }).collect();
        let konpo_file = typed(&own, "konpo_db_file").unwrap_or(&k.konpo_file).to_string();
        Places {
            master_dir: dir("master_db_dir", &k.master_dir),
            lot_dirs,
            lot2,
            konpo_dir: dir("konpo_db_dir", &k.konpo_dir),
            ls4_file2: typed(&own, "lot_db2_file_ls4").unwrap_or(&konpo_file).to_string(),
            konpo_file,
        }
    }

    pub fn lot_file(&self, table: &str) -> Option<&str> {
        self.known.lot_files.iter().find(|(t, _)| t == table).map(|(_, n)| n.as_str())
    }

    pub fn line(&self) -> String {
        match self.own.load().get("line").and_then(J::as_str) {
            Some(v) if LINES.contains(&v) => v.into(),
            _ => DEFAULT_LINE.into(),
        }
    }
    pub fn worker(&self) -> String {
        self.own.load().get("worker").and_then(J::as_str).unwrap_or("").into()
    }
    pub fn auto_import(&self) -> bool {
        self.own.load().get("auto_import_on_start").and_then(J::as_bool).unwrap_or(self.known.auto_import)
    }
}

impl Places {
    /// 第2パスのファイル名
    pub fn second_name(&self, table: &str) -> Option<&str> {
        self.lot2.iter().find(|(t, _)| t == table).map(|(_, n)| n.as_str())
    }
}

/// 第2パスのファイル名として使えない理由(使えれば空)
pub fn file_name_problem(name: &str) -> String {
    let mut bad: Vec<char> = strip(name).chars().filter(|c| BAD_FILE_CHARS.contains(*c)).collect();
    bad.sort_unstable();
    bad.dedup();
    if bad.is_empty() {
        return String::new();
    }
    let list: Vec<String> = bad.iter().map(char::to_string).collect();
    format!("ファイル名に使えない文字があります: {}(フォルダはフォルダの欄に入れてください)", list.join(" "))
}
