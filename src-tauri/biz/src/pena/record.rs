//! 計算・印刷の記録を月ごとのファイルに足す(ペ3。元: `services/work_record.py`)。消さない。書けなくても計算・印刷は止めない

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value as J};

use super::config::Config;
use crate::log;
use crate::pynum::strip;
use crate::pyos::{expand_vars, reason};
use crate::record_file::{append as append_to, file_names};
use crate::work_record::TEST_MODE_MARK;

const LOG: &str = "modules.packing_pena_label.app.services.work_record";
const PREFIX: &str = "ペナラベル記録";
const LABELS: [(&str, &str); 15] = [
    ("title", "画面"), ("kensaNo", "検査番号"), ("sizes", "サイズ"), ("size", "サイズ"), ("weights", "1条重量"), ("weight", "1条重量"),
    ("coils", "梱包"), ("notOnLabel", "ラベルに載らない梱包"), ("sheets", "ラベル台紙"), ("labels", "枚数"), ("inputChanged", "入力が変わったまま"),
    ("material", "資材重量"), ("source", "取得元の種類"), ("readAt", "読んだ時刻"), ("changes", "変わった資材"),
];
/// 最後に書けなかった理由(この PC・設定の場所)
static PROBLEMS: Mutex<[String; 2]> = Mutex::new([String::new(), String::new()]);

/// どの PC(ライン)・誰の記録か
pub fn who(cfg: &Config) -> J {
    let mut out = json!({"pc": cfg.place.pc, "line": cfg.line_name(), "user": cfg.place.user});
    if cfg.flag("test_mode") {
        out["mode"] = json!(TEST_MODE_MARK);
    }
    out
}
pub fn versions(cfg: &Config) -> J {
    json!({"pena": cfg.place.version, "app": cfg.place.app_version, "stamp": cfg.place.code_stamp})
}

/// 書く場所(この PC, 設定の場所の中の、この PC のフォルダ)
fn folders(cfg: &Config) -> [Option<PathBuf>; 2] {
    let root = expand_vars(strip(cfg.text("record_dir")), &|k| std::env::var(k).ok());
    [Some(cfg.place.local.join("records")), (!root.is_empty()).then(|| Path::new(&root).join(&cfg.place.pc))]
}

pub fn append(cfg: &Config, entry: &Map<String, J>) {
    let when = chrono::Local::now().naive_local();
    let mut problems = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner());
    for (i, folder) in folders(cfg).into_iter().enumerate() {
        problems[i] = folder.map_or(String::new(), |folder| {
            let said = append_to(&folder, PREFIX, entry, cfg.record_format(), "pena", &LABELS, when)
                .unwrap_or_else(|e| format!("{} に書けません({})", folder.display(), reason(&e)));
            if !said.is_empty() {
                log::warn(LOG, &format!("計算・印刷の記録の控えを書けません: {said}"));
            }
            said
        });
    }
}

/// 記録の画面に出す: どこに控えを書いているか・書けていない理由
pub struct Status {
    pub local: String,
    pub shared: String,
    pub format_label: &'static str,
    pub files: Vec<String>,
    pub problems: [String; 2],
}

pub fn status(cfg: &Config) -> Status {
    let shown = |p: Option<PathBuf>| p.map_or(String::new(), |p| p.display().to_string());
    let [local, shared] = folders(cfg).map(shown);
    let format = cfg.record_format();
    let month = chrono::Local::now().format("%Y-%m").to_string();
    let problems = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Status { local, shared, format_label: format.label(), files: file_names(PREFIX, &month, format), problems }
}
