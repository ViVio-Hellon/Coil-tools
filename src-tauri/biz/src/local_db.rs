//! 梱包明細の手元DB の書き方(明4。元: `meisai/db.py`)。表は Python が起動時に作ってある。
//!
//! **書けなければ必ず断る。** ひとまとまりの書き込みは、全部書けるか1行も書かないか。

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::log;
use crate::pynum::Value;
use crate::sqlite_toolkit::{enable_wal, error_text, fetch_all, fetch_one, is_lock_error, run, Retry, Row};
use crate::strand::Refused;

const NAME: &str = "meisai.db";
/// 手元DB でロックを待つ時間と、まとまりごとのやり直し(最悪 13.5 秒で返す)
const BUSY: Duration = Duration::from_millis(4000);
const TX_MAX_RETRY: u32 = 2;
const TX_RETRY_WAIT: Duration = Duration::from_millis(500);
const BUSY_ELSEWHERE: &str = "データベースに書き込めませんでした。ほかのプログラムが使っているかもしれません。";

/// 続けられない理由
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// 書けなかった(画面には 503 と理由)
    Write(String),
    /// 読めなかった(有る・無いを決められないので、進めない)
    Read(String),
    /// 決まりで断った
    Refused(Refused),
}
pub type Done<T> = Result<T, Stop>;

impl From<Refused> for Stop {
    fn from(r: Refused) -> Self {
        Stop::Refused(r)
    }
}
impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Stop::Read(error_text(&e))
    }
}

pub fn open(path: &Path) -> Done<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(BUSY)?;
    conn.pragma_update(None, "foreign_keys", 1)?;
    enable_wal(&conn);
    Ok(conn)
}

/// ひとまとまりの書き込み。入れ子なら外側に乗る(内側では確定しない)
pub fn transaction<T>(conn: &Connection, name: &str, work: impl FnOnce() -> Done<T>) -> Done<T> {
    if !conn.is_autocommit() {
        return work();
    }
    let mut attempt = 0;
    while let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
        let why = error_text(&e);
        if !is_lock_error(&why) || attempt >= TX_MAX_RETRY {
            log::warn(NAME, &format!("{name}: 書き込めません: {why}"));
            return Err(Stop::Write(format!("{BUSY_ELSEWHERE}少し待ってからもう一度お試しください。")));
        }
        attempt += 1;
        std::thread::sleep(TX_RETRY_WAIT * attempt);
    }
    // 途中で止まっても(panic でも)戻す
    struct Undo<'a>(&'a Connection);
    impl Drop for Undo<'_> {
        fn drop(&mut self) {
            if !self.0.is_autocommit() {
                let _ = self.0.execute_batch("ROLLBACK");
            }
        }
    }
    let _undo = Undo(conn);
    let out = work()?;
    conn.execute_batch("COMMIT").map_err(|e| {
        log::warn(NAME, &format!("{name}: 確定できません: {}", error_text(&e)));
        Stop::Write(BUSY_ELSEWHERE.into())
    })?;
    Ok(out)
}

/// 1文書く。影響した行数を返す
pub fn write(conn: &Connection, sql: &str, params: &[Value], name: &str) -> Done<i64> {
    transaction(conn, name, || run(conn, sql, params).map_err(|e| {
        let why = error_text(&e);
        log::warn(NAME, &format!("{name}: {why} SQL={sql}"));
        Stop::Write(if is_lock_error(&why) { BUSY_ELSEWHERE.into() } else { format!("書き込めませんでした: {why}") })
    }))
}

/// 引く。**読めなければ断る**(「読めない」を「無い」と取り違えない)
pub fn rows_strict(conn: &Connection, sql: &str, params: &[Value], caller: &str) -> Done<Vec<Row>> {
    fetch_all(conn, sql, params, caller, Retry::default()).ok_or_else(|| Stop::Read(format!("{caller}: 手元のDBを読めませんでした")))
}
pub fn row(conn: &Connection, sql: &str, params: &[Value], caller: &str) -> Option<Row> {
    fetch_one(conn, sql, params, caller, Retry::default())
}

/// `明細出力状態` の、ただ1つの行。無ければ作る
pub fn state_row(conn: &Connection) -> Done<Row> {
    let read = || row(conn, "SELECT * FROM 明細出力状態 WHERE ID = 1", &[], "db.state_row");
    if let Some(found) = read() {
        return Ok(found);
    }
    write(conn, "INSERT OR IGNORE INTO 明細出力状態 (ID, 現在ロット番号, 現在連番, 印刷済) VALUES (1, '', 0, 1)", &[], "出力状態の作成")?;
    read().ok_or_else(|| Stop::Read("明細出力状態を読めません".into()))
}

pub fn set_state(conn: &Connection, column: &str, value: Value) -> Done<()> {
    transaction(conn, "出力状態の更新", || {
        state_row(conn)?;
        write(conn, &format!("UPDATE 明細出力状態 SET \"{column}\" = ? WHERE ID = 1"), &[value], "出力状態の更新").map(drop)
    })
}

/// 整数の列(NULL は 0)
pub fn int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Bool(b) => i64::from(*b),
        Value::Float(f) => *f as i64,
        Value::Text(t) => crate::pynum::py_float(t).map_or(0, |f| f as i64),
        _ => 0,
    }
}
