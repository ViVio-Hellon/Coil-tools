//! 配布設定の「共通(ログ)」(土4。元: `common/log_distribution.py`・`dist_settings.py`)。
//!
//! 1台で決めた出力先・残す日数を `配布設定\common\` に書き出し、配った先は起動時に**無い項目だけ**読む。
//! パスワードの照合は呼ぶ側がする

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as J};

use crate::local_settings::{self as ls, KEY_LOG_DIR, KEY_LOG_KEEP_DAYS, LOG_KEEP_DAYS_MAX, LOG_KEEP_DAYS_MIN};
use crate::pyjson::{dumps_indent, py_str};
use crate::pynum::strip;
use crate::pyos::{os_error, os_text, realpath, write_text};
use crate::source_copy::with_suffix;

pub const SETTINGS_NAME: &str = "設定.json";
const README_NAME: &str = "はじめに読む.txt";
const FORMAT: i64 = 1;
const KEY_APPLIED: &str = "distribution_applied";
const ITEMS: [(&str, &str); 2] = [(KEY_LOG_DIR, "ログの出力先"), (KEY_LOG_KEEP_DAYS, "ログとエラーの記録を残す日数")];
const MAX_DIR_LENGTH: usize = 400;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub ok: bool,
    pub message: String,
    /// bad_input / failed
    pub reason: &'static str,
    pub applied: Vec<String>,
    /// すでにあったので読まなかったもの
    pub kept: Vec<String>,
}

impl Outcome {
    fn no(message: String, reason: &'static str) -> Self {
        Self { message, reason, ..Self::default() }
    }
}

/// 置いてある配布設定
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bundle {
    pub settings: Map<String, J>,
    pub created_at: String,
    pub created_on: String,
    pub skipped: Vec<String>,
}

pub struct Distribution {
    pub dir: PathBuf,
    pub app_root: PathBuf,
    /// 統合アプリの設定ファイル
    pub settings: PathBuf,
    pub tool_id: String,
    /// 書き出した PC の名前
    pub node: String,
}

/// 入れる項目の呼び名
pub fn labels() -> impl Iterator<Item = &'static str> {
    ITEMS.iter().map(|i| i.1)
}
pub fn label(key: &str) -> &str {
    ITEMS.iter().find(|(k, _)| *k == key).map_or(key, |(_, l)| l)
}

/// 値が入っているか(空の文字は入っていない)
pub fn is_set(value: Option<&J>) -> bool {
    match value {
        None | Some(J::Null) => false,
        Some(J::String(s)) => !strip(s).is_empty(),
        _ => true,
    }
}

/// 形が合っていなければ理由
fn check(key: &str, value: &J) -> Option<String> {
    if key == KEY_LOG_DIR {
        let text = value.as_str().map_or("", strip);
        if text.is_empty() {
            return Some("フォルダを文字で書いてください（既定のままにするなら、項目ごと消してください）".into());
        }
        if text.chars().count() > MAX_DIR_LENGTH {
            return Some(format!("長すぎます（{MAX_DIR_LENGTH} 文字まで）"));
        }
    }
    if key == KEY_LOG_KEEP_DAYS {
        if !(value.is_i64() || value.is_u64()) {
            return Some("日数は数字で書いてください（引用符なし）".into());
        }
        if !value.as_i64().is_some_and(|d| (LOG_KEEP_DAYS_MIN..=LOG_KEEP_DAYS_MAX).contains(&d)) {
            return Some(format!("{LOG_KEEP_DAYS_MIN}〜{LOG_KEEP_DAYS_MAX} 日で書いてください"));
        }
    }
    None
}

fn show(key: &str, value: &J) -> String {
    if key == KEY_LOG_KEEP_DAYS { format!("{} 日", py_str(value)) } else { py_str(value) }
}

fn trimmed(value: &J) -> J {
    value.as_str().map_or_else(|| value.clone(), |s| json!(strip(s)))
}

fn now() -> String {
    crate::sqlite_toolkit::now_db_string()
}

fn previous(dir: &Path) -> PathBuf {
    with_suffix(dir, ".前")
}

/// 置いてある配布設定を読む。`check` は、知らない鍵なら None、形が違えば理由(どの項目か付き)
pub(crate) fn read_bundle(dir: &Path, button: &str, check: &dyn Fn(&str, &J) -> Option<Option<String>>) -> Result<Option<Bundle>, String> {
    let again = "書き出し直してください。";
    let path = dir.join(SETTINGS_NAME);
    if !path.is_file() {
        if dir.is_dir() {
            let name = crate::source_copy::file_name(dir);
            return Err(format!("{name} フォルダはありますが、{SETTINGS_NAME} がありません。"));
        }
        if previous(dir).join(SETTINGS_NAME).is_file() {
            return Err(format!("前回の書き出しが途中で止まりました。前の配布設定は {} に残っています。\
                                もう一度「{button}」を押してください。", previous(dir).display()));
        }
        return Ok(None);
    }
    let unread = |why: String| format!("{SETTINGS_NAME} を読めません（{why}）。{again}");
    let text = std::fs::read_to_string(&path).map_err(|e| unread(os_error(&e, &path)))?;
    let data: J = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| unread(e.to_string()))?;
    let format = data.get("format");
    if !(format.and_then(J::as_f64) == Some(FORMAT as f64) || format == Some(&J::Bool(true))) {
        return Err(format!("{SETTINGS_NAME} の形が違います（format が {FORMAT} ではありません）。{again}"));
    }
    let empty = Map::new();
    let raw = match data.get("settings") {
        Some(J::Object(o)) => o,
        None | Some(J::Null | J::Bool(false)) => &empty,
        Some(v) if v.as_str() == Some("") || v.as_f64() == Some(0.0) || v.as_array().is_some_and(Vec::is_empty) => &empty,
        _ => return Err(format!("{SETTINGS_NAME} の settings の形が違います。{again}")),
    };
    let mut out = Bundle::default();
    for (key, value) in raw.iter() {
        match check(key, value) {
            None => {}                                       // 知らない鍵は捨てる
            Some(Some(why)) => out.skipped.push(why),
            Some(None) => {
                out.settings.insert(key.clone(), trimmed(value));
            }
        }
    }
    if out.settings.is_empty() {
        let skipped = if out.skipped.is_empty() { String::new() }
                      else { format!("（読まなかったもの: {}）", out.skipped.join(" / ")) };
        return Err(format!("入っている項目がありません{skipped}。{again}"));
    }
    out.created_at = data.get("created_at").map_or(String::new(), py_str);
    out.created_on = data.get("created_on").map_or(String::new(), py_str);
    Ok(Some(out))
}

/// 入れ替える。作ってから、前のものをよけ、新しいものを置き、よけたものを消す。**失敗しても前のものを壊さない**
pub(crate) fn swap_folder(dir: &Path, settings: &Map<String, J>, at: &str, node: &str, readme: &str) -> Result<(), String> {
    let (staging, previous) = (with_suffix(dir, ".作成中"), previous(dir));
    let said = |e: io::Error| e.to_string();
    if !dir.exists() && previous.exists() {
        crate::pyos::rename(&previous, dir).map_err(said)?;   // 前回ここで止まっていたら、まず戻す
    }
    let _ = std::fs::remove_dir_all(&staging);
    let run = || -> Result<(), String> {
        crate::pyos::make_dirs(&staging).map_err(said)?;
        let meta = json!({"format": FORMAT, "created_at": at, "created_on": node, "settings": settings});
        write_text(&staging.join(SETTINGS_NAME), &dumps_indent(&meta, 2)).map_err(said)?;
        let readme = format!("\u{feff}{}", os_text(readme));
        crate::pyos::opened(std::fs::write(staging.join(README_NAME), readme), &staging.join(README_NAME)).map_err(said)?;
        let _ = std::fs::remove_dir_all(&previous);
        let moved = dir.exists();
        if moved {
            crate::pyos::rename(dir, &previous).map_err(said)?;
        }
        crate::pyos::rename(&staging, dir).map_err(|e| {
            let text = e.to_string();
            match moved.then(|| crate::pyos::rename(&previous, dir)) {
                Some(Err(again)) => format!("{text}。前の配布設定は {} に残っています（戻せませんでした: {}）",
                                            previous.display(), again),
                _ => text,
            }
        })
    };
    let done = run();
    let _ = std::fs::remove_dir_all(&staging);
    if done.is_ok() {
        let _ = std::fs::remove_dir_all(&previous);
    }
    done
}

impl Distribution {
    /// 案内の文に出す置き場所。ツールのフォルダの中なら、そこからの道
    fn place(&self) -> String {
        match realpath(&self.dir).strip_prefix(realpath(&self.app_root)) {
            Ok(rel) => rel.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\\"),
            Err(_) => self.dir.display().to_string(),
        }
    }
    /// 置いてある配布設定。無ければ `Ok(None)`、読めなければ理由
    pub fn load(&self) -> Result<Option<Bundle>, String> {
        read_bundle(&self.dir, "配布設定に書き出す", &|key, value| {
            ITEMS.iter().any(|(k, _)| *k == key).then(|| check(key, value).map(|why| format!("{}: {why}", label(key))))
        })
    }

    /// 画面に出す、いまの様子。`shown` は置き場所の見せ方
    pub fn summary(&self, shown: &str) -> Map<String, J> {
        let (bundle, problem) = match self.load() {
            Ok(b) => (b, String::new()),
            Err(why) => (None, why),
        };
        let current = ls::load(&self.settings);
        let items: Vec<J> = ITEMS.iter().map(|(key, name)| {
            let value = current.get(*key).filter(|v| is_set(Some(v)));
            json!({"key": key, "label": name, "set": value.is_some(), "value": value.map_or("（既定のまま）".into(), |v| show(key, v))})
        }).collect();
        let exists = bundle.is_some();
        let b = bundle.unwrap_or_default();
        let contents: Vec<J> = b.settings.iter().map(|(k, v)| json!({"label": label(k), "value": show(k, v)})).collect();
        let out = json!({"exists": exists, "problem": problem, "skipped": b.skipped, "path": self.dir.display().to_string(), "where": shown, "items": items,
                         "applied_at": current.get(KEY_APPLIED).and_then(|a| a.get("at")).cloned().unwrap_or(json!("")), "contents": contents,
                         "created_at": b.created_at, "created_on": b.created_on});
        if let J::Object(o) = out { o } else { Map::new() }
    }

    /// この PC のいまの設定を書き出す(前の中身は置き換える)
    pub fn export(&self) -> Outcome {
        let current = ls::load(&self.settings);
        let (mut settings, mut defaults) = (Map::new(), Vec::new());
        for (key, name) in ITEMS {
            match current.get(key).filter(|v| is_set(Some(v)) && check(key, v).is_none()) {
                Some(v) => {
                    settings.insert(key.into(), trimmed(v));
                }
                None => defaults.push(name),
            }
        }
        if settings.is_empty() {
            return Outcome::no(format!("書き出せる設定がありません（{} はこのPCで変えていないため既定のままです）。\
                                        先に出力先を保存してください。", defaults.join("・")), "bad_input");
        }
        let at = now();
        let names: Vec<String> = settings.keys().map(|k| label(k).to_string()).collect();
        if let Err(why) = swap_folder(&self.dir, &settings, &at, &self.node, &self.readme(&settings, &at)) {
            return Outcome::no(format!("{} に書けませんでした（前の配布設定はそのままです）: {why}", self.dir.display()), "failed");
        }
        self.mark();
        let mut message = format!("配布設定に書き出しました（{}）。アプリのフォルダの「{}」に入っています。\
                                   アプリのフォルダごと配ってください。", names.join("・"), self.place());
        if !defaults.is_empty() {
            message += &format!(" 既定のままなので入れていないもの（配った先も既定）: {}。", defaults.join("・"));
        }
        Outcome { ok: true, message, applied: names, ..Outcome::default() }
    }

    /// 「はじめに読む.txt」の文
    pub fn readme(&self, settings: &Map<String, J>, at: &str) -> String {
        let id = &self.tool_id;
        let mut lines = vec!["コイル梱包ツール 配布設定（共通: ログ）".to_string(), String::new(),
                             format!("作成: {at}（{}）", self.node), String::new(),
                             "このフォルダに入っているもの（設定.json）".into()];
        lines.extend(settings.iter().map(|(k, v)| format!("  {}: {}", label(k), show(k, v))));
        lines.extend([
            String::new(),
            format!("ログの出力先に共有フォルダを指すと、その下にツールIDのフォルダ(<出力先>\\{id}\\)を作って書きます。\
                     ファイル名は {id}_<PC名>_<日付>.log(PC名が入るので、何台もが同じファイルに書きません)。"),
            String::new(), "配った先で起きること".into(),
            "  起動したときにこのフォルダを読み込みます。".into(),
            "  そのPCですでに設定してある項目は、読み込みません（上書きしない）。".into(),
            "  揃えたいときは、上の帯の「ログ」→「出力先の設定」→「配布設定を読み込み直す」。".into(),
            String::new(),
        ]);
        lines.join("\r\n")
    }

    pub fn remove(&self) -> Outcome {
        match crate::pyos::remove_tree(&self.dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Outcome::no(format!("消せませんでした: {e}"), "failed"),
            _ => Outcome { ok: true, message: "配布設定（共通）を消しました。このPCの設定はそのままです。".into(), ..Outcome::default() },
        }
    }

    fn mark(&self) {
        let _ = ls::save(&self.settings, KEY_APPLIED, json!({"at": now()}));   // 画面に出すだけの印
    }

    fn apply(&self, bundle: &Bundle, overwrite: bool) -> Result<Outcome, String> {
        let mut out = Outcome { ok: true, ..Outcome::default() };
        let current = ls::load_strict(&self.settings)?;
        for (key, value) in &bundle.settings {
            if is_set(current.get(key)) && !overwrite {
                out.kept.push(label(key).into());
                continue;
            }
            ls::save(&self.settings, key, value.clone())?;
            out.applied.push(label(key).into());
        }
        if !out.applied.is_empty() {
            self.mark();
        }
        Ok(out)
    }

    /// 起動時。この PC に無いものだけ読む。書けなくても起動は止めない
    pub fn apply_on_start(&self) -> Outcome {
        let bundle = match self.load() {
            Ok(Some(b)) => b,
            Ok(None) => return Outcome { ok: true, ..Outcome::default() },
            Err(why) => return Outcome::no(why, ""),
        };
        self.apply(&bundle, false).map_or_else(unwritten, |mut out| {
            if !bundle.skipped.is_empty() {
                out.message = format!("形が違うので読まなかったもの: {}", bundle.skipped.join(" / "));
            }
            out
        })
    }

    /// 画面から。すでにあるものも上書きする
    pub fn reapply(&self) -> Outcome {
        let bundle = match self.load() {
            Ok(Some(b)) => b,
            Ok(None) => return Outcome::no("配布設定（共通）が置かれていません。".into(), "bad_input"),
            Err(why) => return Outcome::no(why, "bad_input"),
        };
        self.apply(&bundle, true).map_or_else(unwritten, |mut out| {
            out.message = format!("配布設定を読み込みました（{}）。", out.applied.join("・"));
            if !bundle.skipped.is_empty() {
                out.message += &format!(" 形が違うので読まなかったもの: {}。", bundle.skipped.join(" / "));
            }
            out
        })
    }
}

fn unwritten(why: String) -> Outcome {
    Outcome::no(format!("このPCの設定に書けませんでした: {why}"), "failed")
}

/// 置き場所の既定(`<ツール>\配布設定\common`)
pub fn default_dir(app_root: &Path) -> PathBuf {
    app_root.join("配布設定").join("common")
}
