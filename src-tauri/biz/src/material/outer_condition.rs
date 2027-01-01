//! 「パレット種類_外径条件」の表で決める(元: `outer_condition.py`)。表があれば表、無ければプログラムの規則

use rusqlite::Connection;

use super::models::text;
use super::special_rules;
use crate::pynum::{strip, Value};
use crate::source_db::{is_already_exists_error, SourceConnection};
use crate::sqlite_toolkit::{fetch_all, Retry};

pub const TABLE: &str = "パレット種類_外径条件";

const LOCAL_DDL: &str = "CREATE TABLE IF NOT EXISTS \"パレット種類_外径条件\" (
    id            INTEGER PRIMARY KEY,
    包装仕様No    TEXT NOT NULL DEFAULT '',
    順番          INTEGER NOT NULL DEFAULT 0,
    外径_以上     REAL,
    外径_以下     REAL,
    パレット種類  TEXT NOT NULL DEFAULT '',
    備考          TEXT NOT NULL DEFAULT ''
)";
const SOURCE_DDL: &str = "CREATE TABLE \"パレット種類_外径条件\" (\"包装仕様No\" TEXT, \"順番\" INTEGER, \"外径_以上\" REAL, \"外径_以下\" REAL, \
                          \"パレット種類\" TEXT, \"備考\" TEXT)";
/// 共有に作る表の列と、いまのプログラムの規則と同じ結果になる行
pub const SOURCE_COLUMNS: [&str; 6] = ["包装仕様No", "順番", "外径_以上", "外径_以下", "パレット種類", "備考"];
type Seed = (i64, Option<f64>, f64, &'static str, &'static str);
const SEED_ROWS: [Seed; 2] = [
    (1, None, 799.99, "全面", "VBA の 外径<800"),
    (2, Some(800.0), 990.0, "強度UP", "VBA の 780〜990(780〜799 は先の条件が勝つ)"),
];
pub const SEEDS: usize = SEED_ROWS.len();

/// 共有の梱包資材マスタに表を作り、行を入れる(1つのまとまり)。ほかの PC が先に作っていたら false
pub fn create_in_source(path: &std::path::Path) -> Result<bool, String> {
    let names: Vec<String> = SOURCE_COLUMNS.iter().map(|c| format!("\"{c}\"")).collect();
    let insert = format!("INSERT INTO \"{TABLE}\" ({}) VALUES (?, ?, ?, ?, ?, ?)", names.join(", "));
    let rows = SEED_ROWS.iter().map(|(order, low, high, kind, note)| {
        let values = vec![special_rules::IZUMI_SPEC_NO.into(), (*order).into(), low.map_or(Value::Null, Value::Float), (*high).into(),
                          (*kind).into(), (*note).into()];
        (insert.clone(), values)
    });
    let all: Vec<_> = std::iter::once((SOURCE_DDL.to_string(), vec![])).chain(rows).collect();
    match SourceConnection::open(path)?.execute_all(&all) {
        Ok(()) => Ok(true),
        Err(why) if is_already_exists_error(&why) => Ok(false),
        Err(why) => Err(why),
    }
}

/// 手元の表を作る(取り込みの直前)
pub fn ensure_local(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(LOCAL_DDL)
}
/// 手元の表を消す(プログラムの規則に戻る)
pub fn drop_local(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&format!("DROP TABLE IF EXISTS \"{TABLE}\""))
}

/// 手元に表があるか。読めなければ None(「無い」と取り違えない)
pub fn present_strict(conn: &Connection) -> Option<bool> {
    let sql = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?";
    fetch_all(conn, sql, &[text(TABLE)], "outer_condition", Retry { max: 0, wait_sec: 0.0 }).map(|r| !r.is_empty())
}

pub fn present(conn: &Connection) -> bool {
    present_strict(conn).unwrap_or(false)
}

/// 外径が 以上〜以下 に入るか。空の端は「決めていない」
pub fn matches(low: &Value, high: &Value, outer: f64) -> bool {
    let end = |v: &Value| match v {
        Value::Null => None,
        Value::Text(s) => crate::pynum::py_float(s),
        other => Some(crate::vba::val(other)),
    };
    end(low).is_none_or(|l| outer >= l) && end(high).is_none_or(|h| outer <= h)
}

/// 表で決めたパレット種類。当たる行が無ければ `current` のまま。先に当たった行が勝つ
pub fn pallet_type(conn: &Connection, spec_no: &str, outer: f64, current: &str) -> String {
    let sql = format!(
        "SELECT 外径_以上, 外径_以下, パレット種類 FROM \"{TABLE}\" WHERE 包装仕様No = ? ORDER BY 順番, id");
    let rows = fetch_all(conn, &sql, &[text(strip(spec_no))], "outer_condition", Retry { max: 0, wait_sec: 0.0 });
    for row in rows.unwrap_or_default() {
        let kind = row.get("パレット種類").text_or_empty();
        if matches(row.get("外径_以上"), row.get("外径_以下"), outer) && !strip(&kind).is_empty() {
            return strip(&kind).to_string();
        }
    }
    current.to_string()
}

pub fn decide(conn: &Connection, spec_no: &str, outer: f64, current: &str) -> String {
    if present(conn) {
        pallet_type(conn, spec_no, outer, current)
    } else {
        special_rules::pallet_type_override(spec_no, outer, current).to_string()
    }
}
