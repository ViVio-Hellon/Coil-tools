//! 実績の形式のファイル(名前が LS4LOT 以外)から、コイル外径と検入数を取る(元: `coil_results.py`)
//!
//! 第1パスで空の項目だけ、第2パスの同じロットの行で埋める(値のある項目は上書きしない)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::config::Places;
use super::data_sync::{shown, source_stamp, Sync, TableResult};
use crate::data_sync::same_file;
use crate::log;
use crate::ls4_source::{choose_table, coil_count, is_results_name, missing_required, outer_diameter, pick_rows, COL_INNER, COL_LOT, COL_START, COL_THICK};
use crate::master_browse::commas;
use crate::pynum::{py_float, strip, Value};
use crate::source_copy::file_name;
use crate::source_db::{find_named, read_table, table_columns, table_names};
use crate::sqlite_toolkit::{error_text, Row};

const NAME: &str = "coil_tool.coil_results";
pub const TABLE: &str = "コイル実績";
pub const SECOND_NOTE: &str = "コイル実績(第2パス)";

/// 読むファイル(第1パス → 第2パス)
pub fn sources(places: &Places) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    let both = [(Some(&places.konpo_dir), &places.konpo_file), (places.lot_dirs.get(1), &places.ls4_file2)];
    for path in both.into_iter().filter(|(_, n)| is_results_name(n)).filter_map(|(dir, name)| find_named(dir?, name)) {
        if !out.iter().any(|p| same_file(p, &path)) {
            out.push(path);
        }
    }
    out
}
pub fn wanted(places: &Places) -> bool {
    is_results_name(&places.konpo_file) || (places.lot_dirs.len() > 1 && is_results_name(&places.ls4_file2))
}

type Tables = Vec<(String, Vec<String>)>;
fn best_missing(tables: &Tables) -> Vec<&'static str> {
    let best = tables.iter().find(|t| t.0 == "仕掛" && !t.1.is_empty()).or(tables.first());
    missing_required(best.map_or(&[], |t| &t.1))
}

/// 設定の「確かめる」用。読めなければ空
pub fn missing_columns(path: &Path) -> Vec<&'static str> {
    let tables: Tables = table_names(path).unwrap_or_default().into_iter().map(|t| {
        let columns = table_columns(path, &t).unwrap_or_default();
        (t, columns)
    }).collect();
    if tables.is_empty() || choose_table(&tables, "仕掛").is_some() { vec![] } else { best_missing(&tables) }
}

enum NotRead {
    /// 読めたが、実績の形式の列が無い
    Columns(String),
    Failed(String),
}

/// ロットごとにいちばん新しい行と、ファイルの全行数
fn read_rows(path: &Path) -> Result<(Vec<Row>, usize), NotRead> {
    let mut tables: Tables = vec![];
    for t in table_names(path).map_err(NotRead::Failed)? {
        let columns = table_columns(path, &t).map_err(NotRead::Failed)?;
        tables.push((t, columns));
    }
    let Some(picked) = choose_table(&tables, "仕掛") else {
        return Err(NotRead::Columns(format!("{} に実績の形式の列がありません: {}", file_name(path), best_missing(&tables).join(", "))));
    };
    let rows = read_table(path, picked).map_err(NotRead::Failed)?;
    Ok((pick_rows(&rows, None).into_iter().cloned().collect(), rows.len()))
}

struct Entry {
    inner: Option<f64>,
    thick: Option<f64>,
    outer: Option<f64>,
    count: Option<i64>,
    start: String,
    source: String,
}
impl Entry {
    fn new(row: &Row, path: &Path) -> Self {
        let num = |k: &str| if *row.get(k) == Value::Null { None } else { py_float(&row.get(k).py_str()) };
        let count = coil_count(row).unwrap_or_else(|e| panic!("{}", String::from(e)));
        Self {
            inner: num(COL_INNER), thick: num(COL_THICK), outer: outer_diameter(row), count: count.map(|n| n as i64),
            start: row.get(COL_START).text_or_empty(), source: shown(path),
        }
    }
    /// 空だった外径・検入数だけ埋める
    fn fill_from(&mut self, row: &Row, path: &Path) -> bool {
        let other = Self::new(row, path);
        let mut took = vec![];
        if self.outer.is_none() && other.outer.is_some() {
            (self.inner, self.thick, self.outer) = (other.inner, other.thick, other.outer);
            took.push("外径");
        }
        if self.count.is_none() && other.count.is_some() {
            self.count = other.count;
            took.push("検入数");
        }
        if !took.is_empty() {
            self.source = format!("{} ({}は {})", self.source, took.join("・"), shown(path));
        }
        !took.is_empty()
    }
}

/// 読む設定でなければ None(画面の結果に出さない)
pub fn import(sync: &Sync, conn: &Connection, places: &Places) -> Option<TableResult> {
    if !wanted(places) {
        return None;
    }
    let files = sources(places);
    let Some(first) = files.first() else {
        let second = if places.lot_dirs.len() > 1 { format!(" / 第2パスに {}", places.ls4_file2) } else { String::new() };
        return Some(TableResult::failed(TABLE, None, format!("実績の形式のファイルが見つかりません: {} に {}{second}",
                                                             places.konpo_dir.display(), places.konpo_file)));
    };
    let mut stamps: Vec<String> = files.iter().map(|p| source_stamp(p)).collect();
    let (mut merged, mut at): (Vec<(String, Entry)>, HashMap<String, usize>) = Default::default();
    let (mut filled, mut notes, mut errors) = (0, vec![], vec![]);
    for (i, path) in files.iter().enumerate() {
        let (rows, total) = match read_rows(path) {
            Ok(got) => got,
            Err(why) => {
                let why = match why {
                    NotRead::Columns(w) => w,
                    NotRead::Failed(w) => {
                        stamps[i].clear();                   // 読めないことを「取り込み済み」にしない
                        w
                    }
                };
                notes.push(format!("{} を読めません: {why}", file_name(path)));
                errors.push(why);
                continue;
            }
        };
        let mut added = 0;
        for row in &rows {
            let lot = strip(&row.get(COL_LOT).text_or_empty()).to_string();
            if lot.is_empty() {
                continue;
            }
            match at.get(&lot) {
                Some(&n) => filled += i64::from(merged[n].1.fill_from(row, path)),
                None => {
                    at.insert(lot.clone(), merged.len());
                    merged.push((lot, Entry::new(row, path)));
                    added += 1;
                }
            }
        }
        notes.push(format!("{}: 月を問わず、ロットごとにいちばん新しい行 {}ロット(全 {}行){}", file_name(path), commas(added), commas(total as i64),
                           if i > 0 { "を第2パスから足しました" } else { "" }));
    }
    if filled > 0 {
        notes.push(format!("第1パスで外径・検入数が空だった {}ロットを第2パスで埋めました", commas(filled)));
    }
    if errors.len() == files.len() {
        return Some(TableResult::failed(TABLE, Some(first), errors.join(" / ")));
    }
    let write = || -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute(&format!("DELETE FROM {TABLE}"), [])?;
        let mut add = tx.prepare(&format!("INSERT INTO {TABLE} (ロット番号, 内径, 肉厚, 外径, 枚本数, 作業開始, 元ファイル) VALUES (?, ?, ?, ?, ?, ?, ?)"))?;
        for (lot, e) in &merged {
            add.execute(rusqlite::params![lot, e.inner, e.thick, e.outer, e.count, e.start, e.source])?;
        }
        drop(add);
        Sync::record_in(&tx, TABLE, first, merged.len() as i64, &stamps[0])?;
        if let Some(second) = files.get(1) {
            Sync::record_in(&tx, SECOND_NOTE, second, 0, &stamps[1])?;
        }
        tx.commit()
    };
    if let Err(e) = write() {
        log::error(NAME, &format!("コイル実績の取り込みに失敗: {}", error_text(&e)));
        return Some(TableResult::failed(TABLE, Some(first), error_text(&e)));
    }
    sync.bump();
    log::info(NAME, &format!("コイル実績: {} ロット ({})", merged.len(), notes.join(" / ")));
    Some(TableResult { table: TABLE.into(), ok: true, rows: merged.len() as i64, source: shown(first), note: notes.join("・"), ..Default::default() })
}

fn one<T: rusqlite::types::FromSql>(conn: &Connection, column: &str, lot: &str) -> Option<T> {
    let sql = format!("SELECT {column} FROM {TABLE} WHERE ロット番号 = ?");
    conn.query_row(&sql, [strip(lot)], |r| r.get::<_, Option<T>>(0)).ok().flatten()
}
/// 検入数(本)。無ければ手で入れる
pub fn count_for(conn: &Connection, lot: &str) -> Option<i64> {
    one::<i64>(conn, "枚本数", lot).filter(|n| *n > 0)
}
/// コイル外径。無ければ受注の外径 MAX を使う
pub fn outer_for(conn: &Connection, lot: &str) -> Option<f64> {
    one::<f64>(conn, "外径", lot).filter(|v| *v > 0.0)
}
