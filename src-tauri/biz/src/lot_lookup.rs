//! ロット番号から、検査番号(仕掛ロットなど)とコイル外径(LS4)を引く(ペ3。元: `meisai/lot_lookup.py`)。列で読む。
//!
//! 検査番号は 仕掛ロット → 仕掛引当 → 仕掛当工程(それぞれ第1パス → 第2パス)、外径は 仕掛当工程の第2パス → 第1パス。
//! **第1パスが読めないとき、すぐ第2パスへ移らない**: 3回見る・読み直す。だめなら、前に写した第1パスの中身

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value as J};
use unicode_normalization::UnicodeNormalization;

use crate::data_sync::{of, same_file, Sources};
use crate::log;
use crate::ls4_source::{outer_diameter, COL_INNER, COL_LOT, COL_START, COL_THICK};
use crate::pynum::{strip, Value};
use crate::source_copy::{self, file_name};
use crate::source_db::{self, file_stamp, locator, stem_of, SUFFIXES};
use crate::sqlite_toolkit::Row;

const LOG: &str = "meisai.lot_lookup";
const KENSA_EXACT: [&str; 2] = ["検査番号", "検査NO"];
const KENSA_PARTS: [&str; 4] = ["検査番号", "検査NO", "検番", "ケンサ"];
const KENSA_TABLES: [&str; 3] = ["仕掛ロット", "仕掛引当", "仕掛当工程"];
const OUTER_TABLE: &str = "仕掛当工程";

/// 引けたもの
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lookup {
    pub found: bool,
    pub lot: String,
    pub kensa: String,
    pub kensa_file: String,
    pub outer: Option<f64>,
    pub inner: Value,
    pub thick: Value,
    pub file: String,
    pub notes: Vec<String>,
    pub reason: String,
}

fn cell(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Int(i) => json!(i),
        Value::Float(f) => json!(f),
        other => json!(other.py_str()),
    }
}

impl Lookup {
    pub fn to_json(&self) -> J {
        json!({"found": self.found, "lot": self.lot, "kensa": self.kensa, "kensa_file": self.kensa_file, "outer": self.outer,
               "inner": cell(&self.inner), "thick": cell(&self.thick), "file": self.file, "notes": self.notes, "reason": self.reason})
    }
    fn note(&mut self, text: String) {
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }
}

fn norm(name: &str) -> String {
    name.nfkc().collect::<String>().to_uppercase()
}

/// 検査番号の列の名前
pub fn kensa_column(columns: &[String]) -> Option<&String> {
    let exact = KENSA_EXACT.iter().find_map(|want| columns.iter().find(|c| norm(c) == *want));
    exact.or_else(|| KENSA_PARTS.iter().find_map(|part| columns.iter().find(|c| norm(c).contains(part))))
}

/// 検査番号として使える値(大文字)。空・0 だけ(まだ番号が無い)なら空
pub fn kensa_value(v: &Value) -> String {
    let text = text_of(v).to_uppercase();
    if text.chars().all(|c| c == '0') { String::new() } else { text }
}
fn text_of(v: &Value) -> String {
    if *v == Value::Null { String::new() } else { strip(&v.py_str()).into() }
}

/// その表のファイル(第1パス → 第2パス)。取り込みで読むものと同じ
fn files_of(src: &Sources, table: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = of(&src.find(), table).cloned().into_iter().collect();
    if let Some(second) = of(&src.find_second(), table).filter(|p| !out.iter().any(|o| same_file(o, p))) {
        out.push(second.clone());
    }
    out
}

/// 第1パスに届かないとき、先に読む「前に写した第1パスの中身」
fn fallback(src: &Sources, table: &str, out: &mut Lookup) -> Option<PathBuf> {
    let dir = src.unreachable(table)?;
    let name = src.files().find(|(t, _)| *t == table).map(|(_, n)| n).filter(|n| !n.is_empty());
    let names = name.into_iter().flat_map(|n| std::iter::once(n.to_string()).chain(SUFFIXES.map(|s| stem_of(n) + s)));
    if let Some(prev) = names.into_iter().find_map(|n| source_copy::shared().previous(&dir.join(n))) {
        out.note(format!("{table}: 第1パス({})に届かないため、前に写した第1パスの中身で引きました", dir.display()));
        return Some(prev);
    }
    if let Some(p) = of(&src.find(), table) {
        out.note(format!("{table}: 第1パス({})に届かず、前の写しも無いため、{} で引きました", dir.display(), file_name(p)));
    }
    None
}

type Shape = (String, Vec<String>);
static SHAPES: LazyLock<Mutex<HashMap<PathBuf, (source_copy::Stamp, Shape)>>> = LazyLock::new(Mutex::default);

/// ﾛｯﾄ番号の列を持つ表と、その列。**読めないのを「無い」と覚えない**
fn shape(path: &Path) -> Result<Shape, String> {
    let shapes = || SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    let stamp = file_stamp(path);
    if let Some((_, hit)) = shapes().get(path).filter(|(s, _)| Some(s) == stamp.as_ref()) {
        return Ok(hit.clone());
    }
    let mut tables = source_db::table_names(path)?;
    tables.sort_by_key(|t| (t != "仕掛", t.clone()));
    let mut found = Shape::default();
    for table in tables {
        let cols = source_db::table_columns(path, &table)?;
        if cols.iter().any(|c| c == COL_LOT) {
            found = (table, cols);
            break;
        }
    }
    if let Some(stamp) = stamp {
        shapes().insert(path.into(), (stamp, found.clone()));
    }
    Ok(found)
}

type Rows = (Vec<Row>, Vec<String>);

/// そのロットの行(古い順)と、表の列
fn rows_in(path: &Path, lot: &str) -> Result<Rows, String> {
    let (table, cols) = shape(path)?;
    if table.is_empty() {
        return Ok(Rows::default());
    }
    let (table, key) = (source_db::quote_identifier(&table), source_db::quote_identifier(COL_LOT));
    let mut rows = source_db::read_query(path, &format!("SELECT * FROM {table} WHERE TRIM({key}) = ?"), &[Value::Text(lot.into())])?;
    if cols.iter().any(|c| c == COL_START) {
        rows.sort_by_key(|r| r.get(COL_START).text_or_empty());
    }
    Ok((rows, cols))
}

/// 1回の引き当て。同じファイルは1度だけ読む
struct Reader<'a> {
    lot: &'a str,
    rows: Vec<(PathBuf, Rows)>,
    problems: Vec<String>,
}

impl Reader<'_> {
    fn of(&mut self, path: &Path, table: &str, out: &mut Lookup) -> Rows {
        if let Some((_, hit)) = self.rows.iter().find(|(p, _)| same_file(p, path)) {
            return hit.clone();
        }
        let got = self.read(path, table, out);
        self.rows.push((path.into(), got.clone()));
        got
    }
    fn read(&mut self, path: &Path, table: &str, out: &mut Lookup) -> Rows {
        let mut why = String::new();
        // 読めなくても、すぐ次(第2パス)へ移らない
        for attempt in 1..=locator().tries {
            if attempt > 1 {
                std::thread::sleep(locator().wait);
            }
            match rows_in(path, self.lot) {
                Ok(rows) => return rows,
                Err(e) => why = e,
            }
        }
        log::warn(LOG, &format!("仕掛のファイルを読めません: {}: {why}", path.display()));
        let name = file_name(path);
        self.problems.push(format!("{name} を読めません({why})"));
        let Some(prev) = source_copy::shared().previous(path) else { return Rows::default() };
        match rows_in(&prev, self.lot) {
            Ok(rows) => {
                out.notes.push(format!("{table}: {name} を3回読めなかったため、前に写した中身で引きました"));
                rows
            }
            Err(e) => {
                log::warn(LOG, &format!("前の写しも読めません: {}: {e}", prev.display()));
                Rows::default()
            }
        }
    }
}

/// `kensa` = false なら外径だけ(検査番号のファイルは読まない)
pub fn lookup(src: &Sources, lot: &str, kensa: bool) -> Lookup {
    let lot = strip(lot).to_uppercase();
    let mut out = Lookup { lot: lot.clone(), ..Lookup::default() };
    if lot.is_empty() {
        out.reason = "LOTNO が空です".into();
        return out;
    }
    let mut reader = Reader { lot: &lot, rows: vec![], problems: vec![] };
    let (mut seen, mut looked, mut hints): (Vec<PathBuf>, Vec<String>, Vec<String>) = Default::default();
    // 検査番号の列はあったが、そのロットの行では空だった
    let mut empty = false;
    'tables: for table in KENSA_TABLES.iter().filter(|_| kensa) {
        let first = fallback(src, table, &mut out);
        for path in first.into_iter().chain(files_of(src, table)) {
            if seen.iter().any(|p| same_file(p, &path)) {
                continue;
            }
            seen.push(path.clone());
            let (rows, cols) = reader.of(&path, table, &mut out);
            if rows.is_empty() {
                continue;
            }
            if !out.found {
                (out.found, out.file) = (true, path.display().to_string());
            }
            let Some(col) = kensa_column(&cols) else {
                log::info(LOG, &format!("検査番号の列がありません: {}(列: {})", file_name(&path), cols.join("・")));
                looked.push(file_name(&path));
                for c in cols.iter().filter(|c| norm(c).contains('検')) {
                    if !hints.contains(c) {
                        hints.push(c.clone());
                    }
                }
                continue;
            };
            // 番号の入っている行のうち、いちばん新しいもの
            if let Some(v) = rows.iter().rev().map(|r| kensa_value(r.get(col))).find(|v| !v.is_empty()) {
                (out.kensa, out.kensa_file) = (v, path.display().to_string());
                break 'tables;
            }
            empty = true;
        }
    }
    // コイル外径: 第2パス → 第1パス
    let first = fallback(src, OUTER_TABLE, &mut out);
    let outer_files: Vec<PathBuf> = first.into_iter().chain(files_of(src, OUTER_TABLE)).collect();
    for path in outer_files.iter().rev() {
        let (rows, _) = reader.of(path, OUTER_TABLE, &mut out);
        out.found |= !rows.is_empty();
        if let Some(hit) = rows.iter().rev().find(|r| outer_diameter(r).is_some()) {
            (out.outer, out.inner, out.thick) = (outer_diameter(hit), hit.get(COL_INNER).clone(), hit.get(COL_THICK).clone());
            out.file = path.display().to_string();
            break;
        }
    }
    if !out.found {
        out.reason = if seen.is_empty() && outer_files.is_empty() {
            let ls4 = src.files().find(|(t, _)| *t == OUTER_TABLE).map_or("LS4LOT.sqlite3", |(_, n)| n);
            format!("梱包明細の取り込み元(仕掛ロット・仕掛引当・{ls4})が見つかりません。梱包明細の設定(置き場所・取り込み)を確かめてください")
        } else if reader.problems.is_empty() {
            format!("梱包明細の取り込み元にロット {lot} がありません")
        } else {
            reader.problems.join("・")
        };
        return out;
    }
    if kensa && out.kensa.is_empty() {
        out.notes.push(if empty {
            format!("ロット {lot} の検査番号はまだ入っていません(空か 0000000000)")
        } else {
            let files = if looked.is_empty() { "なし".into() } else { looked.join("・") };
            hints.truncate(8);
            let more = if hints.is_empty() { String::new() } else { format!("。名前に「検」を含む列: {}", hints.join("・")) };
            format!("検査番号の列が見つかりません(見たファイル: {files}){more}")
        });
    }
    if out.outer.is_none() {
        out.notes.push(format!("ロット {lot} の内径・肉厚が入っていないので、コイル外径を出せません"));
    }
    out
}

/// ロット引きが読む共有のファイルの写しを取り直す(15分おきの見回り)。写せた数
pub fn refresh_copies(src: &Sources) -> usize {
    let mut paths: Vec<PathBuf> = vec![];
    for path in KENSA_TABLES.iter().flat_map(|t| files_of(src, t)) {
        if !paths.iter().any(|p| same_file(p, &path)) {
            paths.push(path);
        }
    }
    paths.iter().filter(|p| match source_copy::shared().local_copy(p) {
        Ok(_) => true,
        Err(why) => {
            log::info(LOG, &format!("ロット引きの写しを取り直せませんでした({}): {why}", file_name(p)));
            false
        }
    }).count()
}
