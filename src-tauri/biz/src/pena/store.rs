//! ペナラベルの状態DB(ペ3。元: `repositories/sqlite_store.py`)。台紙・風袋計算・入力の状態・計算と印刷の記録。
//!
//! 接続は1本。1つの操作 = 1つのトランザクション(失敗したら途中までの書き込みを捨てる)。使わない間は閉じて、ファイルを掴まない

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value as J};

use super::label_layout::CellMap;
use crate::pyjson::dumps;
use crate::source_copy::abspath;
use crate::sqlite_toolkit::error_text;
use crate::{db_recover, log};

const LOG: &str = "modules.packing_pena_label.app.repositories.sqlite_store";
const LOCK_RETRY: u32 = 3;
const LOCK_RETRY_WAIT: Duration = Duration::from_millis(400);
/// 記録を残す件数
pub const WORK_LOG_KEEP: i64 = 5000;

/// 表の形(字下げ・注記も Python と同じ。`sqlite_master` に残る)
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sheet_state (
    ob_idx      INTEGER PRIMARY KEY,
    kensa_no    TEXT NOT NULL DEFAULT '',
    weight      TEXT NOT NULL DEFAULT '',
    kataban     TEXT NOT NULL DEFAULT '',
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

CREATE TABLE IF NOT EXISTS sheet_cell (
    ob_idx  INTEGER NOT NULL,
    row     INTEGER NOT NULL,
    col     INTEGER NOT NULL,
    value   TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (ob_idx, row, col)
);

CREATE TABLE IF NOT EXISTS tare_result (
    coil_no     INTEGER PRIMARY KEY,
    payload     TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

CREATE TABLE IF NOT EXISTS kv_store (
    key         TEXT PRIMARY KEY,
    payload     TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now','localtime'))
);

CREATE TABLE IF NOT EXISTS work_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    kind        TEXT NOT NULL,
    title       TEXT NOT NULL DEFAULT '',
    payload     TEXT NOT NULL DEFAULT '{}'
);
";

/// 共有フォルダ・ネットワークのドライブらしいか
pub fn is_network_path(path: &str) -> bool {
    path.starts_with(r"\\") || path.starts_with("//") || on_remote_drive(path)
}
#[cfg(windows)]
fn on_remote_drive(path: &str) -> bool {
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_REMOTE: u32 = 4;
    let full = abspath(Path::new(path)).display().to_string();
    if full.as_bytes().get(1) != Some(&b':') {
        return false;
    }
    let root: Vec<u16> = full.chars().take(3).collect::<String>().encode_utf16().chain([0]).collect();
    // SAFETY: 0 で終わる文字の並びを渡すだけ
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}
#[cfg(not(windows))]
fn on_remote_drive(_path: &str) -> bool {
    false
}

#[derive(Default)]
struct Held {
    conn: Option<Connection>,
    last_used: Option<Instant>,
    closed: bool,
}

pub struct Store {
    path: PathBuf,
    busy_ms: u64,
    idle_sec: AtomicU64,
    held: Mutex<Held>,
    stop: Condvar,
}

/// 台紙の見出し
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub kensa_no: String,
    pub weight: String,
    pub kataban: String,
    pub updated_at: String,
}

impl Header {
    pub fn to_json(&self) -> J {
        json!({"kensaNo": self.kensa_no, "weight": self.weight, "kataban": self.kataban, "updatedAt": self.updated_at})
    }
}

fn is_busy(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("locked") || why.contains("busy")
}

impl Store {
    /// 開いて表を整える。壊れていたら横へ退けて作り直す
    pub fn open(path: &Path, idle_sec: u64, busy_ms: u64) -> Result<Arc<Self>, String> {
        if let Some(dir) = abspath(path).parent() {
            std::fs::create_dir_all(dir).map_err(|e| crate::pyos::os_error(&e, dir))?;
        }
        if is_network_path(&path.display().to_string()) {
            log::warn(LOG, &format!("状態DB がネットワーク上にあります: {} / SQLite を共有フォルダーで複数 PC から使う運用は想定していません。\
                                     ローカル領域(%LOCALAPPDATA%)へ置いてください。", path.display()));
        }
        let store = Self { path: path.into(), busy_ms, idle_sec: idle_sec.into(), held: Mutex::default(), stop: Condvar::new() };
        db_recover::open_or_rebuild(path, "ペナラベル", || {
            let conn = store.connect()?;
            conn.execute_batch(SCHEMA)?;
            let mut held = store.lock();
            (held.conn, held.last_used) = (Some(conn), Some(Instant::now()));
            Ok(())
        })?;
        let store = Arc::new(store);
        if idle_sec > 0 {
            let weak = Arc::downgrade(&store);
            let every = Duration::from_secs((idle_sec / 2).clamp(5, 30));
            std::thread::spawn(move || {
                while weak.upgrade().is_some_and(|s| s.close_if_idle(every)) {}
            });
        }
        Ok(store)
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 1回待って、使われていなければ閉じる。もう終わりなら false
    fn close_if_idle(&self, every: Duration) -> bool {
        let (mut held, _) = self.stop.wait_timeout_while(self.lock(), every, |h| !h.closed).unwrap_or_else(PoisonError::into_inner);
        let limit = Duration::from_secs(self.idle_sec.load(Ordering::Relaxed));
        if held.last_used.is_some_and(|t| t.elapsed() >= limit) {
            held.conn = None;
        }
        !held.closed
    }

    fn connect(&self) -> rusqlite::Result<Connection> {
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(Duration::from_millis(self.busy_ms))?;
        // WAL は使わない(ファイルが1つで済む)
        conn.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(conn)
    }

    pub fn set_idle_close_sec(&self, sec: u64) {
        self.idle_sec.store(sec, Ordering::Relaxed);
    }

    pub fn close(&self) {
        let mut held = self.lock();
        (held.conn, held.closed) = (None, true);
        self.stop.notify_all();
    }

    /// 1つの操作。ほかが使っているときだけ、開き直してやり直す
    fn run<T>(&self, write: bool, work: impl Fn(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
        let mut last = String::new();
        for attempt in 1..=LOCK_RETRY {
            {
                let mut held = self.lock();
                let mut once = || -> rusqlite::Result<T> {
                    if held.conn.is_none() {
                        held.conn = Some(self.connect()?);
                    }
                    held.last_used = Some(Instant::now());
                    let conn = held.conn.as_ref().expect("開いた");
                    if !write {
                        return work(conn);
                    }
                    let tx = conn.unchecked_transaction()?;      // 途中で失敗したら、捨てるときに戻る
                    let done = work(&tx)?;
                    tx.commit()?;
                    Ok(done)
                };
                match once() {
                    Ok(v) => return Ok(v),
                    Err(e) => last = error_text(&e),
                }
                if !is_busy(&last) {
                    return Err(last);
                }
                held.conn = None;
            }
            log::warn(LOG, &format!("状態DB がロックされています（{attempt}/{LOCK_RETRY} 回目）: {last}"));
            std::thread::sleep(LOCK_RETRY_WAIT * attempt);
        }
        Err(format!("状態DB にアクセスできません（ロックが解放されませんでした）: {last}"))
    }

    fn write(&self, sql: &str, args: impl rusqlite::Params + Copy) -> Result<(), String> {
        self.run(true, |c| c.execute(sql, args).map(|_| ()))
    }

    /// 診断の画面。`shown` は実際に置かれている場所
    pub fn stats(&self, shown: &str) -> J {
        let held = self.lock();
        let idle = held.last_used.map(|t| (t.elapsed().as_secs_f64() * 10.0).round() / 10.0);
        json!({
            "path": shown, "open": held.conn.is_some(), "idleSec": idle, "idleCloseSec": self.idle_sec.load(Ordering::Relaxed),
            "busyTimeoutMs": self.busy_ms, "journalMode": "DELETE",
            "sizeBytes": std::fs::metadata(&self.path).map_or(0, |m| m.len()),
            "networkPath": is_network_path(&self.path.display().to_string()),
        })
    }

    // -------------------------------------------------------------- 台紙
    pub fn set_header(&self, ob: i64, kensa_no: &str, weight: &str, kataban: &str) -> Result<(), String> {
        self.write("INSERT INTO sheet_state (ob_idx, kensa_no, weight, kataban) VALUES (?,?,?,?) \
                    ON CONFLICT(ob_idx) DO UPDATE SET kensa_no=excluded.kensa_no, weight=excluded.weight, \
                    kataban=excluded.kataban, updated_at=datetime('now','localtime')", params![ob, kensa_no, weight, kataban])
    }

    pub fn header(&self, ob: i64) -> Result<Header, String> {
        self.run(false, |c| {
            c.query_row("SELECT kensa_no, weight, kataban, updated_at FROM sheet_state WHERE ob_idx=?", [ob], |r| {
                Ok(Header { kensa_no: r.get(0)?, weight: r.get(1)?, kataban: r.get(2)?, updated_at: r.get(3)? })
            }).optional()
        }).map(Option::unwrap_or_default)
    }

    pub fn put_cells(&self, ob: i64, cells: &CellMap) -> Result<(), String> {
        self.run(true, |c| {
            let mut st = c.prepare("INSERT INTO sheet_cell (ob_idx,row,col,value) VALUES (?,?,?,?) \
                                    ON CONFLICT(ob_idx,row,col) DO UPDATE SET value=excluded.value")?;
            cells.iter().try_for_each(|((r, col), v)| st.execute(params![ob, r, col, v]).map(|_| ()))
        })
    }

    pub fn clear_cells(&self, ob: i64, targets: &[(i64, i64)]) -> Result<(), String> {
        self.run(true, |c| {
            let mut st = c.prepare("DELETE FROM sheet_cell WHERE ob_idx=? AND row=? AND col=?")?;
            targets.iter().try_for_each(|(r, col)| st.execute([ob, *r, *col]).map(|_| ()))
        })
    }

    pub fn cell(&self, ob: i64, row: i64, col: i64) -> Result<String, String> {
        self.run(false, |c| {
            c.query_row("SELECT value FROM sheet_cell WHERE ob_idx=? AND row=? AND col=?", [ob, row, col], |r| r.get(0)).optional()
        }).map(Option::unwrap_or_default)
    }

    pub fn cells(&self, ob: i64) -> Result<CellMap, String> {
        self.run(false, |c| {
            let mut st = c.prepare("SELECT row, col, value FROM sheet_cell WHERE ob_idx=? ORDER BY row, col")?;
            let rows = st.query_map([ob], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?;
            rows.collect()
        })
    }

    // -------------------------------------------------------------- 風袋
    pub fn set_tare(&self, coil_no: i64, payload: &J) -> Result<(), String> {
        self.write("INSERT INTO tare_result (coil_no, payload) VALUES (?,?) ON CONFLICT(coil_no) DO UPDATE SET \
                    payload=excluded.payload, updated_at=datetime('now','localtime')", params![coil_no, dumps(payload)])
    }

    /// (梱包の番号, 中身)。番号の順
    pub fn all_tare(&self) -> Result<Vec<(i64, J)>, String> {
        let rows: Vec<(i64, String)> = self.run(false, |c| {
            let mut st = c.prepare("SELECT coil_no, payload FROM tare_result ORDER BY coil_no")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })?;
        rows.into_iter().map(|(n, t)| Ok((n, serde_json::from_str(&t).map_err(|e| e.to_string())?))).collect()
    }

    pub fn clear_tare(&self) -> Result<(), String> {
        self.write("DELETE FROM tare_result", [])
    }

    // -------------------------------------------------------------- 鍵と値
    pub fn set_kv(&self, key: &str, payload: &J) -> Result<(), String> {
        self.write("INSERT INTO kv_store (key,payload) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET \
                    payload=excluded.payload, updated_at=datetime('now','localtime')", params![key, dumps(payload)])
    }

    /// 無い・壊れているときは null
    pub fn kv(&self, key: &str) -> Result<J, String> {
        let text: Option<String> = self.run(false, |c| {
            c.query_row("SELECT payload FROM kv_store WHERE key=?", [key], |r| r.get(0)).optional()
        })?;
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(J::Null))
    }

    pub fn del_kv(&self, key: &str) -> Result<(), String> {
        self.write("DELETE FROM kv_store WHERE key=?", [key])
    }

    // -------------------------------------------------------------- 計算・印刷の記録
    pub fn add_log(&self, kind: &str, title: &str, payload: &J) -> Result<(), String> {
        self.write("INSERT INTO work_log (kind, title, payload) VALUES (?,?,?)", params![kind, title, dumps(payload)])?;
        self.write("DELETE FROM work_log WHERE id <= (SELECT MAX(id) FROM work_log) - ?", [WORK_LOG_KEEP])
    }

    /// 新しい順
    pub fn recent_log(&self, limit: i64) -> Result<Vec<J>, String> {
        self.run(false, |c| {
            let mut st = c.prepare("SELECT id, at, kind, title, payload FROM work_log ORDER BY id DESC LIMIT ?")?;
            let rows = st.query_map([limit], |r| {
                let text: String = r.get(4)?;
                Ok(json!({"id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
                          "title": r.get::<_, String>(3)?, "data": serde_json::from_str::<J>(&text).unwrap_or(json!({}))}))
            })?;
            rows.collect()
        })
    }
}
