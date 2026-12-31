//! あとから足したサイズ(共有マスタの `ペナラベル追加サイズ` 表)を読む(元: `services/size_extra.py`)。足す側は ペ1

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::{Connection, OpenFlags};

use super::size_master::{normalize_size_name, FIRST_EXTRA_OB};
use crate::pynum::{py_float, strip, Value};

const LOG: &str = "modules.packing_pena_label.app.services.size_extra";
pub const TABLE_NAME: &str = "ペナラベル追加サイズ";
pub const DELETED_COLUMN: &str = "削除日時";
/// 見直すまでの間
pub(super) const REFRESH: Duration = Duration::from_secs(5);

/// 足したサイズ1件。`ob_idx` は丈1の台紙番号
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraSize {
    pub ob_idx: i64,
    pub base_name: String,
    pub width_mm: f64,
    pub kataban: String,
    pub symbol: String,
    pub note: String,
}

/// 場所と、本体・`-wal`・`-journal` の (更新日時, 大きさ)。WAL の書き込みは本体を変えないので、横のファイルも見る
pub type Stamp = (PathBuf, [Option<(SystemTime, u64)>; 3]);

pub fn file_stamp(path: &Path) -> Option<Stamp> {
    let of = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        let m = std::fs::metadata(p).ok()?;
        Some((m.modified().ok()?, m.len()))
    };
    let main = of("")?;
    Some((path.into(), [Some(main), of("-wal"), of("-journal")]))
}

/// 共有マスタを読むだけで開く
pub(super) fn open_read(path: &Path, wait: Duration) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(wait)?;
    Ok(conn)
}

pub(super) fn cell(v: rusqlite::types::ValueRef) -> Value {
    use rusqlite::types::ValueRef as R;
    match v {
        R::Null => Value::Null,
        R::Integer(i) => Value::Int(i),
        R::Real(f) => Value::Float(f),
        R::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
        R::Blob(b) => Value::Blob(b.into()),
    }
}

/// Python の `int(値)`。できなければ None
pub fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Float(f) if f.is_finite() => Some(f.trunc() as i64),
        Value::Text(t) => strip(t).parse().ok(),
        _ => None,
    }
}

/// 表の行。表が無いときは空。消した行・壊れた行は飛ばす
pub fn read_rows(path: &Path) -> Result<Vec<ExtraSize>, String> {
    let read = || -> rusqlite::Result<Vec<ExtraSize>> {
        let conn = open_read(path, Duration::from_secs(15))?;
        let mut st = conn.prepare(&format!("SELECT * FROM \"{TABLE_NAME}\" ORDER BY \"管理番号\""))?;
        let names: Vec<String> = st.column_names().into_iter().map(Into::into).collect();
        let (mut rows, mut out) = (st.query([])?, vec![]);
        while let Some(r) = rows.next()? {
            let get = |name: &str| -> rusqlite::Result<Value> {
                names.iter().position(|n| n == name).map_or(Ok(Value::Null), |i| r.get_ref(i).map(cell))
            };
            let text = |name: &str| -> rusqlite::Result<String> { Ok(strip(&get(name)?.text_or_empty()).into()) };
            if !text(DELETED_COLUMN)?.is_empty() {
                continue;
            }
            let width = match get("巾")? {
                Value::Int(i) => Some(i as f64),
                Value::Float(f) => Some(f),
                Value::Text(t) => py_float(&t),
                _ => None,
            };
            let (Some(ob_idx), Some(width_mm)) = (py_int(&get("管理番号")?), width) else { continue };
            let base_name = normalize_size_name(&text("サイズ名")?);
            if ob_idx < FIRST_EXTRA_OB || ob_idx % 2 == 0 || base_name.is_empty() || width_mm <= 0.0 {
                continue;
            }
            out.push(ExtraSize { ob_idx, base_name, width_mm, kataban: text("型番")?, symbol: text("記号")?, note: text("備考")? });
        }
        Ok(out)
    };
    match read() {
        Err(e) if e.to_string().contains("no such table") => Ok(vec![]),
        other => other.map_err(|e| crate::sqlite_toolkit::error_text(&e)),
    }
}

/// 足したサイズの覚え。**読めないときは前に読めた行のまま**(「無い」と取り違えない)
#[derive(Debug)]
pub struct SizeExtra {
    refresh: Duration,
    rows: Vec<ExtraSize>,
    /// いまの行が確かめた中身か
    pub ok: bool,
    pub last_error: String,
    seen: Option<(Stamp, Instant)>,
}

impl Default for SizeExtra {
    fn default() -> Self {
        Self::new(REFRESH)
    }
}

impl SizeExtra {
    pub fn new(refresh: Duration) -> Self {
        Self { refresh, rows: vec![], ok: true, last_error: String::new(), seen: None }
    }

    /// 次は必ず読み直す
    pub fn invalidate(&mut self) {
        self.seen = None;
    }

    pub fn rows(&self) -> &[ExtraSize] {
        &self.rows
    }

    pub fn load(&mut self, path: &Path, force: bool) -> &[ExtraSize] {
        if path.as_os_str().is_empty() {
            (self.rows, self.seen, self.ok, self.last_error) = (vec![], None, true, String::new());
            return &self.rows;
        }
        if !path.exists() {
            // 届かないのか、無いのか分からない。前の行のまま、次にまた見る
            (self.seen, self.ok, self.last_error) = (None, false, format!("資材マスタが見えません: {}", path.display()));
            return &self.rows;
        }
        if !force && self.seen.as_ref().is_some_and(|s| s.1.elapsed() < self.refresh) {
            return &self.rows;
        }
        let stamp = file_stamp(path);
        if let Some(seen) = self.seen.as_mut().filter(|s| !force && stamp.as_ref() == Some(&s.0)) {
            seen.1 = Instant::now();
            return &self.rows;
        }
        match read_rows(path) {
            Ok(rows) => (self.rows, self.seen, self.ok, self.last_error) = (rows, stamp.map(|s| (s, Instant::now())), true, String::new()),
            Err(why) => {
                crate::log::info(LOG, &format!("{TABLE_NAME} を読めません(前に読めた {} 件のまま): {why}", self.rows.len()));
                (self.seen, self.ok, self.last_error) = (None, false, format!("{TABLE_NAME} を読めません: {why}"));
            }
        }
        &self.rows
    }
}
