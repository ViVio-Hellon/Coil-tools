//! 資材マスタの編集履歴を読む(明2。元: `meisai/edit_history.py`)。書く側は設定の画面(明5)で移す

use std::path::Path;

use crate::source_db::{self, quote_identifier};
use crate::sqlite_toolkit::Row;

pub const TABLE: &str = "資材マスタ編集履歴";

#[derive(Debug, Default)]
pub struct Edits {
    pub rows: Vec<Row>,
    pub path: String,
    pub note: String,
}

/// 新しい順に `limit` 件。表が無ければ空
pub fn read(folder: &Path, master: &str, limit: i64) -> Edits {
    let Some(path) = source_db::find(folder, &[master]) else {
        return Edits { path: folder.display().to_string(), note: "梱包資材マスタがありません".into(), ..Edits::default() };
    };
    let sql = format!("SELECT * FROM {} ORDER BY rowid DESC LIMIT ?", quote_identifier(TABLE));
    let (rows, note) = match source_db::read_query(&path, &sql, &[limit.into()]) {
        Ok(rows) => (rows, String::new()),
        Err(why) if why.contains("no such table") => (vec![], String::new()),
        Err(why) => (vec![], format!("編集履歴を読めません: {why}")),
    };
    Edits { rows, path: path.display().to_string(), note }
}
