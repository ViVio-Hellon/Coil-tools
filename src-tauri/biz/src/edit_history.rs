//! 資材マスタの編集履歴を読む(明2)・足す(明5)。元: `meisai/edit_history.py`。表は全ラインで1つ(ペナラベルも同じ表に書く)

use std::path::Path;

use crate::details::Details;
use crate::log;
use crate::pynum::Value;
use crate::source_db::{self, quote_identifier, SourceConnection};
use crate::sqlite_toolkit::{now_db_string, Row};
use crate::work_record::TEST_MODE_MARK;

const NAME: &str = "meisai.edit_history";
const COLUMNS: [&str; 12] = ["日時", "PC", "ライン", "利用者", "表", "行", "行の名前", "操作", "列", "前", "後", "モード"];
/// 値を残さない欄(管理者パスワード)
const HIDDEN: &str = "(伏せる)";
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

/// 表と列をそろえて、1行足す
fn add(path: &Path, row: [&str; 12]) -> Result<(), String> {
    let (conn, table) = (SourceConnection::open(path)?, quote_identifier(TABLE));
    let columns: Vec<String> = COLUMNS.iter().map(|c| format!("{} TEXT", quote_identifier(c))).collect();
    conn.execute(&format!("CREATE TABLE IF NOT EXISTS {table} ({})", columns.join(", ")), &[])?;
    let have: Vec<String> = conn.query(&format!("PRAGMA table_info({table})"), &[])?.iter().map(|r| r.get("name").py_str()).collect();
    for (name, column) in COLUMNS.iter().zip(&columns).filter(|(n, _)| !have.iter().any(|h| h == *n)) {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column}"), &[]).map_err(|e| format!("{name}: {e}"))?;
    }
    let values: Vec<(&str, Value)> = COLUMNS.into_iter().zip(row.map(Value::from)).collect();
    conn.insert(TABLE, &values).map(drop)
}

impl Details {
    /// 何を・何から何に変えたか。**書けなくても変更は止めない**(もう済んでいる)
    pub fn note_edit(&self, table: &str, row: &str, name: &str, action: &str, (column, before, after): (&str, &str, &str)) {
        if before != after {
            self.add_edit([table, row, name, action, column, before, after]);
        }
    }
    /// 値を残さない変更(管理者パスワード)
    pub fn note_secret(&self, table: &str, row: &str, name: &str, action: &str, column: &str) {
        self.add_edit([table, row, name, action, column, HIDDEN, HIDDEN]);
    }
    fn add_edit(&self, [table, row, name, action, column, before, after]: [&str; 7]) {
        let Some(path) = source_db::find(&self.shared_dir(), &[&self.master_db]) else {
            return log::warn(NAME, &format!("梱包資材マスタが無いので編集履歴を書けません: {table} {action} {name}"));
        };
        let (at, line, mode) = (now_db_string(), self.text("line_name"), if self.test_mode() { TEST_MODE_MARK } else { "" });
        match add(&path, [&at, &self.pc, &line, &self.login, table, row, name, action, column, before, after, mode]) {
            Ok(()) => log::info(NAME, &format!("編集履歴を書きました: {table} {name} {action}(1行)")),
            Err(why) => log::warn(NAME, &format!("編集履歴を書けません(変更は済んでいます): {why}")),
        }
    }
}
