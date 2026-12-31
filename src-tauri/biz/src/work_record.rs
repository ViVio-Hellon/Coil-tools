//! 作業の記録を書く(明5。元: `meisai/work_record.py` の書く側)。月ごとのファイルへ足すだけ。消さない・書き換えない。
//!
//! **書けなくても出力・印刷は止めない**(理由はログと記録の画面に出す)

use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Map, Value as J};

use crate::details::Details;
use crate::log;
use crate::pyos::reason;
use crate::record_file::{append, file_names, Format};
use crate::records::PREFIX;

const NAME: &str = "meisai.work_record";
pub const TEST_MODE_MARK: &str = "テストモード";
const LABELS: [(&str, &str); 8] = [("lot", "ロット"), ("no", "No"), ("nos", "No"), ("seq", "副番"), ("what", "項目"), ("value", "値"),
                                   ("weights", "重量"), ("title", "画面")];
/// 最後に書けなかった理由(この PC・設定の場所)。書くのは1つずつ
static PROBLEMS: Mutex<[String; 2]> = Mutex::new([String::new(), String::new()]);

impl Details {
    /// **文字の "false" は切**(手で直した設定ファイル)
    pub fn test_mode(&self) -> bool {
        self.get("test_mode") == J::Bool(true)
    }
    pub fn record_format(&self) -> Format {
        Format::from_setting(&self.text("record_format"))
    }
    /// PC 名をフォルダの名前に使える形にする
    pub fn pc_folder(&self) -> String {
        let name: String = self.pc.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
        let name = crate::pynum::strip(&name);
        if name.is_empty() { "PC".into() } else { name.into() }
    }
    /// 設定の「記録の保存先フォルダー」の中の、この PC のフォルダ。(場所, 設定はあるが読めない)
    fn record_place(&self) -> (Option<PathBuf>, bool) {
        let typed = !self.text("record_dir").is_empty();
        let place = self.place("record_dir").map(|p| p.join(self.pc_folder()));
        let broken = typed && place.is_none();
        if broken {
            log::warn(NAME, "記録の保存先フォルダーが読めません: 道が空です");
        }
        (place, broken)
    }

    pub fn record(&self, kind: &str, payload: &J) {
        let when = chrono::Local::now().naive_local();
        let mut entry = Map::new();
        entry.insert("at".into(), json!(when.format("%Y-%m-%d %H:%M:%S").to_string()));
        entry.insert("kind".into(), json!(kind));
        entry.extend(payload.as_object().cloned().unwrap_or_default());
        entry.insert("version".into(), json!({"details": self.version, "app": self.app_version}));
        let mut who = json!({"pc": self.pc, "line": self.text("line_name"), "user": self.login});
        if self.test_mode() {
            who["mode"] = json!(TEST_MODE_MARK);
        }
        entry.insert("who".into(), who);
        let format = self.record_format();
        {
            let mut problems = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner());
            let (shared, broken) = self.record_place();
            for (i, folder) in [Some(self.records.clone()), shared].into_iter().enumerate() {
                problems[i] = match folder {
                    None if broken => "記録の保存先フォルダーが読めません".into(),
                    None => String::new(),
                    Some(folder) => {
                        let said = append(&folder, PREFIX, &entry, format, "details", &LABELS, when)
                            .unwrap_or_else(|e| format!("{} に書けません({})", folder.display(), reason(&e)));
                        if !said.is_empty() {
                            log::warn(NAME, &format!("作業の記録の控えを書けません: {said}"));
                        }
                        said
                    }
                };
            }
        }
        log::info(NAME, &format!("[記録] {kind} {}", crate::pyjson::dumps(payload)));
    }

    /// どこに書いているか・書けていない理由
    pub fn record_status(&self) -> J {
        let (shared, _) = self.record_place();
        let format = self.record_format();
        let month = chrono::Local::now().format("%Y-%m").to_string();
        let problems = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "local": self.records.display().to_string(), "shared": shared.map_or(String::new(), |p| p.display().to_string()),
            "shared_setting": self.text("record_dir"), "format": format.value(), "format_label": format.label(),
            "files": file_names(PREFIX, &month, format), "local_problem": problems[0], "shared_problem": problems[1],
        })
    }
}
