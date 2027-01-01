//! 取り込み(元: `data_sync.py`)。共有の梱包資材マスタと仕掛台帳を手元へ写し、計算は手元だけを引く
//!
//! ```text
//! 元が変わったか = 目印(本体・-wal・-journal の大きさと更新時刻)が、前に取り込んだときと一致しない
//!   マスタ・コイル実績 … 画面を開いたとき・計算Start のときに、その場で取り込み直す(小さい)
//!   仕掛台帳           … 帯で知らせる(大きい)。15分おきの見比べでは取り込み直す
//! ```
//! 目印は**読む前に**取る。表は総入れ替え。読めない・届かないときは手元を前の中身のまま残す

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::{json, Value as J};

use super::coil_results;
use super::config::{Config, Places, LOT_TABLES};
use super::import_specs::{lot_spec, master_spec, Spec, LOT, LOT_SOURCE, MASTER, OPTIONAL_MASTER, OUTER_CONDITION};
use super::jobs::Jobs;
use super::outer_condition;
use crate::log;
use crate::master_browse::commas;
use crate::pynum::{strip, Value};
use crate::source_copy::{self, file_name, with_suffix};
use crate::source_db::{self, find, find_named, locator, quote_identifier};
use crate::sqlite_toolkit::{enable_wal, error_text, now_db_string, select};

const NAME: &str = "coil_tool.data_sync";
/// ほかの取り込み直しの終わりを待つ上限
const REFRESH_WAIT: Duration = Duration::from_secs(60);
const CREATED_NOTE: &str = "取り込み元に無かったので作りました(いまの規則と同じ 2行)。これからはマスタ(この表)が優先です";

/// 1つの表の取り込み結果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableResult {
    pub table: String,
    pub ok: bool,
    pub rows: i64,
    pub source: String,
    pub error: String,
    /// 取り込み元に無かった列
    pub filled: Vec<&'static str>,
    /// 鍵が重なって飛ばした行の鍵(黙って捨てない)
    pub duplicates: Vec<String>,
    /// 知らせ(失敗ではない)
    pub note: String,
}

impl TableResult {
    pub fn failed(table: &str, source: Option<&Path>, error: impl Into<String>) -> Self {
        Self { table: table.into(), source: source.map_or(String::new(), shown), error: error.into(), ..Self::default() }
    }
    fn unchanged(table: &str, rows: i64, source: &Path) -> Self {
        Self { table: table.into(), ok: true, rows, source: shown(source), ..Self::default() }
    }
}

/// 全部がそろって取り込めたか
pub fn all_ok(tables: &[TableResult]) -> bool {
    !tables.is_empty() && tables.iter().all(|t| t.ok)
}

/// 取り込みの記録の1行
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub table: String,
    pub at: String,
    pub file: String,
    pub rows: i64,
    stamp: String,
    checked: String,
}
impl Record {
    pub fn checked(&self) -> &str {
        if self.checked.is_empty() { &self.at } else { &self.checked }
    }
}
type Known = Vec<Record>;

fn known<'a>(records: &'a Known, table: &str) -> Option<&'a Record> {
    records.iter().find(|r| r.table == table)
}

pub fn shown(path: &Path) -> String {
    path.display().to_string()
}
pub fn second_note(table: &str) -> String {
    format!("{table}(2つ目)")
}
pub(crate) fn must<T>(got: rusqlite::Result<T>) -> T {
    got.unwrap_or_else(|e| panic!("{}", error_text(&e)))
}
pub(crate) fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}

/// 取り込み元の目印。見られなければ空(中身は読まない)
pub fn source_stamp(path: &Path) -> String {
    let mut parts = vec![];
    for extra in ["", "-wal", "-journal"] {
        match std::fs::metadata(with_suffix(path, extra)).and_then(|m| Ok((m.len(), m.modified()?))) {
            Ok((size, at)) => {
                let ns = at.duration_since(UNIX_EPOCH).map_or_else(|e| -(e.duration().as_nanos() as i128), |d| d.as_nanos() as i128);
                parts.push(format!("{size}:{ns}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !extra.is_empty() => parts.push("-".into()),
            Err(_) => return String::new(),
        }
    }
    parts.join("|")
}

/// 前と同じ中身か。場所が同じで、目印が一致するときだけ
fn same_source(record: Option<&Record>, path: &Path) -> bool {
    record.is_some_and(|r| r.file == shown(path) && !r.stamp.is_empty() && r.stamp == source_stamp(path))
}

/// 覚えている写しを捨てる(目印が同じでも中身だけ変わることがある)
pub fn forget_copies<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) {
    for path in paths {
        source_copy::shared().forget(Some(path));
    }
}

/// 列の一覧。読めなくても空(「表がありません」と言う)
fn columns(path: &Path, table: &str) -> Vec<String> {
    source_db::table_columns(path, table).unwrap_or_default()
}

// ------------------------------------------------------------------ 探す
impl Places {
    /// 梱包資材マスタ。名前で無ければフォルダの sqlite3(仕掛台帳は除く)
    pub fn find_master(&self, name: &str) -> Option<PathBuf> {
        find(&self.master_dir, &[name]).or_else(|| {
            source_db::list_source_files(&self.master_dir).into_iter()
                .find(|p| !source_db::stem_of(&file_name(p)).to_uppercase().starts_with("SIKA"))
        })
    }

    /// 仕掛台帳。第1パスを3回見てから、第2パスへ
    pub fn find_lot(&self, cfg: &Config, table: &str) -> Option<PathBuf> {
        let name = cfg.lot_file(table)?;
        locator().locate(&self.lot_dirs[0], name, false).path.or_else(|| self.find_second(table))
    }

    pub fn find_second(&self, table: &str) -> Option<PathBuf> {
        find_named(self.lot_dirs.get(1)?, self.second_name(table)?)
    }
}

/// 第2パスのファイルに足りない列。読めなければ空
pub fn second_missing_columns(path: &Path, table: &str) -> Vec<&'static str> {
    let have = columns(path, LOT_SOURCE);
    if have.is_empty() { vec![] } else { lot_spec(table).map_or(vec![], |s| s.missing(&have)) }
}

// ------------------------------------------------------------------ 確かめた結果
/// 取り込み元の大きさ・更新時刻を見た結果
#[derive(Debug, Clone, Default)]
pub struct Check {
    pub master: Vec<String>,
    pub lot: Vec<String>,
    pub coil: bool,
    /// 任意の表。取り込み直すが、「古い」には数えない
    optional: Vec<String>,
    /// 見つからない・届かない
    unverified: Vec<String>,
    master_path: Option<PathBuf>,
}

/// 写しの新しさ(帯・計算Start)
#[derive(Debug, Clone, Default)]
pub struct Freshness {
    pub importing: bool,
    pub check: Check,
    pub refreshed: Vec<String>,
    pub errors: Vec<String>,
    pub reason: &'static str,
}

impl Freshness {
    pub fn lot_changed(&self) -> bool {
        !self.check.lot.is_empty()
    }
    pub fn message(&self) -> &'static str {
        stale_message(self.reason)
    }
    pub fn refreshed_note(&self) -> String {
        if self.refreshed.is_empty() {
            return String::new();
        }
        format!("共有の取り込み元が変わっていたので、手元へ取り込み直しました({})", self.refreshed.join("・"))
    }
}

pub fn stale_message(reason: &str) -> &'static str {
    match reason {
        "not_imported" => "まだ取り込んでいません",
        "date_changed" => "取り込み元を確かめられないまま、取り込んだ日から日付が変わりました",
        "source_changed" => "共有の取り込み元が変わりました(手元はまだ前の写しです)",
        "importing" => "取り込み中です",
        _ => "",
    }
}

// ------------------------------------------------------------------ 取り込む
pub struct Sync {
    pub cfg: Config,
    pub jobs: Jobs,
    /// いま取り込んでいる数(表の間で新旧が混ざるので、その間の計算は断る)
    busy: AtomicUsize,
    /// 動かしている間の取り込み直しは1つずつ
    refresh: (Mutex<bool>, Condvar),
    /// 取り込み・マスタの書き込みのたびに進む
    changes: AtomicU64,
}

struct Importing<'a>(&'a AtomicUsize);
impl Drop for Importing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
struct Refreshing<'a>(&'a (Mutex<bool>, Condvar));
impl Drop for Refreshing<'_> {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.0 .1.notify_one();
    }
}

impl Sync {
    pub fn new(cfg: Config) -> Self {
        let jobs = Jobs::open(cfg.known.cache.join("jobs.json"));
        Self { cfg, jobs, busy: AtomicUsize::new(0), refresh: Default::default(), changes: AtomicU64::new(0) }
    }

    /// 手元DB(表は Python が起動時に作ってある)
    pub fn db(&self) -> Connection {
        let open = || {
            let conn = Connection::open(&self.cfg.known.db)?;
            conn.busy_timeout(Duration::from_secs(10))?;
            conn.pragma_update(None, "foreign_keys", 1)?;
            enable_wal(&conn);
            Ok(conn)
        };
        must(open())
    }

    fn importing(&self) -> Importing<'_> {
        self.busy.fetch_add(1, Ordering::SeqCst);
        Importing(&self.busy)
    }
    pub fn is_importing(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0 || self.jobs.running_kind() == Some("import")
    }
    fn refresh_turn(&self) -> Option<Refreshing<'_>> {
        let held = self.refresh.0.lock().unwrap_or_else(|e| e.into_inner());
        let (mut held, wait) = self.refresh.1.wait_timeout_while(held, REFRESH_WAIT, |h| *h).unwrap_or_else(|e| e.into_inner());
        if wait.timed_out() {
            return None;
        }
        *held = true;
        Some(Refreshing(&self.refresh))
    }

    pub(crate) fn bump(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
    }
    /// 手元の写しの「世代」。計算したときと違えば、そのあとマスタか台帳が変わっている
    pub fn generation(&self, conn: &Connection) -> String {
        use sha1::Digest;
        let sql = "SELECT テーブル名, 取り込み日時, 元ファイル, 件数, 元の目印 FROM 取り込み履歴 ORDER BY テーブル名";
        let rows = select(conn, sql, &[], &utf8).unwrap_or_default();
        let text = format!("{} {rows:?}", self.changes.load(Ordering::SeqCst));
        sha1::Sha1::digest(text).iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    pub fn records(&self, conn: &Connection) -> Known {
        let sql = "SELECT テーブル名, 取り込み日時, 元ファイル, 件数, 元の目印, 確かめた日時 FROM 取り込み履歴";
        let rows = crate::sqlite_toolkit::fetch_all(conn, sql, &[], "SELECT", Default::default()).unwrap_or_default();
        rows.iter().map(|r| Record {
            table: r.get("テーブル名").text_or_empty(), at: r.get("取り込み日時").text_or_empty(), file: r.get("元ファイル").text_or_empty(),
            rows: if let Value::Int(n) = r.get("件数") { *n } else { 0 },
            stamp: r.get("元の目印").text_or_empty(), checked: r.get("確かめた日時").text_or_empty(),
        }).collect()
    }

    pub(crate) fn record_in(conn: &Connection, table: &str, path: &Path, rows: i64, stamp: &str) -> rusqlite::Result<()> {
        let now = now_db_string();
        conn.execute("INSERT OR REPLACE INTO 取り込み履歴 (テーブル名, 取り込み日時, 元ファイル, 件数, 元の目印, 確かめた日時) VALUES (?, ?, ?, ?, ?, ?)",
                     rusqlite::params![table, now, shown(path), rows, stamp, now]).map(drop)
    }
    fn record(&self, conn: &Connection, table: &str, path: &Path, rows: i64, stamp: &str) {
        must(Self::record_in(conn, table, path, rows, stamp));
        self.bump();
    }

    // -------------------------------------------------------------- 1つの表
    /// 全入れ替え。半分だけ新しい写しは残さない
    fn import_table(&self, conn: &Connection, spec: &Spec, path: &Path, from: &str) -> TableResult {
        let table = spec.table;
        let failed = |why: String| TableResult::failed(table, Some(path), why);
        let stamp = source_stamp(path);
        let available = columns(path, from);
        if available.is_empty() {
            return failed(format!("取り込み元にテーブル「{from}」がありません"));
        }
        let missing = spec.missing(&available);
        if !missing.is_empty() {
            return failed(format!("取り込み元に列がありません: {}", missing.join(", ")));
        }
        let filled = spec.filled(&available);
        let rows = match source_db::read_table(path, from) {
            Ok(rows) => rows,
            Err(why) => return TableResult { filled, ..failed(format!("取り込み元を読めません: {why}")) },
        };
        let (rows, duplicates) = spec.drop_duplicates(rows.iter().filter_map(|r| spec.convert(r)).collect());
        if !duplicates.is_empty() {
            let few: Vec<&str> = duplicates.iter().take(5).map(String::as_str).collect();
            log::warn(NAME, &format!("取り込み {table}: 鍵が重なる行を {} 件飛ばしました(先の行を残しました): {}", duplicates.len(), few.join(", ")));
        }
        if let Err(e) = write_rows(conn, spec, "REPLACE", &rows) {
            let why = error_text(&e);
            log::warn(NAME, &format!("取り込み失敗 {table}: {why}"));
            return TableResult { filled, duplicates, ..failed(format!("手元のDBへ書けませんでした: {why}")) };
        }
        let n = rows.len() as i64;
        self.record(conn, table, path, n, &stamp);
        log::info(NAME, &format!("取り込み {table}: {n} 件 ({})", file_name(path)));
        TableResult { table: table.into(), ok: true, rows: n, source: shown(path), filled, duplicates, ..Default::default() }
    }

    /// 共有にまだ無いことがある表。無ければ共有に作ってから写す。
    /// **読めないのを「無い」と取り違えない**(作らない・手元を消さない・記録しない)
    fn import_optional(&self, conn: &Connection, path: &Path) -> TableResult {
        let table = OUTER_CONDITION;
        let failed = |why: String| TableResult::failed(table, Some(path), why);
        let unread = |why: String| failed(format!("取り込み元を読めません: {why}"));
        let mut stamp = source_stamp(path);
        let mut available = match source_db::table_columns(path, table) {
            Ok(c) => c,
            Err(why) => return unread(why),
        };
        let (mut created, mut why) = (false, String::new());
        if available.is_empty() {
            let (name, master) = (file_name(path), &self.cfg.known.master_db);
            if name.to_lowercase() != master.to_lowercase() {
                why = format!("{name} は {master} ではないので作りません");      // 別の sqlite を拾っていたら書いてしまう
            } else {
                match outer_condition::create_in_source(path) {
                    Err(e) => {
                        log::warn(NAME, &format!("取り込み元に {table} を作れませんでした(プログラムの規則で決めます): {e}"));
                        why = e;
                    }
                    Ok(made) => {
                        source_copy::shared().forget(Some(path));
                        stamp = source_stamp(path);
                        available = match source_db::table_columns(path, table) {
                            Ok(c) => c,
                            Err(why) => return unread(why),
                        };
                        if made {
                            created = true;
                            log::info(NAME, &format!("取り込み元に無かったので {table} を作りました: {}", shown(path)));
                        }
                        if available.is_empty() {
                            return failed("取り込み元に表を作ろうとしたら「もうある」と断られましたが、読むと見えません。\
                                           しばらくして取り込み直してください".into());
                        }
                    }
                }
            }
        }
        if available.is_empty() {
            if let Err(e) = outer_condition::drop_local(conn) {
                return failed(format!("手元のDBへ書けませんでした: {}", error_text(&e)));
            }
            // 目印は残す(残さないと、計算Start のたびに読み取り専用の共有へ作りに行く)
            self.record(conn, table, path, 0, &stamp);
            let why = if why.is_empty() { "理由不明" } else { &why };
            return TableResult {
                note: format!("まだありません。自動で作れませんでした({why})。次の取り込みでまた作ります(マスタ管理の「表を作る」でも作れます)。\
                               作るまでは 1C1103 のパレット種類をプログラムの規則で決めます"),
                ..TableResult::unchanged(table, 0, path)
            };
        }
        let missing = OPTIONAL_MASTER.missing(&available);
        if !missing.is_empty() {
            return failed(format!("取り込み元に列がありません: {}", missing.join(", ")));
        }
        // 有ったか分からないときは消さない
        let existed = outer_condition::present_strict(conn).unwrap_or(true);
        must(outer_condition::ensure_local(conn));
        let mut result = self.import_table(conn, &OPTIONAL_MASTER, path, table);
        if !result.ok && !existed {
            must(outer_condition::drop_local(conn));
        }
        if created {
            if result.ok {
                let rest = if result.note.is_empty() { String::new() } else { format!("。{}", result.note) };
                result.note = format!("{CREATED_NOTE}{rest}");
            }
            self.catch_up_master(conn, path, table);         // 表を作ったので、ファイルの目印が変わった
        }
        result
    }

    fn import_master_table(&self, conn: &Connection, table: &str, path: &Path) -> TableResult {
        if table == OUTER_CONDITION {
            return self.import_optional(conn, path);
        }
        match master_spec(table) {
            Some(spec) => self.import_table(conn, spec, path, table),
            None => TableResult::failed(table, None, format!("取り込みの定義がありません: {table}")),
        }
    }

    /// 仕掛台帳の1表。両方にあれば第1パスが正。第1パスに無いロット・受注だけ第2パスから足す
    fn import_lot_table(&self, conn: &Connection, places: &Places, table: &str, path: &Path) -> TableResult {
        let why = self.held_back(conn, places, table, path);
        if !why.is_empty() {
            log::warn(NAME, &why);
            return TableResult::failed(table, None, why);
        }
        let Some(spec) = lot_spec(table) else { return TableResult::failed(table, None, format!("取り込みの定義がありません: {table}")) };
        let mut result = self.import_table(conn, spec, path, LOT_SOURCE);
        if let Some(second) = places.find_second(table).filter(|s| result.ok && s != path) {
            self.merge_second(conn, spec, &second, &mut result);
        }
        result
    }

    fn merge_second(&self, conn: &Connection, spec: &Spec, path: &Path, result: &mut TableResult) {
        let (table, name) = (spec.table, file_name(path));
        let stamp = source_stamp(path);
        let missing = second_missing_columns(path, table);
        if !missing.is_empty() {
            result.note = format!("第2パスのファイル {name} に列がありません: {}(第2パスからは足していません)", missing.join(", "));
            self.record(conn, &second_note(table), path, 0, &stamp);     // 見たことは残す
            return;
        }
        let rows = match source_db::read_table(path, LOT_SOURCE) {
            Ok(rows) => rows,
            Err(why) => {
                result.note = format!("第2パスのファイルを読めませんでした({why})");
                return;
            }
        };
        let key = if table == "仕掛受注" { "受注番号" } else { "ロット番号" };
        let at = spec.at(key);
        let sql = format!("SELECT DISTINCT {key} AS k FROM {table}");
        let have: std::collections::HashSet<String> = must(select(conn, &sql, &[], &utf8)).iter().map(|r| r.get("k").py_str()).collect();
        let adding: Vec<Vec<Value>> = rows.iter().filter_map(|r| spec.convert(r))
            .filter(|r| Some(r[at].py_str()).is_some_and(|k| !strip(&k).is_empty() && !have.contains(&k))).collect();
        if let Err(e) = write_rows(conn, spec, "IGNORE", &adding) {
            result.note = format!("第2パスから足せませんでした({})", error_text(&e));
            log::warn(NAME, &format!("第2パスから足せませんでした {table}: {}", error_text(&e)));
            return;
        }
        let n = adding.len() as i64;
        self.record(conn, &second_note(table), path, n, &stamp);
        if n > 0 {
            result.rows += n;
            let keys: std::collections::HashSet<String> = adding.iter().map(|r| r[at].py_str()).collect();
            result.note = format!("第1パスに無い{} {}件({}行)を第2パス({name})から足しました", if key == "受注番号" { "受注" } else { "ロット" },
                                  commas(keys.len() as i64), commas(n));
        }
        log::info(NAME, &format!("取り込み {table}: 2つ目({})から {n} 行足しました", shown(path)));
    }

    /// 第1パスに**届かない**ので、第2パスのファイルで総入れ替えしないときの理由
    fn held_back(&self, conn: &Connection, places: &Places, table: &str, path: &Path) -> String {
        let primary = &places.lot_dirs[0];
        if path.parent() == Some(primary) {
            return String::new();
        }
        let sql = "SELECT 元ファイル FROM 取り込み履歴 WHERE テーブル名 = ?";
        let rows = select(conn, sql, &[table.into()], &utf8).unwrap_or_default();
        let last = rows.first().map_or(String::new(), |r| r.get("元ファイル").text_or_empty());
        let last = Path::new(&last);
        if last.as_os_str().is_empty() || last == path || last.parent() != Some(primary) {
            return String::new();
        }
        let name = file_name(path);
        let located = locator().locate(primary, self.cfg.lot_file(table).unwrap_or(&name), false);
        if located.absent() {
            return String::new();
        }
        let dir = primary.display();
        if located.path.is_some() {
            format!("{table}: 1つ目({dir})のファイルが見つかったので、{name} では入れ替えず、次の取り込みで1つ目から読みます")
        } else {
            format!("{table}: 1つ目のフォルダ({dir})に届かないので、手元は前の中身のままにしました\
                     ({name} で入れ替えていません。届くようになったら取り込み直します)")
        }
    }

    fn import_lot_one(&self, conn: &Connection, places: &Places, table: &str) -> TableResult {
        if let Some(path) = places.find_lot(&self.cfg, table) {
            return self.import_lot_table(conn, places, table, &path);
        }
        let dirs: Vec<String> = places.lot_dirs.iter().map(|d| shown(d)).collect();
        let second = if dirs.len() > 1 { format!("(第2パスは {} で探しました)", places.second_name(table).unwrap_or("")) } else { String::new() };
        TableResult::failed(table, None, format!("{} が見つかりません: {}{second}", self.cfg.lot_file(table).unwrap_or(""), dirs.join(" / ")))
    }

    // -------------------------------------------------------------- まとめて
    /// 「いま取り込む」。1つ失敗しても残りは続ける
    pub fn import_all(&self, conn: &Connection) -> Vec<TableResult> {
        locator().forget();
        let places = self.cfg.places();
        forget_copies(&self.source_paths(&places));
        let _busy = self.importing();
        let mut out = self.import_masters(conn, &places);
        out.extend(LOT.iter().map(|s| self.import_lot_one(conn, &places, s.table)));
        out.extend(coil_results::import(self, conn, &places));
        if all_ok(&out) {
            log::info(NAME, &format!("取り込み完了: {} 件", out.iter().map(|t| t.rows).sum::<i64>()));
        } else {
            out.iter().filter(|t| !t.ok).for_each(|t| log::warn(NAME, &format!("取り込めませんでした {}: {}", t.table, t.error)));
        }
        out
    }

    /// 置き場所の1つの枠を変えたあと、その枠の表だけ取り込む
    pub fn import_group(&self, conn: &Connection, group: &str) -> Vec<TableResult> {
        let places = self.cfg.places();
        forget_copies(&self.source_paths(&places));
        let mut out = vec![];
        if group == "master" {
            out.extend(self.import_masters(conn, &places));
        }
        if ["lot", "second"].contains(&group) {
            let _busy = self.importing();
            out.extend(LOT.iter().map(|s| self.import_lot_one(conn, &places, s.table)));
        }
        if ["lot", "konpo", "second"].contains(&group) {
            out.extend(coil_results::import(self, conn, &places));
        }
        out
    }

    fn import_masters(&self, conn: &Connection, places: &Places) -> Vec<TableResult> {
        let _busy = self.importing();
        match places.find_master(&self.cfg.known.master_db) {
            Some(path) => master_tables().map(|t| self.import_master_table(conn, t, &path)).collect(),
            None => MASTER.iter().map(|s| {
                TableResult::failed(s.table, None, format!("梱包資材マスタが見つかりません: {}", places.master_dir.display()))
            }).collect(),
        }
    }

    fn source_paths(&self, places: &Places) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = places.find_master(&self.cfg.known.master_db).into_iter().collect();
        let lots = LOT.iter().flat_map(|s| [places.find_lot(&self.cfg, s.table), places.find_second(s.table)]).flatten();
        for path in lots.chain(coil_results::sources(places)) {
            if !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }

    /// 起動のとき。**変わったものだけ**。進み具合は `(済んだ数, 全部の数, いま何を)`
    pub fn auto_import(&self, conn: &Connection, progress: &dyn Fn(usize, usize, &str)) -> Vec<TableResult> {
        let _busy = self.importing();
        let places = self.cfg.places();
        let mut plan: Vec<(&str, PathBuf)> = vec![];
        if let Some(master) = places.find_master(&self.cfg.known.master_db) {
            plan.extend(master_tables().map(|t| (t, master.clone())));
        }
        plan.extend(LOT.iter().filter_map(|s| Some((s.table, places.find_lot(&self.cfg, s.table)?))));
        let records = self.records(conn);
        let (mut out, mut same) = (vec![], vec![]);
        for (i, (table, path)) in plan.iter().enumerate() {
            progress(i, plan.len(), &format!("{table} を取り込み中"));
            let is_lot = lot_spec(table).is_some();
            let second = places.find_second(table).filter(|s| is_lot && s != path);
            let record = known(&records, table);
            if same_source(record, path) && second.is_none_or(|s| same_source(known(&records, &second_note(table)), &s)) {
                out.push(TableResult::unchanged(table, record.map_or(0, |r| r.rows), path));
                same.push(table.to_string());
            } else if is_lot {
                out.push(self.import_lot_table(conn, &places, table, path));
            } else {
                out.push(self.import_master_table(conn, table, path));
            }
        }
        if coil_results::wanted(&places) {
            let files = coil_results::sources(&places);
            let record = known(&records, coil_results::TABLE);
            if coil_unchanged(&records, &files) {
                out.push(TableResult::unchanged(coil_results::TABLE, record.map_or(0, |r| r.rows), &files[0]));
                same.push(coil_results::TABLE.into());
            } else {
                out.extend(coil_results::import(self, conn, &places));
            }
        }
        touch_checked(conn, &same);
        if plan.is_empty() {
            log::warn(NAME, &format!("取り込み元が1つも見つかりません: マスタ={} 台帳={}", places.master_dir.display(), places.lot_dirs[0].display()));
        }
        progress(plan.len(), plan.len(), "取り込み完了");
        out
    }

    /// 仕掛台帳だけ(帯の「いま取り込む」・15分おきの見比べ)
    pub fn reimport_lot(&self, conn: &Connection) -> Vec<TableResult> {
        let _busy = self.importing();
        let places = self.cfg.places();
        LOT.iter().map(|s| {
            forget_copies([places.find_lot(&self.cfg, s.table), places.find_second(s.table)].iter().flatten());
            self.import_lot_one(conn, &places, s.table)
        }).collect()
    }

    /// マスタ管理が共有へ書いたあと、その表だけ手元を追いつかせる
    pub fn reimport_master(&self, conn: &Connection, table: &str, path: Option<&Path>) -> TableResult {
        let found = path.map(PathBuf::from).or_else(|| self.cfg.places().find_master(&self.cfg.known.master_db));
        let Some(found) = found else { return TableResult::failed(table, None, "取り込み元が見つかりません") };
        let _busy = self.importing();
        source_copy::shared().forget(Some(&found));
        self.import_master_table(conn, table, &found)
    }

    /// 同じファイルのほかの表も、目印が変わっていれば取り込み直す(直した本人に「変わっていました」と出さない)
    pub fn catch_up_master(&self, conn: &Connection, path: &Path, skip: &str) {
        let records = self.records(conn);
        let _busy = self.importing();
        for table in master_tables().filter(|t| *t != skip && !same_source(known(&records, t), path)) {
            self.import_master_table(conn, table, path);
        }
    }

    // -------------------------------------------------------------- 新しさ
    /// 表ごとの「いつの写しか」(画面に渡す形)
    pub fn last_import(&self, conn: &Connection) -> J {
        let sql = "SELECT テーブル名, 取り込み日時, 元ファイル, 件数, 元の目印, 確かめた日時 FROM 取り込み履歴";
        let rows = crate::sqlite_toolkit::fetch_all(conn, sql, &[], "SELECT", Default::default()).unwrap_or_default();
        rows.iter().map(|r| (r.get("テーブル名").py_str(), super::checklist::row_json(r))).collect::<serde_json::Map<_, _>>().into()
    }
    /// 古い理由(取り込み直しはしない)
    pub fn stale_now(&self, conn: &Connection) -> &'static str {
        if self.imported_at(conn).is_empty() { "not_imported" } else { self.stale_reason(conn, &self.check_sources(conn)) }
    }

    fn expected(places: &Places) -> Vec<&'static str> {
        let coil = coil_results::wanted(places).then_some(coil_results::TABLE);
        MASTER.iter().chain(&LOT).map(|s| s.table).chain(coil).collect()
    }
    /// 前に取り込んだ表が手元にそろっているか
    pub fn has_copy(&self, conn: &Connection) -> bool {
        let records = self.records(conn);
        Self::expected(&self.cfg.places()).iter().all(|t| known(&records, t).is_some())
    }
    fn oldest(&self, conn: &Connection, of: fn(&Record) -> &str) -> String {
        let records = self.records(conn);
        let each: Option<Vec<&str>> = Self::expected(&self.cfg.places()).iter().map(|t| known(&records, t).map(of)).collect();
        each.and_then(|e| e.into_iter().min().map(str::to_string)).unwrap_or_default()
    }
    /// いちばん古い取り込み日時。1つでも未取り込みなら空
    pub fn imported_at(&self, conn: &Connection) -> String {
        self.oldest(conn, |r| &r.at)
    }
    pub fn checked_at(&self, conn: &Connection) -> String {
        self.oldest(conn, Record::checked)
    }

    fn check_sources(&self, conn: &Connection) -> Check {
        let places = self.cfg.places();
        let records = self.records(conn);
        let mut out = Check { master_path: places.find_master(&self.cfg.known.master_db), ..Check::default() };
        let mut same = vec![];
        for table in MASTER.iter().map(|s| s.table).filter(|t| known(&records, t).is_some()) {
            match &out.master_path {
                None => out.unverified.push(table.into()),
                Some(p) if same_source(known(&records, table), p) => same.push(table.to_string()),
                Some(_) => out.master.push(table.into()),
            }
        }
        // 任意の表は、まだ見たことが無くても取り込みに回す
        if let Some(p) = &out.master_path {
            if same_source(known(&records, OUTER_CONDITION), p) { &mut same } else { &mut out.optional }.push(OUTER_CONDITION.into());
        }
        for table in LOT.iter().map(|s| s.table).filter(|t| known(&records, t).is_some()) {
            let Some(path) = places.find_lot(&self.cfg, table) else {
                out.unverified.push(table.into());
                continue;
            };
            let second = places.find_second(table).filter(|s| *s != path);
            let ok = same_source(known(&records, table), &path)
                && second.is_none_or(|s| same_source(known(&records, &second_note(table)), &s));
            if ok { &mut same } else { &mut out.lot }.push(table.into());
        }
        if coil_results::wanted(&places) && known(&records, coil_results::TABLE).is_some() {
            let files = coil_results::sources(&places);
            if files.is_empty() {
                out.unverified.push(coil_results::TABLE.into());
            } else if coil_unchanged(&records, &files) {
                same.push(coil_results::TABLE.into());
            } else {
                out.coil = true;
            }
        }
        touch_checked(conn, &same);
        out
    }

    /// 取り込み元を軽く確かめ、小さい表は変わっていればその場で取り込み直す
    pub fn freshness(&self, conn: &Connection) -> Freshness {
        let mut out = Freshness::default();
        let turn = if self.is_importing() { None } else { self.refresh_turn() };
        if turn.is_none() {
            (out.importing, out.reason) = (true, "importing");
            return out;
        }
        out.check = self.check_sources(conn);
        if !out.check.master.is_empty() || out.check.coil || !out.check.optional.is_empty() {
            self.refresh_small(conn, &mut out);
            out.check = self.check_sources(conn);
        }
        out.reason = self.stale_reason(conn, &out.check);
        out
    }

    fn refresh_small(&self, conn: &Connection, out: &mut Freshness) {
        let mut done = vec![];
        if let Some(path) = out.check.master_path.as_ref().filter(|_| !out.check.master.is_empty() || !out.check.optional.is_empty()) {
            forget_copies([path]);
            done.extend(out.check.master.iter().chain(&out.check.optional).map(|t| self.import_master_table(conn, t, path)));
        }
        if out.check.coil {
            let places = self.cfg.places();
            forget_copies(&coil_results::sources(&places));
            done.extend(coil_results::import(self, conn, &places));
        }
        for t in done {
            if t.ok { out.refreshed.push(t.table) } else { out.errors.push(format!("{}: {}", t.table, t.error)) }
        }
        if !out.refreshed.is_empty() {
            log::info(NAME, &format!("取り込み元が変わっていたので取り込み直しました: {}", out.refreshed.join("・")));
        }
        out.errors.iter().for_each(|e| log::warn(NAME, &format!("取り込み直せませんでした {e}")));
    }

    /// 写しが古い理由。目印で確かめられない表だけは、日付が変わったかで見る
    fn stale_reason(&self, conn: &Connection, check: &Check) -> &'static str {
        let day = |t: &str| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S").ok().map(|d| d.date());
        if day(&self.imported_at(conn)).is_none() {
            return "not_imported";
        }
        if !check.master.is_empty() || !check.lot.is_empty() || check.coil {
            return "source_changed";
        }
        let records = self.records(conn);
        let seen: Option<Vec<_>> = check.unverified.iter().filter_map(|t| known(&records, t)).map(|r| day(r.checked())).collect();
        match seen {
            None => "not_imported",
            Some(days) if days.iter().min().is_some_and(|d| *d != chrono::Local::now().date_naive()) => "date_changed",
            Some(_) => "",
        }
    }

    /// 15分おきの見比べ
    pub fn refresh_in_background(&self) {
        const NAME: &str = "coil_packing_tools.auto_refresh";
        if self.is_importing() {
            return log::info(NAME, "資材計算: 取り込み中なので、今回の見比べは見送ります");
        }
        let conn = self.db();
        let fresh = self.freshness(&conn);
        if fresh.importing {
            return;
        }
        let mut done = fresh.refreshed.clone();
        if fresh.lot_changed() {
            log::info(NAME, &format!("資材計算: 参照パスの仕掛台帳が変わったので手元へ取り込み直します({})", fresh.check.lot.join("・")));
            for t in self.reimport_lot(&conn) {
                if t.ok {
                    done.push(t.table);
                } else {
                    log::warn(NAME, &format!("資材計算の自動の取り込み直し: {}: {}", t.table, t.error));
                }
            }
        }
        if !done.is_empty() {
            log::info(NAME, &format!("資材計算の自動の取り込み直し: {}", done.join("・")));
        }
    }

    /// 起動のとき、取り込み元を1つずつ開いてみて結果をログに残す
    pub fn diagnose(&self) {
        const NAME: &str = "coil_tool.launcher";
        let places = self.cfg.places();
        let mut found: Vec<(String, PathBuf)> = vec![];
        if let Some(p) = places.find_master(&self.cfg.known.master_db) {
            found.push((self.cfg.known.master_db.clone(), p));
        }
        found.extend(self.cfg.known.lot_files.iter().filter_map(|(t, n)| Some((n.clone(), places.find_lot(&self.cfg, t)?))));
        if found.is_empty() {
            log::warn(NAME, &format!("取り込み元が1つも見つかりません: マスタ={} 台帳={}", places.master_dir.display(), places.lot_dirs[0].display()));
        }
        for (name, path) in found {
            let p = source_db::probe(&path);
            let side = if p.sidecars.is_empty() { String::new() } else { format!(" / 付き添い {}", p.sidecars.join(",")) };
            let size = commas(p.size as i64);
            if p.opened_by.is_empty() {
                log::warn(NAME, &format!("取り込み元 {name}: 開けません({size} バイト / 印={}{side}): {}", if p.is_sqlite { "あり" } else { "なし" }, p.error));
            } else {
                log::info(NAME, &format!("取り込み元 {name}: 開けました({} / {}表 / {} / {size} バイト{side})", p.opened_by, p.tables.len(), p.journal));
            }
        }
    }

    /// 取り込みの結果を画面へ
    pub fn view(tables: &[TableResult]) -> J {
        tables.iter().map(|t| json!({"table": t.table, "ok": t.ok, "rows": t.rows, "source": t.source, "error": t.error, "filled": t.filled,
                                     "duplicates": t.duplicates, "note": t.note})).collect()
    }
}

pub fn master_tables() -> impl Iterator<Item = &'static str> {
    MASTER.iter().chain([&OPTIONAL_MASTER]).map(|s| s.table)
}
/// 設定の画面に出す、仕掛台帳の表
pub fn lot_tables() -> impl Iterator<Item = &'static str> {
    LOT_TABLES.iter().map(|(t, _)| *t)
}

fn coil_unchanged(records: &Known, files: &[PathBuf]) -> bool {
    files.first().is_some_and(|f| same_source(known(records, coil_results::TABLE), f))
        && files.get(1).is_none_or(|f| same_source(known(records, coil_results::SECOND_NOTE), f))
}

/// 目印が同じと確かめた表の「確かめた日時」を今にする
fn touch_checked(conn: &Connection, tables: &[String]) {
    let write = || -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        for t in tables {
            tx.execute("UPDATE 取り込み履歴 SET 確かめた日時 = ? WHERE テーブル名 = ?", [&now_db_string(), t])?;
        }
        tx.commit()
    };
    if !tables.is_empty() && write().is_err() {
        log::warn(NAME, "確かめた日時を残せませんでした");
    }
}

/// `REPLACE` は総入れ替え、`IGNORE` は足すだけ。途中で失敗したら全部戻る
fn write_rows(conn: &Connection, spec: &Spec, how: &str, rows: &[Vec<Value>]) -> rusqlite::Result<()> {
    let table = quote_identifier(spec.table);
    let cols: Vec<String> = spec.columns.iter().map(|c| quote_identifier(c.0)).collect();
    let tx = conn.unchecked_transaction()?;
    if how == "REPLACE" {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    let mut add = tx.prepare(&format!("INSERT OR {how} INTO {table} ({}) VALUES ({})", cols.join(", "), vec!["?"; cols.len()].join(", ")))?;
    for row in rows {
        add.execute(rusqlite::params_from_iter(row))?;
    }
    drop(add);
    tx.commit()
}
