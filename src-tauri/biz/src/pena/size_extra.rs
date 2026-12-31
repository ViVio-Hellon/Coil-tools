//! あとから足したサイズ(共有マスタの `ペナラベル追加サイズ` 表)を読む(元: `services/size_extra.py`)。足す

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value as J};
use unicode_normalization::UnicodeNormalization;

use super::form::or_empty;
use super::master_admin::{self as admin, Fail, Stop, Who};
use super::size_master::{normalize_size_name, SizeMaster, FIRST_EXTRA_OB};
use crate::log;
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
        Value::Text(t) => crate::work::py_int(t),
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

// ------------------------------------------------------------------ 足す
fn no<T>(why: impl Into<String>) -> Result<T, Fail> {
    Err(Fail::Refused(admin::BAD_VALUE, why.into()))
}
fn nfkc(raw: Option<&J>) -> String {
    let wide: String = or_empty(raw).nfkc().collect();
    strip(&wide).to_string()
}

/// 厚み・巾。余分な 0 を落とした文字で返す
fn number(raw: Option<&J>, label: &str, high: u32, places: usize) -> Result<String, Fail> {
    let text = nfkc(raw).replace("ｍｍ", "").replace("mm", "");
    let (whole, frac) = text.split_once('.').unwrap_or((&text, "0"));
    if ![whole, frac].iter().all(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())) {
        return no(format!("{label}は数で入れてください(例: {})", if places == 3 { "1.2" } else { "45.5" }));
    }
    let given = if text.contains('.') { frac.len() } else { 0 };
    let (whole, frac) = (whole.trim_start_matches('0'), frac.trim_end_matches('0'));
    let zero = whole.is_empty() && frac.is_empty();
    if zero || whole.len() > 4 || whole.parse().unwrap_or(0) >= high {
        return no(format!("{label}が範囲の外です(0 より大きく {high} より小さく)"));
    }
    if given > places {
        return no(format!("{label}は小数 {places} 桁までです"));
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    Ok(if frac.is_empty() { whole.into() } else { format!("{whole}.{frac}") })
}

/// 名前の中の「…mm」の数2つ(同じ寸法かを見る)
fn dims(name: &str) -> (f64, f64) {
    static MM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(\d+(?:\.\d+)?)mm").unwrap());
    let nums: Vec<f64> = MM.captures_iter(name).filter_map(|m| py_float(&m[1])).take(2).collect();
    if let [a, b] = nums[..] { (a, b) } else { (0.0, 0.0) }
}

/// サイズを1つ足す。共有の資材マスタに書く(番号は、消したサイズの分も飛ばして使い回さない)
pub fn add(path: &str, master: &SizeMaster, body: &J, who: &Who) -> Result<J, Fail> {
    let why = admin::why_not(path);
    if !why.is_empty() {
        return Err(Fail::Refused(admin::NO_SOURCE, why));
    }
    let (thick, width) = (number(body.get("thickness"), "厚み", 10, 3)?, number(body.get("width"), "巾", 1000, 2)?);
    let name = normalize_size_name(&format!("{thick}mm×{width}mm"));
    let kataban = nfkc(body.get("kataban")).to_uppercase();
    let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    if !(3..=30).contains(&kataban.chars().count()) || !kataban.starts_with(plain) || !kataban.chars().all(|c| plain(c) || c == '-') {
        return no("型番を入れてください(英数字とハイフン。例: BJB7610400QR)");
    }
    let symbol = nfkc(body.get("symbol"));
    if symbol.chars().count() > 10 {
        return no("記号は 10 文字までです");
    }
    let note = strip(&or_empty(body.get("note"))).to_string();
    if note.chars().count() > 60 {
        return no("備考は 60 文字までです");
    }
    if let Some(same) = master.all().filter(|c| dims(&c.base_name) == dims(&name)).last() {
        return no(format!("同じ寸法のサイズがもうあります: {}\n画面に出ていないだけなら、表示のチェックを入れてください。", same.base_name));
    }
    let top = master.all().map(|c| c.ob_idx).max().unwrap_or(0).max(FIRST_EXTRA_OB - 2);
    let (ob, backup) = admin::write(path, "書き込めませんでした", |conn| {
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS \"{TABLE_NAME}\" (\"管理番号\" INTEGER, \"サイズ名\" TEXT, \"巾\" REAL, \
             \"型番\" TEXT, \"記号\" TEXT, \"備考\" TEXT, \"登録日時\" TEXT, \"{DELETED_COLUMN}\" TEXT)"))?;
        let column = |sql: &str| -> rusqlite::Result<Vec<Value>> { conn.prepare(sql)?.query_map([], |r| Ok(cell(r.get_ref(0)?)))?.collect() };
        let used = column(&format!("SELECT \"管理番号\" FROM \"{TABLE_NAME}\""))?;
        let top = used.iter().filter_map(|v| v.py_str().parse::<i64>().ok()).chain([top]).max().unwrap_or(top);
        let deletable = !column(&format!("SELECT 1 FROM pragma_table_info('{TABLE_NAME}') WHERE name = '{DELETED_COLUMN}'"))?.is_empty();
        let alive = if deletable { format!(" WHERE COALESCE(\"{DELETED_COLUMN}\", '') = ''") } else { String::new() };
        for other in column(&format!("SELECT \"サイズ名\" FROM \"{TABLE_NAME}\"{alive}"))? {
            let other = normalize_size_name(&other.text_or_empty());
            if dims(&other) == dims(&name) {
                return Err(Stop::Said(Fail::Refused(admin::BAD_VALUE, format!("同じ寸法のサイズがもうあります: {other}"))));
            }
        }
        let ob = if top % 2 == 0 { top + 1 } else { top + 2 };
        let backup = admin::backup(path);
        admin::ensure_triggers(conn, &who.pc)?;
        let mark = admin::history_mark(conn)?;
        conn.execute(
            &format!("INSERT INTO \"{TABLE_NAME}\" (\"管理番号\", \"サイズ名\", \"巾\", \"型番\", \"記号\", \"備考\", \"登録日時\") VALUES (?,?,?,?,?,?,?)"),
            rusqlite::params![ob, name, py_float(&width), kataban, symbol, note, chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()])?;
        admin::fill_who(conn, mark, who)?;
        Ok((ob, backup))
    })?;
    log::info(LOG, &format!("サイズを足しました: {name}(台紙 {ob}/{}・型番 {kataban})", ob + 1));
    Ok(json!({"ok": true, "baseName": name, "obIdx": [ob, ob + 1], "kataban": kataban, "backup": backup}))
}
