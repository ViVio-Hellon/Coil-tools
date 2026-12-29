//! LS4 の仕掛ファイルの2つの形式(土2。元: `common/ls4_source.py`。仕様は `docs/仕掛ファイルの仕様.md`)

use std::collections::HashMap;

use crate::pynum::{digit, is_space, py_float, strip, trunc, Num, NumError, Value};
use crate::sqlite_toolkit::Row;

/// いままでの形式のファイル名(拡張子を除く)
pub const CLASSIC_STEM: &str = "LS4LOT";
pub const COL_LOT: &str = "ﾛｯﾄ番号";
pub const COL_TATE: &str = "当工程設計_縦割数";
pub const COL_YOKO: &str = "当工程設計_横割数";
pub const COL_BOX_TATE: &str = "BOX設計_縦割数";
pub const COL_BOX_YOKO: &str = "BOX設計_横割数";
pub const COL_START: &str = "BOX実績_作業開始_日付";
pub const COL_INNER: &str = "BOX実績_ｺｲﾙ内径";
pub const COL_THICK: &str = "BOX実績_ｺｲﾙ肉厚";
pub const COL_COUNT: &str = "BOX実績_枚本数";
/// 実績の形式で、無いと読まない列
pub const RESULTS_REQUIRED: [&str; 4] = [COL_LOT, COL_BOX_TATE, COL_BOX_YOKO, COL_START];
pub const RESULTS_OPTIONAL: [&str; 3] = [COL_INNER, COL_THICK, COL_COUNT];

/// 実績の形式か(名前が LS4LOT なら いままでの形式)
pub fn is_results_name(name: &str) -> bool {
    let stem = crate::source_db::stem_of(name);
    let stem = strip(&stem);
    !stem.is_empty() && stem.to_uppercase() != CLASSIC_STEM
}

/// `2026-10-21 00:01:56` → (2026, 10)。`/` `.` 区切りも
pub fn year_month(text: &str) -> Option<(i64, i64)> {
    let chars: Vec<char> = text.trim_start_matches(is_space).chars().collect();
    let num = |part: &[char]| part.iter().try_fold(0i64, |n, c| Some(n * 10 + digit(*c)? as i64));
    let year = num(chars.get(..4)?)?;
    if !matches!(chars.get(4)?, '-' | '/' | '.') {
        return None;
    }
    let first = num(chars.get(5..6)?)?;
    let month = chars.get(6).and_then(|c| digit(*c)).map_or(first, |d| first * 10 + d as i64);
    (1..=12).contains(&month).then_some((year, month))
}

/// 新しさ。年月、同じなら作業開始の文字(区切りは - にそろえる)。読めない日付はいちばん古い
fn start_key(row: &Row) -> ((i64, i64), String) {
    let text = row.get(COL_START).text_or_empty();
    let text = strip(&text);
    (year_month(text).unwrap_or((0, 0)), text.replace('/', "-"))
}

/// ロットごとに1行(作業開始がいちばん新しい行)。`limit` = (いまの年月, 何か月前まで)。None なら月を問わない
pub fn pick_rows(rows: &[Row], limit: Option<((i64, i64), i64)>) -> Vec<&Row> {
    let mut out: Vec<&Row> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for row in rows {
        if let Some(((y, m), back)) = limit {
            let last = y * 12 + m - 1;
            let ok = year_month(&row.get(COL_START).text_or_empty())
                .is_some_and(|(y, m)| (last - back..=last).contains(&(y * 12 + m - 1)));
            if !ok {
                continue;
            }
        }
        let lot = strip(&row.get(COL_LOT).text_or_empty()).to_string();
        if lot.is_empty() {
            continue;
        }
        match at.get(&lot) {
            Some(&i) => {
                if start_key(row) > start_key(out[i]) {
                    out[i] = row;
                }
            }
            None => {
                at.insert(lot, out.len());
                out.push(row);
            }
        }
    }
    out
}

fn number(value: &Value) -> Option<f64> {
    py_float(&value.py_str()).filter(|n| !n.is_nan())
}

/// コイル外径 = 内径 + 2 × 肉厚。どちらかが無い・0 以下なら None
pub fn outer_diameter(row: &Row) -> Option<f64> {
    let (inner, thick) = (number(row.get(COL_INNER))?, number(row.get(COL_THICK))?);
    if inner <= 0.0 || thick <= 0.0 {
        return None;
    }
    let v = inner + 2.0 * thick;
    if v.is_finite() { format!("{v:.2}").parse().ok() } else { Some(v) }
}

/// 検入数(本)= 枚本数。無ければ 横割数 × 縦割数
pub fn coil_count(row: &Row) -> Num<Option<f64>> {
    if let Some(n) = number(row.get(COL_COUNT)).filter(|n| *n > 0.0) {
        if n == trunc(n)? {
            return Ok(Some(n));
        }
    }
    let (Some(tate), Some(yoko)) = (number(row.get(COL_BOX_TATE)), number(row.get(COL_BOX_YOKO))) else {
        return Ok(None);
    };
    let whole = tate > 0.0 && yoko > 0.0 && tate == trunc(tate)? && yoko == trunc(yoko)?;
    if whole && !(tate * yoko).is_finite() {
        return Err(NumError("数が大きすぎます"));
    }
    Ok(whole.then_some(tate * yoko))
}

/// 要る列をそろえた表。`preferred` を先に見る
pub fn choose_table<'a>(tables: &'a [(String, Vec<String>)], preferred: &str) -> Option<&'a str> {
    let ready = |t: &&'a (String, Vec<String>)| missing_required(&t.1).is_empty();
    let first = tables.iter().filter(|t| t.0 == preferred).find(ready);
    first.or_else(|| tables.iter().find(ready)).map(|t| t.0.as_str())
}

pub fn missing_required(columns: &[String]) -> Vec<&'static str> {
    RESULTS_REQUIRED.into_iter().filter(|c| !columns.iter().any(|x| x == c)).collect()
}
