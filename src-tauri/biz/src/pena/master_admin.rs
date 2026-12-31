//! マスタ管理(ペ1。元: `services/master_admin.py`)。書き先は共有の資材マスタ(SQLite)ただ1つ。
//!
//! - 行は取り込み元の `rowid` で指す(管理番号は重複・欠番がありうる)。`__行` の名前で持ち回る
//! - 直せない理由・出していない件数は、必ず言葉で出す
//! - 編集履歴は資材マスタ自身(トリガー)が書く。ここから直したときだけ、だれが を足す

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value as J};

use super::to_value;
use crate::log;
use crate::pyjson::py_str;
use crate::pynum::{strip, Value};
use crate::source_db::quote_identifier as quote;
use crate::sql_sort::order_terms;
use crate::sqlite_toolkit::{error_text, now_db_string, run, select, Row};

const LOG: &str = "modules.packing_pena_label.app.services.master_admin";
/// 一度に出す行数
const ROW_LIMIT: i64 = 200;
/// 空欄なら今の日時を入れる列
const STAMP_COLUMNS: [&str; 2] = ["更新日時", "登録日時"];
const ROW_KEY: &str = "__行";
/// ほかの PC が書き終わるのを待つ長さ
const WAIT: Duration = Duration::from_secs(15);

// ------------------------------------------------------------------ 断り
pub const BAD_VALUE: &str = "bad_value";
pub const NOT_ALLOWED: &str = "not_allowed";
pub const NO_ROW: &str = "no_row";
pub const NOT_EDITABLE: &str = "not_editable";
pub const NO_SOURCE: &str = "no_source";
pub const WRITE_FAILED: &str = "write_failed";
pub const NOT_CREATABLE: &str = "not_creatable";

/// 断りの種別 → HTTP の番号
pub fn status(kind: &str) -> u16 {
    match kind {
        BAD_VALUE => 400,
        NOT_ALLOWED => 403,
        NO_ROW => 409,
        _ => 422,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// 断り(種別と、人に見せる言葉)
    Refused(&'static str, String),
    /// 思わぬ失敗(SQLite の言い方)。エラーの記録を残す
    Broken(String),
}
type Out<T> = Result<T, Fail>;

pub(super) fn refuse<T>(kind: &'static str, message: impl Into<String>) -> Out<T> {
    Err(Fail::Refused(kind, message.into()))
}

/// 書いている途中の失敗。もう断ると決めたものはそのまま
pub(super) enum Stop {
    Said(Fail),
    Sql(String),
}
impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Stop::Sql(error_text(&e))
    }
}
impl From<Fail> for Stop {
    fn from(f: Fail) -> Self {
        Stop::Said(f)
    }
}

// ------------------------------------------------------------------ 扱う表
struct Managed {
    table: &'static str,
    mark: &'static str,
    note: &'static str,
    /// 直してよい列。空なら全列。指定があれば、行の数が決まっている表とみなす
    editable: &'static [&'static str],
    deletable: bool,
    /// 消すときは行を残し、この列に日時を入れる(番号を使い回さない)
    soft_delete: &'static str,
}

/// このツールが使う表だけ。班員名簿・取引先なども同じマスタにあるが、出さない
const MANAGED: [Managed; 3] = [
    Managed { table: "資材重量", mark: "資", note: "梱包資材の単位質量と係数", editable: &[], deletable: true, soft_delete: "" },
    Managed { table: super::label_sheet_master::TABLE_NAME, mark: "台", note: "台紙ごとのシート名と型番", editable: &["シート名", "型番"], deletable: false, soft_delete: "" },
    Managed {
        table: super::size_extra::TABLE_NAME, mark: "サ", note: "設定の「サイズ」から足したサイズ(型番・記号・備考を直せる。消すと画面に出なくなる)",
        editable: &["型番", "記号", "備考"], deletable: true, soft_delete: super::size_extra::DELETED_COLUMN,
    },
];

impl Managed {
    fn may_edit(&self, column: &str) -> bool {
        self.editable.is_empty() || self.editable.contains(&column)
    }
    fn fixed_rows(&self) -> bool {
        !self.editable.is_empty()
    }
}

fn managed(table: &str) -> Out<&'static Managed> {
    let t = strip(table);
    match MANAGED.iter().find(|m| m.table == t) {
        Some(m) => Ok(m),
        None => refuse(NOT_EDITABLE, format!("扱わない表です: {}", if t.is_empty() { "(未指定)" } else { t })),
    }
}

// ------------------------------------------------------------------ 書き先
/// 書けるか。Python の `os.access(path, os.W_OK)`(Windows は読み取り専用の印だけを見る)
fn writable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if cfg!(windows) {
        return meta.is_dir() || !meta.permissions().readonly();
    }
    meta.is_dir() || std::fs::OpenOptions::new().append(true).open(path).is_ok()
}

/// 直せない理由。直せるなら空
pub fn why_not(path: &str) -> String {
    if path.is_empty() {
        return "資材マスタが SQLite(.sqlite3) に設定されていません。設定の「パス設定」で資材マスタ(SQLite)を指定してください。".into();
    }
    if !Path::new(path).exists() {
        return format!("資材マスタが見つかりません: {path}");
    }
    if !writable(Path::new(path)) {
        return format!("資材マスタが読み取り専用です: {path}\n共有フォルダーの権限を確認してください。");
    }
    String::new()
}

fn open_read(path: &str) -> rusqlite::Result<Connection> {
    super::size_extra::open_read(Path::new(path), WAIT)
}

/// 書くために開く。**無いファイルは作らない**。確かめてから書くまでを1つのまとまりにする(`BEGIN IMMEDIATE`)
pub(super) fn open_write(path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(WAIT)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    Ok(conn)
}

fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(Into::into)
}
fn query(conn: &Connection, sql: &str, params: &[Value]) -> rusqlite::Result<Vec<Row>> {
    select(conn, sql, params, &utf8)
}

pub(super) fn columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    Ok(query(conn, &format!("PRAGMA table_info({})", quote(table)), &[])?.iter().map(|r| r.get("name").py_str()).collect())
}

fn no_table<T>(table: &str) -> Out<T> {
    refuse(NO_SOURCE, format!("表が見つかりません: {table}"))
}

// ------------------------------------------------------------------ 読み
/// 扱う表の一覧
pub fn tables(path: &str) -> J {
    let mut exists = vec![];
    if !path.is_empty() && Path::new(path).exists() {
        match open_read(path).and_then(|c| query(&c, "SELECT name FROM sqlite_master WHERE type='table'", &[])) {
            Ok(rows) => exists = rows.iter().map(|r| r.get("name").py_str()).collect(),
            Err(e) => log::warn(LOG, &format!("資材マスタの表一覧を取れません: {}", error_text(&e))),
        }
    }
    MANAGED.iter().map(|m| json!({
        "table": m.table, "label": m.table, "mark": m.mark, "note": m.note, "viewOnlyWhy": "",
        "missing": !exists.is_empty() && !exists.iter().any(|t| t == m.table),
    })).collect()
}

/// 表の中身。出さなかった分は数で言う。並べ替えは、全部を並べてから先頭を出す
pub fn page(path: &str, table: &str, keyword: &str, sort: &str, sort_dir: &str) -> Out<Map<String, J>> {
    let m = managed(table)?;
    if path.is_empty() || !Path::new(path).exists() {
        return refuse(NO_SOURCE, why_not(path));
    }
    let read = || -> rusqlite::Result<Option<_>> {
        let conn = open_read(path)?;
        let cols = columns(&conn, m.table)?;
        if cols.is_empty() {
            return Ok(None);
        }
        let (from, count) = (quote(m.table), |sql: &str, args: &[Value]| {
            conn.query_row(sql, rusqlite::params_from_iter(args), |r| r.get::<_, i64>(0))
        });
        let total = count(&format!("SELECT COUNT(*) FROM {from}"), &[])?;
        let kw = strip(keyword);
        let (mut filter, mut args) = (String::new(), vec![]);
        if !kw.is_empty() {
            let parts: Vec<_> = cols.iter().map(|c| format!("CAST({} AS TEXT) LIKE ?", quote(c))).collect();
            filter = format!(" WHERE {}", parts.join(" OR "));
            args = vec![Value::from(format!("%{kw}%").as_str()); cols.len()];
        }
        // 列名は実在する列だけを式に入れる。同じ値の並びは rowid で決める
        let used = if cols.iter().any(|c| c == sort) { sort } else { "" };
        let order = if used.is_empty() { "rowid".into() } else {
            format!("{}, rowid ASC", order_terms(&quote(used), if sort_dir == "desc" { "DESC" } else { "ASC" }))
        };
        let names: Vec<_> = cols.iter().map(|c| quote(c)).collect();
        let sql = format!("SELECT rowid AS {}, {} FROM {from}{filter} ORDER BY {order} LIMIT {ROW_LIMIT}", quote(ROW_KEY), names.join(", "));
        let rows = query(&conn, &sql, &args)?;
        let matched = if kw.is_empty() { total } else { count(&format!("SELECT COUNT(*) FROM {from}{filter}"), &args)? };
        Ok(Some((cols, used, rows, total, matched)))
    };
    let Some((cols, used, rows, total, matched)) = read().map_err(|e| Fail::Broken(error_text(&e)))? else {
        return no_table(m.table);
    };
    let text = |v: &Value| if matches!(v, Value::Null) { String::new() } else { v.py_str() };
    let shown: Vec<J> = rows.iter().map(|r| r.0.iter().map(|(k, v)| (k.clone(), json!(text(v)))).collect::<Map<_, _>>().into()).collect();
    let note = if matched > shown.len() as i64 {
        format!("{matched} 件のうち {} 件を出しています。絞り込むと残りが見られます。", shown.len())
    } else {
        String::new()
    };
    let why = why_not(path);
    let J::Object(out) = json!({
        "table": m.table, "columns": cols, "editableColumns": cols.iter().filter(|c| m.may_edit(c)).collect::<Vec<_>>(),
        "fixedRows": m.fixed_rows(), "canDelete": m.deletable, "rowKey": ROW_KEY, "rows": shown, "sort": used,
        "sortDir": if !used.is_empty() && sort_dir == "desc" { "desc" } else { "asc" }, "total": total, "matched": matched, "note": note,
        "viewOnlyWhy": "", "editable": why.is_empty(), "whyNot": why, "sourcePath": path,
    }) else { unreachable!() };
    Ok(out)
}

// ------------------------------------------------------------------ 編集履歴(資材マスタのトリガー)
pub const HISTORY_TABLE: &str = "資材マスタ編集履歴";
const HISTORY_COLUMNS: [&str; 12] = ["日時", "PC", "ライン", "利用者", "表", "行", "行の名前", "操作", "列", "前", "後", "モード"];
const ROW_NAME_COLUMNS: [&str; 4] = ["梱包資材名", "サイズ名", "シート名", "管理番号"];
/// 直されたら資材マスタ自身が履歴を書く表。どの道具で直しても残る
const TRIGGER_TABLES: [&str; 4] = ["資材重量", "ラベル台紙一覧", "ペナラベル追加サイズ", "型番"];

/// だれが(PC 名・ライン名・Windows の利用者名・テストモードの印)
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub pc: String,
    pub line: String,
    pub user: String,
    pub mode: String,
}

fn sql_text(t: &str) -> String {
    format!("'{}'", t.replace('\'', "''"))
}

/// 追加・更新・削除 のトリガー(名前, 作る文)。**Python と1文字まで同じ**(違うと、PC ごとに作り直し続ける)
fn trigger_sqls(table: &str, cols: &[String]) -> Vec<(String, String)> {
    let names: Vec<&&str> = ROW_NAME_COLUMNS.iter().filter(|c| cols.iter().any(|x| x == *c)).take(2).collect();
    let row_name = |of: &str| {
        if names.is_empty() {
            return "''".to_string();
        }
        names.iter().map(|c| format!("{} || IFNULL({of}.{}, '')", sql_text(&format!("{c}=")), quote(c))).collect::<Vec<_>>().join(" || ' ' || ")
    };
    let heads: Vec<_> = ["日時", "表", "行", "行の名前", "操作", "列", "前", "後"].iter().map(|c| quote(c)).collect();
    let start = format!("INSERT INTO {} ({})  SELECT datetime('now','localtime'), {}", quote(HISTORY_TABLE), heads.join(", "), sql_text(table));
    let make = |what: &str, event: &str, body: &dyn Fn(&str, &str) -> String| {
        let name = format!("編集履歴_{table}_{what}");
        let body: String = cols.iter().map(|c| format!("{start}, {};", body(&sql_text(c), &quote(c)))).collect();
        let sql = format!("CREATE TRIGGER {} AFTER {event} ON {} BEGIN {body} END", quote(&name), quote(table));
        (name, sql)
    };
    vec![
        make("追加", "INSERT", &|t, c| format!("NEW.rowid, {}, '追加', {t}, '', NEW.{c} WHERE NEW.{c} IS NOT NULL", row_name("NEW"))),
        make("更新", "UPDATE", &|t, c| format!("NEW.rowid, {}, '更新', {t}, OLD.{c}, NEW.{c} WHERE OLD.{c} IS NOT NEW.{c}", row_name("NEW"))),
        make("削除", "DELETE", &|t, c| format!("OLD.rowid, {}, '削除', {t}, OLD.{c}, '' WHERE OLD.{c} IS NOT NULL", row_name("OLD"))),
    ]
}

/// 編集履歴の仕掛けを入れる(無い・列が変わったときだけ)。作った数。確定は呼ぶ側
pub(super) fn ensure_triggers(conn: &Connection, pc: &str) -> rusqlite::Result<usize> {
    let hist = quote(HISTORY_TABLE);
    let columns_sql: Vec<_> = HISTORY_COLUMNS.iter().map(|c| format!("{} TEXT", quote(c))).collect();
    conn.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {hist} ({})", columns_sql.join(", ")))?;
    let have = columns(conn, HISTORY_TABLE)?;
    for (_, sql) in HISTORY_COLUMNS.iter().zip(&columns_sql).filter(|(c, _)| !have.iter().any(|h| h == *c)) {
        conn.execute_batch(&format!("ALTER TABLE {hist} ADD COLUMN {sql}"))?;
    }
    let have = query(conn, "SELECT name, sql FROM sqlite_master WHERE type='trigger'", &[])?;
    let mut made = 0;
    for table in TRIGGER_TABLES {
        if query(conn, "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", &[table.into()])?.is_empty() {
            continue;
        }
        let (mut missing, mut changed) = (0, 0);
        for (name, sql) in trigger_sqls(table, &columns(conn, table)?) {
            match have.iter().find(|r| r.get("name").py_str() == name) {
                Some(r) if r.get("sql").py_str() == sql => continue,
                Some(_) => {
                    conn.execute_batch(&format!("DROP TRIGGER {}", quote(&name)))?;
                    changed += 1;
                }
                None => missing += 1,
            }
            conn.execute_batch(&sql)?;
            made += 1;
        }
        if missing + changed > 0 {
            // ここから自動で記録する、という印。表を作り直すと仕掛けも消えるので、入れ直した時点が分かるように
            let rows: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}", quote(table)), [], |r| r.get(0))?;
            let why = if missing > 0 { "仕掛けが無かった(初めて入れた・表を作った/入れ替えた)" } else { "列が変わったので仕掛けを作り直した" };
            conn.execute(&format!("INSERT INTO {hist} (\"日時\", \"PC\", \"表\", \"行\", \"行の名前\", \"操作\", \"前\", \"列\", \"後\") \
                                   VALUES (datetime('now','localtime'), ?, ?, '', '', '自動記録を開始', '', '', ?)"),
                         [pc, table, &format!("{why}。行数 {rows}")])?;
        }
    }
    Ok(made)
}

/// 起動のとき、書ける資材マスタへ仕掛けを入れる。入れられなくても業務は止めない
pub fn install_triggers(path: &str, pc: &str) {
    if !why_not(path).is_empty() {
        return;
    }
    let install = || -> rusqlite::Result<usize> {
        let conn = open_write(path)?;
        let made = ensure_triggers(&conn, pc)?;
        conn.execute_batch("COMMIT")?;
        Ok(made)
    };
    match install() {
        Ok(0) => {}
        Ok(made) => log::info(LOG, &format!("資材マスタに編集履歴の仕掛け(トリガー)を {made} 個入れました: {path}")),
        Err(e) => log::info(LOG, &format!("資材マスタに編集履歴の仕掛けを入れられません(読み取り専用など): {}", error_text(&e))),
    }
}

pub(super) fn history_mark(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(&format!("SELECT IFNULL(MAX(rowid), 0) FROM {}", quote(HISTORY_TABLE)), [], |r| r.get(0))
}

/// `mark` より後にトリガーが書いた行へ、だれが を足す
pub(super) fn fill_who(conn: &Connection, mark: i64, who: &Who) -> rusqlite::Result<()> {
    let pc = if who.pc.is_empty() { "このツール" } else { &who.pc };
    conn.execute(&format!("UPDATE {} SET \"PC\"=?, \"ライン\"=?, \"利用者\"=?, \"モード\"=? WHERE rowid > ? AND IFNULL(\"PC\", '') = ''", quote(HISTORY_TABLE)),
                 rusqlite::params![pc, who.line, who.user, who.mode, mark]).map(drop)
}

/// 編集履歴(新しい順)と、読めない理由。表がまだ無ければ空
pub fn history(path: &str, limit: i64) -> (Vec<Map<String, J>>, String) {
    if path.is_empty() || !Path::new(path).exists() {
        return (vec![], "資材マスタ(SQLite)がありません".into());
    }
    let read = || query(&open_read(path)?, &format!("SELECT * FROM {} ORDER BY rowid DESC LIMIT ?", quote(HISTORY_TABLE)), &[limit.into()]);
    match read() {
        Ok(rows) => (rows.iter().map(|r| HISTORY_COLUMNS.iter().map(|c| (c.to_string(), json!(r.get(c).text_or_empty()))).collect()).collect(), String::new()),
        Err(e) => {
            let why = error_text(&e);
            (vec![], if why.contains("no such table") { String::new() } else { format!("編集履歴を読めません: {why}") })
        }
    }
}

// ------------------------------------------------------------------ 書き
/// 書く前の控え。取れなければ空(書くのは続ける)
pub(super) fn backup(path: &str) -> String {
    let to = PathBuf::from(format!("{path}.{}.bak", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    let copy = || {
        std::fs::copy(path, &to)?;
        // 更新日時も同じに(元がいつの物か分かるように)
        let _ = std::fs::metadata(path).and_then(|m| m.modified())
            .and_then(|at| std::fs::File::options().write(true).open(&to)?.set_modified(at));
        Ok::<_, std::io::Error>(())
    };
    match copy() {
        Ok(()) => to.display().to_string(),
        Err(e) => {
            log::warn(LOG, &format!("控えを取れません: {}", crate::pyos::os_error(&e, &to)));
            String::new()
        }
    }
}

fn require_editable(path: &str) -> Out<()> {
    let why = why_not(path);
    if why.is_empty() { Ok(()) } else { refuse(NOT_ALLOWED, why) }
}

/// 開けない(無い・ほかの PC が書いている途中で待ちきれない)ときは断る
pub(super) fn begin(path: &str) -> Out<Connection> {
    open_write(path).or_else(|e| refuse(WRITE_FAILED, format!(
        "資材マスタに書けませんでした(見つからない・ほかの PC が書いている途中など): {}", error_text(&e).trim_end_matches(&format!(": {path}")))))
}

/// 1つのまとまりで書く。途中で断る・切れる・閉じると、何も書かなかったことになる
pub(super) fn write<T>(path: &str, failed: &str, work: impl FnOnce(&Connection) -> Result<T, Stop>) -> Out<T> {
    let conn = begin(path)?;
    let done = work(&conn).and_then(|v| Ok(conn.execute_batch("COMMIT").map(|()| v)?));
    done.map_err(|stop| match stop {
        Stop::Said(f) => f,
        Stop::Sql(why) => Fail::Refused(WRITE_FAILED, format!("{failed}: {why}")),
    })
}

fn row_exists(conn: &Connection, table: &str, id: i64) -> rusqlite::Result<bool> {
    Ok(!query(conn, &format!("SELECT * FROM {} WHERE rowid=?", quote(table)), &[id.into()])?.is_empty())
}

/// 1行を直す(`row_id` が無ければ足す)
pub fn save_row(path: &str, table: &str, row_id: Option<i64>, values: &J, who: &Who) -> Out<J> {
    let m = managed(table)?;
    require_editable(path)?;
    let Some(values) = values.as_object().filter(|v| !v.is_empty()) else {
        return refuse(BAD_VALUE, "入力がありません");
    };
    if row_id.is_none() && m.fixed_rows() {
        return refuse(NOT_CREATABLE, "この表は行を増やせません（並びが決まっています）。ある行の中身だけ直せます。");
    }
    let action = if row_id.is_none() { "追加" } else { "更新" };
    let (kept, id) = write(path, "書き込めませんでした", |conn| {
        let cols = columns(conn, m.table)?;
        if cols.is_empty() {
            no_table(m.table)?;
        }
        let known = |k: &str| cols.iter().any(|c| c == k);
        let names = |f: &dyn Fn(&str) -> bool| values.keys().map(String::as_str).filter(|k| f(k)).collect::<Vec<_>>().join("、");
        let unknown = names(&|k| !known(k) && k != ROW_KEY);
        if !unknown.is_empty() {
            refuse(BAD_VALUE, format!("この表に無い列です: {unknown}"))?;
        }
        let locked = names(&|k| known(k) && !m.may_edit(k));
        if !locked.is_empty() {
            refuse(NOT_ALLOWED, format!("この列は直せません: {locked}"))?;
        }
        let mut data: Vec<(&str, J)> = values.iter().filter(|(k, _)| known(k)).map(|(k, v)| (k.as_str(), v.clone())).collect();
        for c in STAMP_COLUMNS.into_iter().filter(|c| known(c)) {
            let now = json!(now_db_string());
            match data.iter_mut().find(|d| d.0 == c) {
                Some(d) if super::truthy(&d.1) && !strip(&py_str(&d.1)).is_empty() => {}
                Some(d) => d.1 = now,
                None => data.push((c, now)),
            }
        }
        if data.is_empty() {
            refuse(BAD_VALUE, "書き込む内容がありません")?;
        }
        let kept = backup(path);
        ensure_triggers(conn, &who.pc)?;
        let mark = history_mark(conn)?;
        let names: Vec<_> = data.iter().map(|d| quote(d.0)).collect();
        let sql = match row_id {
            None => format!("INSERT INTO {} ({}) VALUES ({})", quote(m.table), names.join(", "), vec!["?"; names.len()].join(", ")),
            Some(id) => {
                if !row_exists(conn, m.table, id)? {
                    refuse(NO_ROW, "その行はもうありません（誰かが消した可能性があります）。読み直してください。")?;
                }
                format!("UPDATE {} SET {} WHERE rowid=?", quote(m.table), names.iter().map(|c| format!("{c}=?")).collect::<Vec<_>>().join(", "))
            }
        };
        if let Some((i, d)) = data.iter().enumerate().find(|(_, d)| d.1.is_array() || d.1.is_object()) {
            let kind = if d.1.is_array() { "list" } else { "dict" };
            return Err(Stop::Sql(format!("Error binding parameter {}: type '{kind}' is not supported", i + 1)));
        }
        let args: Vec<Value> = data.iter().map(|d| to_value(&d.1)).chain(row_id.map(Value::Int)).collect();
        run(conn, &sql, &args)?;
        let id = row_id.unwrap_or_else(|| conn.last_insert_rowid());
        fill_who(conn, mark, who)?;
        Ok((kept, id))
    })?;
    log::info(LOG, &format!("資材マスタを{action}しました: {} rowid={id}", m.table));
    Ok(json!({"ok": true, "action": action, "rowId": id, "backup": kept, "message": format!("{action} しました。次の計算から反映されます。")}))
}

pub fn delete_row(path: &str, table: &str, row_id: i64, who: &Who) -> Out<J> {
    let m = managed(table)?;
    require_editable(path)?;
    if !m.deletable {
        return refuse(NOT_CREATABLE, "この表は行を消せません（並びが決まっています）。");
    }
    let (from, soft) = (quote(m.table), m.soft_delete);
    let kept = write(path, "消せませんでした", |conn| {
        if !row_exists(conn, m.table, row_id)? {
            refuse(NO_ROW, "その行はもうありません。読み直してください。")?;
        }
        if !soft.is_empty() {
            if !columns(conn, m.table)?.iter().any(|c| c == soft) {
                conn.execute_batch(&format!("ALTER TABLE {from} ADD COLUMN {} TEXT", quote(soft)))?;
            }
            let rows = query(conn, &format!("SELECT {} AS v FROM {from} WHERE rowid=?", quote(soft)), &[row_id.into()])?;
            let done = rows.first().map_or(String::new(), |r| r.get("v").text_or_empty());
            if !strip(&done).is_empty() {
                refuse(NO_ROW, format!("その行はもう消してあります({done})。"))?;
            }
        }
        let kept = backup(path);
        ensure_triggers(conn, &who.pc)?;                 // 列を足したあとに
        let mark = history_mark(conn)?;
        if soft.is_empty() {
            conn.execute(&format!("DELETE FROM {from} WHERE rowid=?"), [row_id])?;
        } else {
            conn.execute(&format!("UPDATE {from} SET {}=? WHERE rowid=?", quote(soft)), rusqlite::params![now_db_string(), row_id])?;
        }
        fill_who(conn, mark, who)?;
        Ok(kept)
    })?;
    log::info(LOG, &format!("資材マスタから 1 行消しました: {} rowid={row_id}{}", m.table, if soft.is_empty() { "" } else { "(論理削除)" }));
    let message = if soft.is_empty() { "削除しました。次の計算から反映されます。".into() } else {
        format!("削除しました。画面に出なくなります(行は残して「{soft}」を入れました。番号は新しいサイズで使い回しません)。")
    };
    Ok(json!({"ok": true, "action": "削除", "backup": kept, "message": message}))
}
