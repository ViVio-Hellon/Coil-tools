//! 明細の履歴(明2。元: `meisai/slip_history.py`)。全ラインで共有の `梱包明細履歴.sqlite3` の持ち主。
//!
//! ```text
//! 手元DB(持ち主は明4 まで Python。ここは読むだけ) ─▶ send ─▶ 共有の履歴(鍵を取って1台ずつ)
//!     ▲ 「送れた」の印は、持ち主に頼む(Mark)                  │
//!     └──────────────────────────────────────────────┘ 送信ID が主キーなので、送り直しても増えない
//! ```
//! 共有を新しく作るのは「フォルダに届いて、ファイルが無い」と確かめられたときだけ。
//! 古い分の整理(3年)は、共有の時計とこの PC の時計が合っていて、消す数が多すぎないときだけ。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeDelta};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value as J};

use crate::log;
use crate::master_browse::excel_cell;
use crate::pynum::{format_g, repr, strip, Value};
use crate::pyos::os_error;
use crate::record_file::csv_line;
use crate::report::Slip;
use crate::shared_lock::{clock, lock};
use crate::source_db::quote_identifier;
use crate::sqlite_toolkit::{error_text, now_db_string, run, select, Row};

const NAME: &str = "meisai.slip_history";
const DDL: &str = include_str!("slip_history.sql");
const BUSY: Duration = Duration::from_secs(10);
const SEND_BATCH: i64 = 500;
const KEEP_YEARS: i32 = 3;
pub const SEARCH_LIMIT: i64 = 200;
pub const LOAD_LIMIT: usize = 20;
/// 一度に消してよい割合(1割)と、割合を見ないでよい枚数
const PURGE_MIN_ROWS: i64 = 50;

const HEADER: [&str; 27] = [
    "送信ID", "ロット番号", "No", "出力日時", "本数", "重量合計", "用途名", "製造材質", "製造調質", "製造板厚", "製造板幅",
    "設計_設備コース", "実績_設備コース", "受注番号", "包装仕様NO", "手入力サイズ", "手入力ロット番号", "右上の文字", "状態",
    "作り直し日時", "紙面を開いた回数", "最後に紙面を開いた日時", "出力PC", "ログインID", "版", "更新日時", "モード",
];
const DETAIL: [&str; 7] = ["送信ID", "順", "ロット番号", "副番", "丈", "条", "重量"];
/// 送ったあとに手元で変わりうる列
const MUTABLE: [&str; 8] = [
    "手入力サイズ", "手入力ロット番号", "右上の文字", "状態", "作り直し日時", "紙面を開いた回数", "最後に紙面を開いた日時", "更新日時",
];
const SEARCH: [&str; 13] = [
    "送信ID", "ロット番号", "No", "出力日時", "本数", "重量合計", "状態", "作り直し日時", "手入力サイズ", "手入力ロット番号",
    "紙面を開いた回数", "出力PC", "モード",
];
const DETAIL_CSV: [&str; 31] = [
    "出力日時", "ロット番号", "No", "順", "副番", "丈", "条", "重量", "状態", "本数", "重量合計", "用途名", "製造材質", "製造調質",
    "製造板厚", "製造板幅", "設計_設備コース", "実績_設備コース", "受注番号", "包装仕様NO", "手入力サイズ", "手入力ロット番号",
    "右上の文字", "紙面を開いた回数", "最後に紙面を開いた日時", "作り直し日時", "出力PC", "ログインID", "版", "送信ID", "モード",
];
const SUMMARY_CSV: [&str; 7] = ["出力日", "出力PC", "枚数", "本数", "重量合計", "作り直した枚数", "取り消した枚数"];
/// 共有の表と、1行を決める列
const KEYS: [(&str, &[&str]); 3] = [("明細履歴", &["送信ID"]), ("明細履歴_副番", &["送信ID", "順"]), ("整理記録", &["項目"])];
const REPLACED: &str = "作り直し";
const CANCELLED: &str = "取り消し";

/// 読めない・書けない理由
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub message: String,
    /// 画面にそのまま出す断り(Python の `HistoryError`)。偽なら SQLite・鍵・ファイルの言い分
    pub said: bool,
}
type Out<T> = Result<T, Fail>;

fn say<T>(message: impl Into<String>) -> Out<T> {
    Err(Fail { message: message.into(), said: true })
}
fn raw(message: String) -> Fail {
    Fail { message, said: false }
}
impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        raw(error_text(&e))
    }
}

/// 置き場所。設定を変えるとすぐ効くよう、要求のたびに作る
#[derive(Debug, Clone)]
pub struct Place {
    /// 共有の履歴のフォルダと、ファイルの名前
    pub folder: PathBuf,
    pub name: String,
    /// この PC の手元DB
    pub local: PathBuf,
    /// 鍵の中に残す「PC名 / ログインID」
    pub who: String,
}

impl Place {
    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }
    fn lock(&self) -> Out<crate::shared_lock::Lock> {
        lock(&self.folder, &format!("{}.lock", self.name), &self.who).map_err(raw)
    }
    /// 手元DB。**読むだけ**(書くのは持ち主)
    fn local(&self) -> Out<Connection> {
        open(&self.local, OpenFlags::SQLITE_OPEN_READ_WRITE)
    }
}

/// 送れた紙(送信ID, 読んだときの変更回数)に印を付け、手元の古い分を整理する。手元DB の持ち主がする
pub type Mark<'a> = &'a dyn Fn(&[(String, i64)]) -> Result<(), String>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sent {
    pub sent: usize,
    pub pending: i64,
    pub error: String,
    /// ほかの送りが走っていた
    pub busy: bool,
}

#[derive(Default)]
struct Status {
    sent_at: String,
    try_at: String,
    error: String,
    purge_note: String,
    purged_on: Option<NaiveDate>,
}

type Stamp = (SystemTime, u64);

/// 履歴の番人。アプリに1つ
#[derive(Default)]
pub struct History {
    sending: AtomicBool,
    status: Mutex<Status>,
    /// 形がそろっていると確かめたときのファイルの様子。変わっていなければ確かめ直さない
    shape_ok: Mutex<HashMap<PathBuf, Stamp>>,
}

/// 送り終わったら(途中で止まっても)下ろす旗
struct Sending<'a>(&'a AtomicBool);
impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn open(path: &Path, flags: OpenFlags) -> Out<Connection> {
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| {
        // rusqlite は道を足す。Python と同じ文にする
        let text = error_text(&e);
        raw(if text.starts_with("unable to open database file") { "unable to open database file".into() } else { text })
    })?;
    conn.busy_timeout(BUSY)?;
    Ok(conn)
}

fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}
fn rows(conn: &Connection, sql: &str, params: &[Value]) -> Out<Vec<Row>> {
    Ok(select(conn, sql, params, &utf8)?)
}
fn number(conn: &Connection, sql: &str, params: &[Value]) -> Out<i64> {
    Ok(conn.query_row(sql, rusqlite::params_from_iter(params), |r| r.get(0))?)
}
fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}
fn texts(ids: &[String]) -> Vec<Value> {
    ids.iter().map(|i| i.as_str().into()).collect()
}

/// これより前の出力日時は整理する(3年前の今日)
pub fn cutoff(today: NaiveDate) -> String {
    let year = today.year() - KEEP_YEARS;
    let start = today.with_year(year).or_else(|| NaiveDate::from_ymd_opt(year, 2, 28)).unwrap_or(today);
    format!("{start} 00:00:00")
}

// ------------------------------------------------------------------ 共有の表の形
type Column = (String, String, bool, Option<String>, bool); // 名前, 型, 必須, 既定, 主キー

fn columns(conn: &Connection, table: &str) -> Out<Vec<Column>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let found = stmt.query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get::<_, i64>(5)? > 0)))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// `slip_history.sql` が唯一の出どころ
fn shape() -> Out<Vec<(&'static str, &'static [&'static str], Vec<Column>)>> {
    let mem = Connection::open_in_memory()?;
    mem.execute_batch(DDL)?;
    KEYS.iter().map(|(t, k)| Ok((*t, *k, columns(&mem, t)?))).collect()
}

fn has_unique(conn: &Connection, table: &str, key: &[&str]) -> Out<bool> {
    for index in rows(conn, &format!("PRAGMA index_list({table})"), &[])? {
        if *index.get("unique") != Value::Int(1) || *index.get("partial") == Value::Int(1) {
            continue;
        }
        let of = rows(conn, &format!("PRAGMA index_info({})", quote_identifier(&index.get("name").py_str())), &[])?;
        let cols: HashSet<String> = of.iter().map(|r| r.get("name").py_str()).collect();
        if cols == key.iter().map(|k| k.to_string()).collect() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 表・列・一意がそろっているか。読むだけ
fn shape_is_ok(conn: &Connection) -> Out<bool> {
    for (table, key, spec) in shape()? {
        let have = columns(conn, table)?;
        if !spec.iter().all(|c| have.iter().any(|h| h.0 == c.0)) || !has_unique(conn, table, key)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 足りない列・一意を足す。後から足せない列が無い表は断る(形の違う表へ黙って書かない)
fn repair(conn: &Connection, name: &str) -> Out<()> {
    let mut fixed = Vec::new();
    for (table, key, spec) in shape()? {
        let have = columns(conn, table)?;
        for (col, ctype, required, default, pk) in spec {
            if have.iter().any(|h| h.0 == col) {
                continue;
            }
            let tail = match default {
                None if required || pk => return say(format!(
                    "共有の {name} の表「{table}」に列「{col}」がありません。この列は後から足せないので、この表の名前を変えるか\
                     消してください（次に送るときに、正しい形で作り直します）。")),
                None => String::new(),
                Some(d) => format!("{} DEFAULT {d}", if required { " NOT NULL" } else { "" }),
            };
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ctype}{tail}"))?;
            fixed.push(format!("{table}.{col}"));
        }
        if !has_unique(conn, table, key)? {
            conn.execute_batch(&format!("CREATE UNIQUE INDEX IF NOT EXISTS uq_{table} ON {table}({})", key.join(", "))).map_err(|e| {
                match e.sqlite_error_code() {
                    Some(rusqlite::ErrorCode::ConstraintViolation) => Fail { said: true, message: format!(
                        "共有の表「{table}」に同じ{}の行が複数あります（{}）。この表の名前を変えるか消してください。",
                        key.join("・"), error_text(&e)) },
                    _ => e.into(),
                }
            })?;
            fixed.push(format!("{table} の一意({})", key.join("・")));
        }
    }
    if !fixed.is_empty() {
        log::warn(NAME, &format!("共有の履歴の表に足りないものを足しました: {}", fixed.join(", ")));
    }
    Ok(())
}

/// 書けるように開く。**作るのは `create` のときだけ**(一瞬見えないだけの本物と、空の新しい履歴を取り違えない)
fn open_shared(place: &Place, create: bool) -> Out<Connection> {
    let extra = if create { OpenFlags::SQLITE_OPEN_CREATE } else { OpenFlags::empty() };
    let conn = open(&place.path(), OpenFlags::SQLITE_OPEN_READ_WRITE | extra)?;
    // 共有の上では WAL を使えない
    let mode: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(raw(format!("journal_mode が {mode} のままです")));
    }
    // 表 → 足りない列 → 索引の順(列の足りない表に、先に索引を作ると落ちる)
    let each = || DDL.split(';').map(str::trim).filter(|s| !s.is_empty());
    for sql in each().filter(|s| !s.starts_with("CREATE INDEX")) {
        conn.execute_batch(sql)?;
    }
    repair(&conn, &place.name)?;
    for sql in each().filter(|s| s.starts_with("CREATE INDEX")) {
        conn.execute_batch(sql)?;
    }
    Ok(conn)
}

/// 無ければ None、確かめられなければ断る
fn stamp(path: &Path) -> Out<Option<Stamp>> {
    match crate::pyos::metadata(path).and_then(|m| Ok((m.modified()?, m.len()))) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => say(format!("共有の履歴を確かめられません: {} ({})", path.display(), os_error(&e, path))),
    }
}

fn out_of_reach<T>(folder: &Path) -> Out<T> {
    say(format!("共有フォルダに届きません: {}", folder.display()))
}

/// 本当に無いか(フォルダに届いて、ファイルが無い)
fn absent(place: &Place) -> Out<bool> {
    if !place.folder.is_dir() {
        return out_of_reach(&place.folder);
    }
    Ok(stamp(&place.path())?.is_none())
}

fn read_only(place: &Place) -> Out<Connection> {
    open(&place.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// 決めた時間まで待つ(共有が応えないとき、画面を待たせない)
fn bounded<T: Send + 'static>(limit: Duration, run: impl FnOnce() -> Out<T> + Send + 'static) -> Out<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("history-read".into()).spawn(move || {
        let _ = tx.send(run());
    }).map_err(|e| raw(e.to_string()))?;
    rx.recv_timeout(limit)
        .unwrap_or_else(|_| say(format!("共有フォルダが{}秒以内に応えません", format_g(limit.as_secs_f64(), 6))))
}

impl History {
    /// 共有の履歴が無ければ作る。足りない列は足す。そろっていれば読むだけ(鍵も取らない)
    pub fn ensure_shared(&self, place: &Place) -> Out<bool> {
        let path = place.path();
        match stamp(&path)? {
            Some(now) => {
                if guard(&self.shape_ok).get(&path) == Some(&now) {
                    return Ok(false);
                }
                // 開けない・読めないときは、下で開き直して確かめる
                if read_only(place).and_then(|c| shape_is_ok(&c)) == Ok(true) {
                    guard(&self.shape_ok).insert(path, now);
                    return Ok(false);
                }
            }
            None if !place.folder.is_dir() => return out_of_reach(&place.folder),
            None => {}
        }
        let _lock = place.lock()?;
        // 鍵を取ってから、無いかをもう一度確かめる
        let created = absent(place)?;
        drop(open_shared(place, created)?);
        log::info(NAME, &format!("共有の履歴を{}ました: {}", if created { "作り" } else { "そろえ" }, path.display()));
        Ok(true)
    }

    /// 共有を読む。確かめた控えが古くて表・列が無かったら、作り直して1度だけ読み直す
    fn read_shared<T>(&self, place: &Place, read: impl Fn(&Connection) -> Out<T>) -> Out<T> {
        let once = || {
            self.ensure_shared(place)?;
            read(&read_only(place)?)
        };
        match once() {
            Err(e) if !e.said && (e.message.contains("no such table") || e.message.contains("no such column")) => {
                guard(&self.shape_ok).remove(&place.path());
                once()
            }
            other => other,
        }
    }

    // -------------------------------------------------------------- 送る
    /// 手元の送れていない履歴を共有へ送る。失敗は `error` に(手元に残り、あとで送り直す)
    pub fn send(&self, place: &Place, mark: Mark) -> Sent {
        if self.sending.swap(true, Ordering::SeqCst) {
            return Sent { busy: true, ..Sent::default() };
        }
        let _one = Sending(&self.sending);
        self.send_now(place, mark).unwrap_or_else(|why| {
            let mut status = guard(&self.status);
            if status.error != why.message {
                log::warn(NAME, &format!("明細の履歴を共有へ送れませんでした(あとで送り直します): {}", why.message));
            }
            status.error = why.message.clone();
            Sent { error: why.message, pending: pending_count(place).unwrap_or(0), ..Sent::default() }
        })
    }

    fn send_now(&self, place: &Place, mark: Mark) -> Out<Sent> {
        let now = Local::now().naive_local();
        let local = place.local()?;
        let mut cols = HEADER.join(", ");
        cols += ", 変更回数";
        let heads = rows(&local, &format!("SELECT {cols} FROM 明細履歴 WHERE 要送信 = 1 ORDER BY 出力日時, 送信ID LIMIT ?"),
                         &[SEND_BATCH.into()])?;
        if heads.is_empty() && guard(&self.status).purged_on == Some(now.date()) {
            return Ok(Sent::default());
        }
        guard(&self.status).try_at = now_db_string();
        if !place.folder.is_dir() {
            return out_of_reach(&place.folder);
        }
        let ids: Vec<String> = heads.iter().map(|r| r.get("送信ID").py_str()).collect();
        let details = if ids.is_empty() { vec![] } else {
            rows(&local, &format!("SELECT {} FROM 明細履歴_副番 WHERE 送信ID IN ({})", DETAIL.join(", "), marks(ids.len())), &texts(&ids))?
        };
        {
            let _lock = place.lock()?;
            let mut shared = open_shared(place, absent(place)?)?;
            // 途中で切れたら、閉じるときに全部戻る
            let tx = shared.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            write_rows(&tx, &heads, &details)?;
            self.purge(&tx, now, clock(&place.folder).map(|t| chrono::DateTime::<Local>::from(t).naive_local()))?;
            tx.commit()?;
        }
        // 送ったあとに変わった行は、送れたことにしない(変更回数が合う行だけに印が付く)
        let sent: Vec<(String, i64)> = heads.iter()
            .map(|r| (r.get("送信ID").py_str(), if let Value::Int(n) = r.get("変更回数") { *n } else { 0 })).collect();
        mark(&sent).map_err(raw)?;
        let done = Sent { sent: sent.len(), pending: count_pending(&local)?, ..Sent::default() };
        if done.sent > 0 {
            log::info(NAME, &format!("明細の履歴を共有へ送りました: {}枚(残り{}枚)", done.sent, done.pending));
        }
        let mut status = guard(&self.status);
        if !status.error.is_empty() {
            log::info(NAME, "明細の履歴を共有へ送れるようになりました");
        }
        status.purged_on = Some(now.date());
        status.error.clear();
        status.sent_at = now_db_string();
        Ok(done)
    }

    /// 共有の3年より前を消す。1日1回。`server` は共有フォルダの時計
    pub fn purge(&self, conn: &Connection, now: NaiveDateTime, server: Option<NaiveDateTime>) -> Out<i64> {
        let today = now.date().to_string();
        let last = rows(conn, "SELECT 値 FROM 整理記録 WHERE 項目 = '最後に整理した日'", &[])?;
        if last.first().is_some_and(|r| r.get("値").py_str() == today) {
            return Ok(0);
        }
        let skip = |reason: String| {
            let mut status = guard(&self.status);
            if status.purge_note != reason {
                log::warn(NAME, &reason);
            }
            status.purge_note = reason;
            Ok(0)
        };
        let Some(server) = server else {
            return skip("共有フォルダの時計を確かめられないので、古い履歴の整理を見送りました".into());
        };
        let gap = (server - now).abs();
        if gap > TimeDelta::days(1) {
            return skip(format!(
                "この PC の時計({})と共有フォルダの時計({})が{}日ほどずれているので、古い履歴の整理を見送りました。この PC の日時を確かめてください",
                now.format("%Y-%m-%d %H:%M"), server.format("%Y-%m-%d %H:%M"), gap.num_days()));
        }
        let limit = cutoff(now.date());
        let old = [Value::from(limit.as_str())];
        let total = number(conn, "SELECT COUNT(*) FROM 明細履歴", &[])?;
        let doomed = number(conn, "SELECT COUNT(*) FROM 明細履歴 WHERE 出力日時 < ?", &old)?;
        if doomed > PURGE_MIN_ROWS && doomed as f64 > total as f64 * 0.10 {
            return skip(format!(
                "{} より前の履歴が {doomed}枚(全体 {total}枚の {}%)あり、一度に消すには多すぎるので整理を見送りました。この PC の日時を確かめてください",
                &limit[..10], doomed * 100 / total.max(1)));
        }
        guard(&self.status).purge_note.clear();
        run(conn, "DELETE FROM 明細履歴_副番 WHERE 送信ID IN (SELECT 送信ID FROM 明細履歴 WHERE 出力日時 < ?)", &old)?;
        let count = run(conn, "DELETE FROM 明細履歴 WHERE 出力日時 < ?", &old)?;
        run(conn, "INSERT OR REPLACE INTO 整理記録 (項目, 値) VALUES ('最後に整理した日', ?)", &[today.into()])?;
        if count > 0 {
            log::info(NAME, &format!("共有の履歴を整理しました({} より前): {count}枚", &limit[..10]));
        }
        Ok(count)
    }

    // -------------------------------------------------------------- 様子
    /// 手元の送り残しと、共有の件数・期間
    pub fn status(self: &Arc<Self>, place: &Place, export_dir: &str, wait: Duration) -> Out<Map<String, J>> {
        let local = place.local()?;
        let mut out = {
            let s = guard(&self.status);
            json!({
                "pending": count_pending(&local)?, "sending": self.sending.load(Ordering::SeqCst),
                "local_count": number(&local, "SELECT COUNT(*) FROM 明細履歴", &[])?,
                "last_sent_at": s.sent_at, "last_try_at": s.try_at, "last_error": s.error, "purge_note": s.purge_note,
                "shared_path": place.path().display().to_string(), "keep_years": KEEP_YEARS,
                "cutoff": cutoff(Local::now().date_naive())[..10], "export_dir": export_dir,
                "shared_count": null, "shared_coils": null, "shared_oldest": "", "shared_newest": "", "shared_problem": "",
            })
        };
        let (me, at) = (self.clone(), place.clone());
        let read = bounded(wait, move || me.read_shared(&at, |c| {
            let row = &rows(c, "SELECT COUNT(*) AS n, MIN(出力日時) AS a, MAX(出力日時) AS b FROM 明細履歴", &[])?[0];
            Ok(json!({"shared_count": cell(row.get("n")), "shared_coils": number(c, "SELECT COUNT(*) FROM 明細履歴_副番", &[])?,
                      "shared_oldest": row.get("a").text_or_empty(), "shared_newest": row.get("b").text_or_empty()}))
        }));
        match read {
            Ok(J::Object(found)) => found.into_iter().for_each(|(k, v)| out[k] = v),
            Ok(_) => {}
            Err(why) => out["shared_problem"] = json!(why.message),
        }
        Ok(out.as_object().cloned().unwrap_or_default())
    }

    // -------------------------------------------------------------- 探す
    /// 紙を探す(新しい順)。共有に届かなければ、この PC の分から
    pub fn search(self: &Arc<Self>, place: &Place, find: &Find, wait: Duration, mark: Mark) -> Out<J> {
        let cond = find.conditions()?;
        let (me, at, by) = (self.clone(), place.clone(), cond.clone());
        let (mut source, mut note) = ("shared", String::new());
        let (list, total) = match bounded(wait, move || me.read_shared(&at, |c| search_in(c, &by))) {
            Ok(found) => found,
            Err(why) => {
                self.send(place, mark);
                source = "local";
                note = format!("共有に届かないため、この PC の分だけを探しました({})。", why.message);
                search_in(&place.local()?, &cond)?
            }
        };
        if total > list.len() as i64 {
            note += &format!("合う紙は{total}枚あります。新しい{}枚だけ並べています(期間・ロット番号で絞ってください)。", list.len());
        }
        Ok(json!({"ok": true, "rows": list, "total": total, "source": source, "note": note,
                  "limit": SEARCH_LIMIT, "load_limit": LOAD_LIMIT}))
    }

    /// 紙面を作り直すために読む。`ids` の順。見つからない紙があれば断る(頼んだ枚数と刷る枚数を食い違わせない)
    pub fn load(self: &Arc<Self>, place: &Place, ids: &[String], wait: Duration) -> Out<(Vec<Sheet>, &'static str)> {
        let mut seen = HashSet::new();
        let ids: Vec<String> = ids.iter().map(|i| strip(i).to_string()).filter(|i| !i.is_empty() && seen.insert(i.clone())).collect();
        if ids.is_empty() {
            return say("作り直す紙を選んでください。");
        }
        if ids.len() > LOAD_LIMIT {
            return say(format!("一度に作り直せるのは{LOAD_LIMIT}枚までです(いま{}枚)。", ids.len()));
        }
        let (me, at, want) = (self.clone(), place.clone(), ids.clone());
        let shared = bounded(wait, move || me.read_shared(&at, |c| read_sheets(c, &want))).unwrap_or_default();
        if shared.len() == ids.len() {
            return Ok((ids.iter().filter_map(|i| shared.get(i).cloned()).collect(), "shared"));
        }
        // まだ送れていない・届かない分は、この PC の手元から
        let local = read_sheets(&place.local()?, &ids)?;
        let found: Option<Vec<Sheet>> = ids.iter().map(|i| shared.get(i).or(local.get(i)).cloned()).collect();
        match found {
            Some(sheets) => Ok((sheets, if shared.is_empty() { "local" } else { "mixed" })),
            None => say("履歴に見つからない紙があります(3年より前で整理されたか、ほかの PC の分で共有に届かない)。"),
        }
    }

    // -------------------------------------------------------------- CSV
    /// 共有の履歴を CSV 2つ(明細・集計)に書く。`folder` は書き出し先を用意する(条件と共有を確かめたあとに呼ぶ)
    pub fn export(&self, place: &Place, find: &Find, folder: impl FnOnce() -> Result<PathBuf, String>) -> Out<J> {
        let cond = find.conditions()?;
        self.ensure_shared(place).map_err(|e| if e.said { e } else { shared_unopened(&e) })?;
        let folder = folder().map_err(|message| Fail { message, said: true })?;
        let span = format!("{}-{}_{}.csv", cond.start.format("%Y%m%d"), cond.end.format("%Y%m%d"), Local::now().format("%Y%m%d-%H%M%S"));
        let (detail_file, summary_file) = (format!("梱包明細履歴_明細_{span}"), format!("梱包明細履歴_集計_{span}"));

        let cols: Vec<String> = DETAIL_CSV.iter().map(|c| {
            format!("{}.{c}", if DETAIL[2..].contains(c) && *c != "ロット番号" || *c == "順" { "d" } else { "h" })
        }).collect();
        let sql = format!("SELECT {} FROM 明細履歴 h JOIN 明細履歴_副番 d ON d.送信ID = h.送信ID WHERE {} \
                           ORDER BY h.出力日時, h.ロット番号, h.No, d.順", cols.join(", "), cond.sql);
        let shared = read_only(place).map_err(|e| shared_unopened(&e))?;
        let found = rows(&shared, &sql, &cond.params);
        drop(shared);

        #[derive(Default)]
        struct Day {
            slips: HashSet<String>,
            replaced: HashSet<String>,
            cancelled: HashSet<String>,
            coils: i64,
            weight: f64,
        }
        let mut days: BTreeMap<(String, String), Day> = BTreeMap::new();
        let mut slips = HashSet::new();
        let mut text = csv_line(&DETAIL_CSV);
        let found = found.map_err(|e| Fail { message: format!("共有の履歴を読めません: {}", e.message), said: true })?;
        for row in &found {
            text += &csv_line(&row.0.iter().map(|(c, v)| excel_cell(c, v)).collect::<Vec<_>>());
            let id = row.get("送信ID").py_str();
            let day: String = row.get("出力日時").py_str().chars().take(10).collect();
            let of = days.entry((day, row.get("出力PC").py_str())).or_default();
            match row.get("状態").py_str().as_str() {
                REPLACED => drop(of.replaced.insert(id.clone())),
                CANCELLED => drop(of.cancelled.insert(id.clone())),
                _ => {
                    of.slips.insert(id.clone());
                    of.coils += 1;
                    of.weight += float(row.get("重量"));
                }
            }
            slips.insert(id);
        }
        write_csv(&folder.join(&detail_file), &text)?;
        let mut text = csv_line(&SUMMARY_CSV);
        for ((day, pc), d) in &days {
            text += &csv_line(&[day.clone(), excel_cell("出力PC", &pc.as_str().into()), d.slips.len().to_string(), d.coils.to_string(),
                                repr(one_place(d.weight)), d.replaced.len().to_string(), d.cancelled.len().to_string()]);
        }
        write_csv(&folder.join(&summary_file), &text)?;
        log::info(NAME, &format!("明細の履歴を書き出しました: {}({}行) / {summary_file}", folder.join(&detail_file).display(), found.len()));
        let note = if found.is_empty() { "その期間の履歴はありませんでした(見出しだけのファイルです)。" } else { "" };
        Ok(json!({"ok": true, "detail_file": detail_file, "summary_file": summary_file, "detail_rows": found.len(), "slips": slips.len(),
                  "summary_rows": days.len(), "folder": folder.display().to_string(), "note": note}))
    }
}

fn shared_unopened(e: &Fail) -> Fail {
    Fail { message: format!("共有の履歴を開けません: {}", e.message), said: true }
}

/// Python の `round(x, 1)`(2進の値のまま、近い側へ)
fn one_place(v: f64) -> f64 {
    format!("{v:.1}").parse().unwrap_or(v)
}

fn float(v: &Value) -> f64 {
    match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        other => crate::pynum::py_float(&other.py_str()).unwrap_or(0.0),
    }
}

fn write_csv(path: &Path, text: &str) -> Out<()> {
    let write = || {
        let mut out = std::fs::File::create(path)?;
        out.write_all("\u{feff}".as_bytes())?;
        out.write_all(text.as_bytes())
    };
    write().map_err(|e: std::io::Error| Fail { message: format!("CSV を書けません: {}", os_error(&e, path)), said: true })
}

fn cell(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(f) => json!(f),
        other => json!(other.py_str()),
    }
}

fn count_pending(local: &Connection) -> Out<i64> {
    number(local, "SELECT COUNT(*) FROM 明細履歴 WHERE 要送信 = 1", &[])
}

/// この PC にまだ送っていない紙の枚数(共有には触らない)
pub fn pending_count(place: &Place) -> Out<i64> {
    count_pending(&place.local()?)
}

/// 同じ送信IDは増やさない。無ければ足す → 変わる列を書き換える
fn write_rows(conn: &Connection, heads: &[Row], details: &[Row]) -> Out<()> {
    let add = format!("INSERT OR IGNORE INTO 明細履歴 ({}) VALUES ({})", HEADER.join(", "), marks(HEADER.len()));
    let change = format!("UPDATE 明細履歴 SET {} WHERE 送信ID = ?", MUTABLE.map(|c| format!("{c} = ?")).join(", "));
    let coil = format!("INSERT OR IGNORE INTO 明細履歴_副番 ({}) VALUES ({})", DETAIL.join(", "), marks(DETAIL.len()));
    let pick = |r: &Row, cols: &[&str]| cols.iter().map(|c| r.get(c).clone()).collect::<Vec<_>>();
    for r in heads {
        run(conn, &add, &pick(r, &HEADER))?;
        let mut values = pick(r, &MUTABLE);
        values.push(r.get("送信ID").clone());
        run(conn, &change, &values)?;
    }
    for r in details {
        run(conn, &coil, &pick(r, &DETAIL))?;
    }
    Ok(())
}

// ------------------------------------------------------------------ 探す条件
/// 画面に打たれた条件
#[derive(Debug, Clone, Default)]
pub struct Find {
    pub from: String,
    pub to: String,
    pub lot: String,
    pub fuban: String,
}

#[derive(Debug, Clone)]
struct Cond {
    sql: String,
    params: Vec<Value>,
    start: NaiveDate,
    end: NaiveDate,
}

fn date(text: &str, name: &str) -> Out<NaiveDate> {
    // `strptime("%Y-%m-%d")`: 年は4桁、月日は1〜2桁
    let parts: Vec<&str> = strip(text).split('-').collect();
    let digits = |t: &str, max: usize| (1..=max).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit());
    let read = match parts[..] {
        [y, m, d] if y.len() == 4 && digits(y, 4) && digits(m, 2) && digits(d, 2) =>
            NaiveDate::from_ymd_opt(y.parse().unwrap_or(0), m.parse().unwrap_or(0), d.parse().unwrap_or(0)).filter(|d| d.year() > 0),
        _ => None,
    };
    read.map_or_else(|| say(format!("{name}の日付が読めません(例: 2026-09-01)。")), Ok)
}

impl Find {
    fn conditions(&self) -> Out<Cond> {
        let (start, end) = (date(&self.from, "はじめ")?, date(&self.to, "おわり")?);
        if start > end {
            return say("はじめの日付が、おわりの日付より後になっています。");
        }
        let after = end + TimeDelta::days(1);
        let mut sql = "h.出力日時 >= ? AND h.出力日時 < ?".to_string();
        let mut params: Vec<Value> = vec![format!("{start} 00:00:00").into(), format!("{after} 00:00:00").into()];
        let lot = strip(&self.lot).to_uppercase();
        if !lot.is_empty() {
            sql += " AND h.ロット番号 LIKE ? ESCAPE '\\'";
            params.push(format!("{}%", lot.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")).into());
        }
        let fuban: String = self.fuban.chars().filter(|c| !crate::pynum::is_space(*c)).collect();
        if !fuban.is_empty() {
            sql += " AND EXISTS (SELECT 1 FROM 明細履歴_副番 d WHERE d.送信ID = h.送信ID AND d.副番 = ?)";
            params.push(fuban.into());
        }
        Ok(Cond { sql, params, start, end })
    }
}

fn search_in(conn: &Connection, by: &Cond) -> Out<(Vec<J>, i64)> {
    let total = number(conn, &format!("SELECT COUNT(*) FROM 明細履歴 h WHERE {}", by.sql), &by.params)?;
    let mut params = by.params.clone();
    params.push(SEARCH_LIMIT.into());
    let found = rows(conn, &format!(
        "SELECT {}, (SELECT group_concat(副番, ' ') FROM (SELECT 副番 FROM 明細履歴_副番 d WHERE d.送信ID = h.送信ID ORDER BY d.順)) \
         AS 副番の並び FROM 明細履歴 h WHERE {} ORDER BY h.出力日時 DESC, h.ロット番号, h.No LIMIT ?",
        SEARCH.map(|c| format!("h.{c}")).join(", "), by.sql), &params)?;
    let list = found.iter().map(|r| J::Object(r.0.iter().map(|(k, v)| (k.clone(), cell(v))).collect())).collect();
    Ok((list, total))
}

// ------------------------------------------------------------------ 紙面に戻す
/// 履歴の紙1枚(記録のとおり)
#[derive(Debug, Clone)]
pub struct Sheet {
    pub id: String,
    pub slip: Slip,
    /// 開いたときに刷られた右上の文字。記録が無ければ空
    pub qa: String,
    state: String,
}

fn read_sheets(conn: &Connection, ids: &[String]) -> Out<HashMap<String, Sheet>> {
    let (list, params) = (marks(ids.len()), texts(ids));
    let mut coils: HashMap<String, Vec<Row>> = HashMap::new();
    let heads = rows(conn, &format!("SELECT {} FROM 明細履歴 WHERE 送信ID IN ({list})", HEADER.join(", ")), &params)?;
    let sql = format!("SELECT {} FROM 明細履歴_副番 WHERE 送信ID IN ({list}) ORDER BY 送信ID, 順", DETAIL.join(", "));
    for r in rows(conn, &sql, &params)? {
        coils.entry(r.get("送信ID").py_str()).or_default().push(r);
    }
    Ok(heads.iter().map(|h| {
        let id = h.get("送信ID").py_str();
        let coils = coils.remove(&id).unwrap_or_default();
        let jou = |c: &Row| float(c.get("丈")) as usize;
        let mut weights = vec![0.0; coils.iter().map(jou).max().unwrap_or(0)];
        for c in coils.iter().filter(|c| jou(c) >= 1) {
            weights[jou(c) - 1] = float(c.get("重量"));
        }
        let slip = Slip {
            lot: h.get("ロット番号").py_str(),
            no: float(h.get("No")) as i64,
            keys: coils.iter().map(|c| c.get("副番").py_str()).collect(),
            weights,
            hand_size: h.get("手入力サイズ").text_or_empty(),
            hand_lotno: h.get("手入力ロット番号").text_or_empty(),
        };
        (id.clone(), Sheet { id, slip, qa: h.get("右上の文字").text_or_empty(), state: h.get("状態").py_str() })
    }).collect())
}

/// 履歴から明細票を作り直した画面。右上は、その紙を開いたときの文字(記録が無ければ、いまの文字)
pub fn page(sheets: &[Sheet], current_qa: &str, source: &str, badge: &str) -> String {
    let names = |pick: &dyn Fn(&Sheet) -> bool| sheets.iter().filter(|s| pick(s)).map(|s| s.slip.name()).collect::<Vec<_>>().join("・");
    let place = match source {
        "shared" => "全ラインの履歴",
        "local" => "この PC の履歴",
        _ => "全ラインの履歴(一部はこの PC の履歴)",
    };
    let mut notes = vec![format!("{place}から作り直した紙面です（{}枚）。記録のとおりに組んでいます。", sheets.len())];
    let mut add = |who: String, text: String| if !who.is_empty() { notes.push(who + &text) };
    add(names(&|s| s.state == REPLACED), " は、このあと作り直されています（同じNoの新しい紙が履歴にあります）。".into());
    add(names(&|s| s.state == CANCELLED), " は、このあと全クリアで取り消されています（この紙は使いません）。".into());
    add(names(&|s| s.qa.is_empty()), format!(" は右上の文字の記録が無いため、いまの文字（{current_qa}）で刷ります。"));
    let title = match sheets {
        [one] => one.slip.name(),
        [first, ..] => format!("{} ほか", first.slip.lot),
        [] => String::new(),
    };
    let slips: Vec<Slip> = sheets.iter().map(|s| s.slip.clone()).collect();
    let qas: Vec<String> = sheets.iter().map(|s| if s.qa.is_empty() { current_qa.into() } else { s.qa.clone() }).collect();
    crate::report::history_page(&format!("履歴 {title}"), &slips, &qas, &notes.join(" "), badge)
}
