//! 梱包明細の配布設定(明5。元: `meisai/distribution.py`)。1台で決めた置き場所などを、配った先の端末でそのまま使う。
//!
//! 起動のときは**その端末に無いものだけ**読む。全ラインで共有しているもの(パスワード・右上の文字)は入れない

use std::path::PathBuf;

use serde_json::{json, Map, Value as J};

use crate::details::{Details, No, NEED_PASSWORD};
use crate::log;
use crate::log_distribution::{is_set, read_bundle, swap_folder, Bundle, SETTINGS_NAME};
use crate::pyjson::py_str;
use crate::pynum::strip;
use crate::pyos::os_error;
use crate::sqlite_toolkit::now_db_string;

const NAME: &str = "meisai.distribution";
const APPLIED: &str = "distribution_applied";
const BAD_INPUT: &str = "bad_input";
const FAILED: &str = "failed";

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Path,
    Name,
    Bool,
    Format,
}
/// 入れられるもの(設定の鍵, 画面の名前, 値の形)
const ITEMS: [(&str, &str, Shape); 15] = [
    ("lot_db_dir", "第1パス: 仕掛台帳のフォルダ(SIKALOT・SIKAHIKI・SIKAODR)", Shape::Path),
    ("konpo_db_dir", "第1パス: 梱包課共有の仕掛フォルダ(LS4LOT)", Shape::Path),
    ("konpo_db_file", "第1パス: LS4LOT の名前", Shape::Name),
    ("lot_db_dir_2", "第2パス: 仕掛4ファイルのフォルダ", Shape::Path),
    ("lot_db2_file_lot", "第2パスの名前: SIKALOT の代わり", Shape::Name),
    ("lot_db2_file_hiki", "第2パスの名前: SIKAHIKI の代わり", Shape::Name),
    ("lot_db2_file_odr", "第2パスの名前: SIKAODR の代わり", Shape::Name),
    ("lot_db2_file_ls4", "第2パスの名前: LS4LOT の代わり", Shape::Name),
    ("shared_dir", "梱包資材マスタのフォルダ（共有）", Shape::Path),
    ("history_dir", "明細の履歴のフォルダ", Shape::Path),
    ("shared_json_dir", "管理者パスワード・控えのフォルダ", Shape::Path),
    ("export_dir", "CSVの出力先", Shape::Path),
    ("record_dir", "記録の保存先フォルダー", Shape::Path),
    ("record_format", "記録ファイルの形式", Shape::Format),
    ("auto_import_on_start", "起動時の自動取り込み", Shape::Bool),
];
/// 入れないものと、その理由(黙って外さない)
const NOT_INCLUDED: [(&str, &str); 4] = [
    ("管理者パスワード", "全ラインで共有しています（梱包資材マスタのフォルダ）。そのフォルダを配れば、配った先も同じパスワードです"),
    ("紙面の右上の文字", "同じく全ラインで共有しています"),
    ("ライン名", "PC ごとに違う値です（その PC の設定で入れてください）"),
    ("テストモード", "その PC の試験のときだけ入れるものです（配った先で入ったままにしない）"),
];

pub fn labels() -> impl Iterator<Item = &'static str> {
    ITEMS.iter().map(|i| i.1)
}
fn label(key: &str) -> &str {
    ITEMS.iter().find(|i| i.0 == key).map_or(key, |i| i.1)
}
fn show(v: &J) -> String {
    match v {
        J::Bool(b) => if *b { "する" } else { "しない" }.into(),
        v => Some(py_str(v)).filter(|t| !t.is_empty()).unwrap_or_else(|| "（既定）".into()),
    }
}

/// ファイル名として使えない理由。フォルダは別の欄に入れる
pub fn file_name_problem(name: &str) -> Option<String> {
    let mut bad: Vec<char> = strip(name).chars().filter(|c| "\\/:*?\"<>|".contains(*c)).collect();
    bad.sort_unstable();
    bad.dedup();
    let list = bad.iter().map(char::to_string).collect::<Vec<_>>().join(" ");
    (!bad.is_empty()).then(|| format!("ファイル名に使えない文字があります: {list}(フォルダはフォルダの欄に入れてください)"))
}

/// 知らない鍵は None。値の形が合っていなければ理由
fn check(key: &str, value: &J) -> Option<Option<String>> {
    let shape = ITEMS.iter().find(|i| i.0 == key)?.2;
    let filled = value.as_str().is_some_and(|t| !strip(t).is_empty());
    let why = match shape {
        Shape::Path if !value.is_string() => Some("フォルダは文字で書いてください".into()),
        Shape::Path if !filled => Some("空です（既定のままにするなら、項目ごと消してください）".into()),
        Shape::Name if !filled => Some("ファイル名を文字で書いてください（1つ目と同じ名前にするなら、項目ごと消してください）".into()),
        Shape::Name => file_name_problem(value.as_str().unwrap_or("")),
        Shape::Bool if !value.is_boolean() => Some("true か false で書いてください（引用符なし）".into()),
        Shape::Format if !["csv", "jsonl", "both"].iter().any(|f| value == f) => Some("csv・jsonl・both のどれかで書いてください".into()),
        _ => None,
    };
    Some(why.map(|w| format!("{}: {w}", label(key))))
}

pub struct Distribution {
    pub dir: PathBuf,
    /// 案内の文に出す置き場所
    pub shown: String,
    pub display_name: String,
    /// 書き出した PC の名前
    pub node: String,
}

impl Distribution {
    fn load(&self) -> Result<Option<Bundle>, String> {
        read_bundle(&self.dir, "配布設定を書き出す", &check)
    }

    /// 設定画面に出す、配布設定のいま
    pub fn summary(&self, d: &Details) -> J {
        let (bundle, problem) = match self.load() {
            Ok(b) => (b, String::new()),
            Err(why) => (None, why),
        };
        let own = d.own.load();
        let items: Vec<J> = ITEMS.iter().map(|(key, label, _)| {
            let set = own.get(*key).filter(|v| is_set(Some(v)));
            json!({"key": key, "label": label, "default": true, "set": set.is_some(), "value": set.map_or("（既定のまま）".into(), show)})
        }).collect();
        let exists = bundle.is_some();
        let b = bundle.unwrap_or_default();
        json!({
            "exists": exists, "problem": problem, "skipped": b.skipped, "path": self.dir.display().to_string(), "items": items,
            "not_included": NOT_INCLUDED.iter().map(|(label, why)| json!({"label": label, "why": why})).collect::<Vec<_>>(),
            "applied_at": own.get(APPLIED).and_then(J::as_object).map_or(json!(""), |a| a.get("at").cloned().unwrap_or(json!(""))),
            "contents": b.settings.iter().map(|(k, v)| json!({"label": label(k), "value": show(v)})).collect::<Vec<_>>(),
            "created_at": b.created_at, "created_on": b.created_on,
        })
    }

    fn gate(&self, d: &Details, password: &str, what: &str) -> Result<(), No> {
        if d.verify(password) { Ok(()) } else { Err(No::new(NEED_PASSWORD, format!("配布設定を{what}には管理者パスワードが要ります。"))) }
    }

    /// この端末のいまの設定を書き出す(前の中身は置き換える)。変えていない項目は入れない
    pub fn export(&self, d: &Details, password: &str, items: &[String]) -> Result<String, No> {
        self.gate(d, password, "書き出す")?;
        let unknown: Vec<&str> = items.iter().map(String::as_str).filter(|k| !ITEMS.iter().any(|i| i.0 == *k)).collect();
        if !unknown.is_empty() {
            return Err(No::new(BAD_INPUT, format!("知らない項目です: {}", unknown.join(", "))));
        }
        if items.is_empty() {
            return Err(No::new(BAD_INPUT, "入れる項目を1つ以上選んでください。"));
        }
        let own = d.own.load_strict().map_err(|why| No::new(BAD_INPUT, format!("この端末の設定を読めないので書き出しません({why})。")))?;
        let (mut settings, mut defaults) = (Map::new(), vec![]);
        for key in items {
            match own.get(key).filter(|v| is_set(Some(v))) {
                Some(v) => {
                    settings.insert(key.clone(), v.clone());
                }
                None => defaults.push(label(key)),
            }
        }
        let defaults = defaults.join("・");
        if settings.is_empty() {
            return Err(No::new(BAD_INPUT, format!("書き出せる設定がありません（{defaults} はこの端末で変えていないため既定のままです）。")));
        }
        let names: Vec<&str> = settings.keys().map(|k| label(k)).collect();
        let at = now_db_string();
        swap_folder(&self.dir, &settings, &at, &self.node, &self.readme(&settings, &at), os_error).map_err(|why| {
            No::new(FAILED, format!("{} に書けませんでした（前の配布設定はそのままです）: {why}", self.dir.display()))
        })?;
        mark(d);
        log::info(NAME, &format!("配布設定を書き出しました: {}", names.join(", ")));
        let rest = if defaults.is_empty() { String::new() }
                   else { format!(" 既定のままなので入れていないもの（配った先も既定で動きます）: {defaults}。") };
        Ok(format!("配布設定を書き出しました（{}項目）。アプリのフォルダの「{}」に入っています。アプリのフォルダごと配ってください。{rest}",
                   names.len(), self.shown))
    }

    fn readme(&self, settings: &Map<String, J>, at: &str) -> String {
        let mut lines = vec![format!("{} 配布設定", self.display_name), String::new(), format!("作成: {at}（{}）", self.node), String::new(),
                             "このフォルダに入っているもの（設定.json）".into()];
        lines.extend(settings.iter().map(|(k, v)| format!("  {}: {}", label(k), show(v))));
        lines.extend([String::new(), "入れていないもの".into()]);
        lines.extend(NOT_INCLUDED.iter().map(|(label, why)| format!("  {label}: {why}")));
        lines.extend(["", "配った先で起きること", "  起動したときにこのフォルダを読み込みます。",
                      "  その端末にすでにある設定は、読み込みません（上書きしない）。",
                      "  揃えたいときは、設定画面の「配布設定」→「配布設定を読み込み直す」。", ""].map(String::from));
        lines.join("\r\n")
    }

    pub fn remove(&self, d: &Details, password: &str) -> Result<String, No> {
        self.gate(d, password, "消す")?;
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)
                .map_err(|e| No::new(FAILED, format!("消せませんでした: {}", os_error(&e, &self.dir))))?;
        }
        log::info(NAME, "配布設定を消しました");
        Ok("配布設定を消しました。この端末の設定はそのままです。".into())
    }

    /// (読んだもの, すでにあったので読まなかったもの)。読めない設定を「まだ無い」と取り違えて上書きしない
    fn apply(&self, d: &Details, bundle: &Bundle, overwrite: bool) -> Result<(Vec<String>, Vec<String>), No> {
        let own = d.own.load_strict().map_err(|why| {
            log::warn(NAME, &format!("この端末の設定を読めないので、配布設定を読み込みません: {why}"));
            No::new("", format!("この端末の設定を読めないので、配布設定を読み込みませんでした({why})"))
        })?;
        let (mut applied, mut kept) = (vec![], vec![]);
        for (key, value) in &bundle.settings {
            if is_set(own.get(key)) && !overwrite {
                kept.push(label(key).into());
            } else if d.own.save(&[(key, value.clone())]) {
                applied.push(label(key).into());
            }
        }
        if !applied.is_empty() {
            mark(d);
        }
        Ok((applied, kept))
    }

    /// 起動のとき。その端末に無いものだけ読む。読めなくても起動は止めない
    pub fn apply_on_start(&self, d: &Details) {
        let bundle = match self.load() {
            Ok(Some(b)) => b,
            Ok(None) => return,
            Err(why) => return log::warn(NAME, &format!("配布設定を読みません: {why}")),
        };
        if !bundle.skipped.is_empty() {
            log::warn(NAME, &format!("配布設定の一部を読みません: {}", bundle.skipped.join(" / ")));
        }
        if let Ok((applied, kept)) = self.apply(d, &bundle, false) {
            if !applied.is_empty() {
                let kept = if kept.is_empty() { "なし".into() } else { kept.join(", ") };
                log::info(NAME, &format!("配布設定を読み込みました: {}（すでにあったので読まなかったもの: {kept}）", applied.join(", ")));
                log::info("meisai.launcher", &format!("配布設定を読み込みました: {}", applied.join(", ")));
            }
        }
    }

    /// 画面から。すでにあるものも上書きする
    pub fn reapply(&self, d: &Details, password: &str) -> Result<String, No> {
        self.gate(d, password, "読み込み直す")?;
        let bundle = self.load().and_then(|b| b.ok_or_else(|| "配布設定が置かれていません。".into())).map_err(|why| No::new(BAD_INPUT, why))?;
        let (applied, _) = self.apply(d, &bundle, true)?;
        let mut message = format!("配布設定を読み込みました（{}項目: {}）。置き場所を変えたときは、「置き場所・取り込み」で取り込み直してください。",
                                  applied.len(), applied.join("・"));
        if !bundle.skipped.is_empty() {
            message += &format!(" 形が違うので読まなかったもの: {}。", bundle.skipped.join(" / "));
        }
        log::info(NAME, &format!("配布設定を読み込み直しました: {}", applied.join(", ")));
        Ok(message)
    }

    pub fn settings_file(&self) -> PathBuf {
        self.dir.join(SETTINGS_NAME)
    }
}

fn mark(d: &Details) {
    d.own.save(&[(APPLIED, json!({"at": now_db_string()}))]);
}
