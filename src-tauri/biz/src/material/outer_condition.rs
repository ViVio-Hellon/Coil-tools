//! 「パレット種類_外径条件」の表で決める(元: `outer_condition.py`)。表があれば表、無ければプログラムの規則

use rusqlite::Connection;

use super::models::text;
use super::special_rules;
use crate::pynum::{strip, Value};
use crate::sqlite_toolkit::{fetch_all, Retry};

pub const TABLE: &str = "パレット種類_外径条件";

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
