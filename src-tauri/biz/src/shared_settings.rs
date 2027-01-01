//! 全ラインで共有する設定を**読む**(土5。元: `meisai/shared_settings.py` の読む側)。
//!
//! 正は梱包資材マスタの表「梱包明細打ち出し」、控えは「梱包明細打ち出し.json」。
//! 書く側と、待ちすぎない仕組みは `shared_store`。
//! **ここは共有にもこの端末にも何も書かない。** 覚えておく写しは `Snapshot::cache` で返し、呼ぶ側が保存する

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value as J};

use crate::pyjson::py_str;
use crate::pynum::{py_float, strip, Value};
use crate::pyos::{is_held, os_error, read_text};
use crate::source_db;

pub const FILE_NAME: &str = "梱包明細打ち出し.json";
pub const MASTER_DB_NAME: &str = "梱包資材マスタ.sqlite3";
pub const MASTER_TABLE: &str = "梱包明細打ち出し";

/// マスタの表を読んだ結果
#[derive(Debug, Clone, Default)]
pub struct Master {
    pub path: Option<PathBuf>,
    pub table: bool,
    pub value: Option<String>,
    pub rowids: Vec<i64>,
    pub problem: String,
    pub note: String,
}

impl Master {
    pub fn state(&self) -> &'static str {
        match self {
            m if !m.problem.is_empty() => "error",
            m if m.path.is_none() => "no_file",
            m if !m.table => "no_table",
            m if m.value.is_none() => "no_row",
            _ => "ok",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub values: Map<String, J>,
    /// shared / cache(最後に読んだ写し) / none
    pub source: &'static str,
    pub problem: String,
    pub read_at: String,
    pub master: Master,
    pub json_problem: String,
    /// この端末に覚えておく写し(変わっていなければ None)
    pub cache: Option<J>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    pub json: Option<Map<String, J>>,
    pub json_problem: String,
    pub master: Master,
}

/// 控えの JSON。無ければ None
pub(crate) fn read_json(path: &Path) -> Result<Option<Map<String, J>>, String> {
    let mut last = String::new();
    for _ in 0..3 {
        match read_text(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if is_held(&e) => last = os_error(&e, path),          // ほかの端末が置き換え中
            Err(e) => return Err(format!("共有の設定(JSON)を読めません: {}", os_error(&e, path))),
            Ok(text) => match serde_json::from_str(&text) {
                Ok(J::Object(o)) => return Ok(Some(o)),
                Ok(_) => return Err(format!("共有の設定(JSON)の形が違います: {}", path.display())),
                Err(e) => last = format!("中身が壊れています: {e}"),
            },
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("共有の設定(JSON)を読めません({last}): {}", path.display()))
}

/// マスタの表を読む。読めなければ `problem`
pub(crate) fn read_master(folder: &Path) -> Master {
    let broken = |path: Option<PathBuf>, table: bool, problem: String| Master { path, table, problem, ..Master::default() };
    let path = match source_db::find_strict(folder, &[MASTER_DB_NAME]) {
        Err(e) => return broken(None, false, format!("梱包資材マスタのフォルダに届きません: {}", os_error(&e, folder))),
        Ok(None) if !source_db::folder_reachable(folder) =>
            return broken(None, false, format!("梱包資材マスタのフォルダに届きません: {}", folder.display())),
        Ok(None) => return Master::default(),
        Ok(Some(p)) => p,
    };
    let sql = format!("SELECT rowid AS __rowid, \"ID\" AS id, \"設定文字列\" AS value FROM \"{MASTER_TABLE}\"");
    let rows = match source_db::read_query(&path, &sql, &[]) {
        Ok(rows) => rows,
        Err(e) if e.to_lowercase().contains("no such table") => return Master { path: Some(path), ..Master::default() },
        Err(e) if e.to_lowercase().contains("no such column") =>
            return broken(Some(path), true, format!("表「{MASTER_TABLE}」に ID / 設定文字列 の列がありません: {e}")),
        Err(e) => return broken(Some(path), false, format!("梱包資材マスタを読めません: {e}")),
    };
    // Access から来た ID は数のことも文字のこともある
    let hits: Vec<_> = rows.iter().filter(|r| py_float(&r.get("id").py_str()) == Some(1.0)).collect();
    let Some(first) = hits.first() else {
        return Master { path: Some(path), table: true, ..Master::default() };
    };
    let value = Some(first.get("value")).filter(|v| **v != Value::Null).map(Value::py_str).filter(|v| !strip(v).is_empty());
    let rowids = hits.iter().filter_map(|r| if let Value::Int(i) = r.get("__rowid") { Some(*i) } else { None }).collect();
    let note = if hits.len() > 1 {
        format!("表「{MASTER_TABLE}」に ID=1 の行が{}行あります(上の行を使います。変えるときは全部書き換えます)", hits.len())
    } else {
        String::new()
    };
    Master { path: Some(path), table: true, value, rowids, problem: String::new(), note }
}

/// 2つを読む。共有に届かなければ理由。片方の不具合で、もう片方まで捨てない
pub(crate) fn read_all(folder: &Path, jfolder: &Path) -> Result<Found, String> {
    if !jfolder.is_dir() {
        if jfolder.parent().is_some_and(Path::is_dir) {          // まだ作っていないだけ
            let master = if folder == jfolder { Master::default() } else { read_master(folder) };
            return Ok(Found { json: None, json_problem: String::new(), master });
        }
        return Err(format!("共有フォルダに届きません: {}", jfolder.display()));
    }
    let (json, json_problem) = match read_json(&jfolder.join(FILE_NAME)) {
        Ok(j) => (j, String::new()),
        Err(why) => (None, why),
    };
    Ok(Found { json, json_problem, master: read_master(folder) })
}

/// 使う値を決める。右上の文字はマスタが正
fn compose(found: &Found) -> Map<String, J> {
    let mut values = Map::new();
    for key in ["qa_mark", "admin_password", "updated_at", "updated_by"] {
        if let Some(v) = found.json.as_ref().and_then(|j| j.get(key)) {
            values.insert(key.into(), v.clone());
        }
    }
    let has = values.get("qa_mark").is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
    let origin = if let Some(v) = &found.master.value {
        values.insert("qa_mark".into(), json!(v));
        "master"
    } else if has {
        "json"
    } else {
        values.shift_remove("qa_mark");
        "default"
    };
    values.insert("qa_origin".into(), json!(origin));
    values
}

/// 写しの「どこから読んだか」
pub(crate) fn place_key(folder: &Path, jfolder: &Path) -> String {
    if folder == jfolder { folder.display().to_string() } else { format!("{} | {}", folder.display(), jfolder.display()) }
}

/// 覚えておく写し。中身が前と同じなら None
pub(crate) fn cache_of(found: &Found, folder: &Path, jfolder: &Path, cached: &J) -> Option<J> {
    let (key, values) = (place_key(folder, jfolder), compose(found));
    let same = cached["path"] == key && cached["values"] == J::Object(values.clone());
    (!same).then(|| json!({"path": key, "values": values, "read_at": crate::sqlite_toolkit::now_db_string()}))
}

/// いまの共有の値。届かなければ、同じ場所から前に読んだ写し(`cached`)。それも無ければ空
pub fn read(folder: &Path, jfolder: &Path, cached: Option<&J>) -> Snapshot {
    settle(read_all(folder, jfolder), folder, jfolder, cached)
}

/// 読んだ結果と写しから、使う値を決める
pub(crate) fn settle(read: Result<Found, String>, folder: &Path, jfolder: &Path, cached: Option<&J>) -> Snapshot {
    let found = read.and_then(|f| {
        // マスタに値が無く、控えも読めない。既定で刷らず、最後に読んだ値を使う
        if f.master.value.is_none() && !f.json_problem.is_empty() { Err(f.json_problem) } else { Ok(f) }
    });
    let nothing = J::Null;
    let cached = cached.unwrap_or(&nothing);
    let found = match found {
        Ok(f) => f,
        Err(problem) => {
            let old = (cached["path"] == place_key(folder, jfolder)).then(|| cached["values"].as_object()).flatten();
            return match old {
                Some(values) => {
                    let read_at = if cached["read_at"].is_null() { String::new() } else { py_str(&cached["read_at"]) };
                    Snapshot { values: values.clone(), source: "cache", problem, read_at, ..Snapshot::default() }
                }
                None => Snapshot { source: "none", problem, ..Snapshot::default() },
            };
        }
    };
    // 控えを読めなかった回の値(パスワードが抜けている)で、写しを上書きしない
    let cache = if found.json_problem.is_empty() { cache_of(&found, folder, jfolder, cached) } else { None };
    Snapshot { values: compose(&found), source: "shared", problem: String::new(), read_at: crate::sqlite_toolkit::now_db_string(),
               master: found.master, json_problem: found.json_problem, cache }
}
