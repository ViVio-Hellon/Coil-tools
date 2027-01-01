//! 取り込み元(共有の sqlite3)の読み書き(土2。元: `common/source_db.py`)。
//!
//! - 読むときは必ず手元へ写してから、読み取り専用で開く(`source_copy`)。書き戻しだけ共有のファイルを開く
//! - 文字の入れ方(UTF-8 / CP932)は**ファイル単位**で1つに決める(値ごとに当てると静かに化ける)
//! - **読めない ≠ 無い**。確かめられないときは `Err`。第1パスは3回見てから「無い」と決める
//!
//! Python にある URI の組み立て(`to_uri`)は要らない。無ければ作らない・読み取り専用は、開くときの印で指定する

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use encoding_rs::SHIFT_JIS;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use crate::pynum::{strip, Value};
use crate::source_copy::{self, abspath, file_name, with_suffix, Copier};
use crate::sqlite_toolkit::{error_text, select, Row};
use crate::log;

const NAME: &str = "coil_packing_tools.source_db";
/// 取り込み元の拡張子。この2つだけを探す
pub const SUFFIXES: [&str; 2] = [".sqlite3", ".db"];
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// 取り込み元を読み書きできなかった理由
pub type Source<T> = Result<T, String>;

// ------------------------------------------------------------------ エラーの種別
pub fn is_lock_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("locked") || m.contains("busy")
}

/// もう入っている(二重送信の防止が効いた)
pub fn is_duplicate_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("unique constraint") || m.contains("constraint failed")
}

/// 列・表が既にある
pub fn is_already_exists_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("duplicate column") || m.contains("already exists")
}

pub fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

// ------------------------------------------------------------------ 文字の入れ方
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Cp932,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Cp932 => "cp932",
        }
    }
}

const SNIFF_TABLES: i64 = 12;
const SNIFF_ROWS: i64 = 200;
const SNIFF_CP932_RATIO: f64 = 0.5;

/// CP932 の先頭から1文字。(文字, 使ったバイト数)。読めなければ None
fn cp932_char(b: &[u8]) -> Option<(char, usize)> {
    let single = match b[0] {
        c @ 0..=0x80 => Some(c as char),
        0xa0 => Some('\u{f8f0}'),
        c @ 0xa1..=0xdf => char::from_u32(0xff61 + (c as u32 - 0xa1)),
        c @ 0xfd..=0xff => char::from_u32(0xf8f1 + (c as u32 - 0xfd)),
        _ => None,
    };
    if let Some(c) = single {
        return Some((c, 1));
    }
    let two = b.get(..2)?;
    let text = SHIFT_JIS.decode_without_bom_handling_and_without_replacement(two)?;
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some((c, 2)),
        _ => None,
    }
}

/// Python の `bytes.decode("cp932")`。`replace` なら読めない所を U+FFFD にする
pub fn decode_cp932(raw: &[u8], replace: bool) -> Option<String> {
    let (mut out, mut i) = (String::new(), 0);
    while i < raw.len() {
        match cp932_char(&raw[i..]) {
            Some((c, n)) => {
                out.push(c);
                i += n;
            }
            None if !replace => return None,
            None => {
                out.push('\u{fffd}');
                i += 1;
            }
        }
    }
    Some(out)
}

/// どちらの入れ方でも読めなかったバイト列(黙って潰さないための控え。先頭 64 バイト)
pub static DECODE_FAILURES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// 決めた入れ方で読む。読めない値だけもう一方を試す。どちらも駄目なら控えに残して U+FFFD
pub fn decode_text(raw: &[u8], encoding: Encoding) -> String {
    let utf8 = || std::str::from_utf8(raw).ok().map(str::to_string);
    let cp932 = || decode_cp932(raw, false);
    let read = match encoding {
        Encoding::Utf8 => utf8().or_else(cp932),
        Encoding::Cp932 => cp932().or_else(utf8),
    };
    read.unwrap_or_else(|| {
        DECODE_FAILURES.lock().unwrap_or_else(|e| e.into_inner()).push(raw[..raw.len().min(64)].to_vec());
        let hex: String = raw.iter().take(32).map(|b| format!("{b:02x}")).collect();
        log::warn(NAME, &format!("どちらの入れ方でも読めないバイト列があります: {hex}"));
        match encoding {
            Encoding::Utf8 => String::from_utf8_lossy(raw).into_owned(),
            Encoding::Cp932 => decode_cp932(raw, true).unwrap_or_default(),
        }
    })
}

/// 表名・列名は必ず UTF-8
fn utf8_only(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}

fn names(conn: &Connection, sql: &str, column: &str) -> rusqlite::Result<Vec<String>> {
    Ok(select(conn, sql, &[], &utf8_only)?.iter().map(|r| r.get(column).py_str()).collect())
}

fn table_list(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    names(conn, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name", "name")
}

fn column_list(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    names(conn, &format!("PRAGMA table_info({})", quote_identifier(table)), "name")
}

/// このファイルの文字の入れ方。日本語を含む値の過半が UTF-8 として読めなければ CP932
pub fn sniff_encoding(conn: &Connection) -> Encoding {
    let tables = names(conn, &format!("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' \
                                       LIMIT {SNIFF_TABLES}"), "name");
    let (mut japanese, mut failed) = (0u32, 0u32);
    for table in tables.unwrap_or_default() {
        let columns = column_list(conn, &table).unwrap_or_default();
        if columns.is_empty() {
            continue;
        }
        let picked: Vec<String> = columns.iter().map(|c| quote_identifier(c)).collect();
        let sql = format!("SELECT {} FROM {} LIMIT {SNIFF_ROWS}", picked.join(", "), quote_identifier(&table));
        let mut seen = (0u32, 0u32);
        let read = (|| -> rusqlite::Result<()> {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for i in 0..columns.len() {
                    if let ValueRef::Text(b) | ValueRef::Blob(b) = row.get_ref(i)? {
                        if !b.is_ascii() {
                            seen.0 += 1;
                            seen.1 += std::str::from_utf8(b).is_err() as u32;
                        }
                    }
                }
            }
            Ok(())
        })();
        if read.is_ok() {                              // 最後まで引けない表は数えない
            japanese += seen.0;
            failed += seen.1;
        }
    }
    if japanese > 0 && failed as f64 / japanese as f64 > SNIFF_CP932_RATIO {
        log::info(NAME, &format!("取り込み元は CP932 と判断しました(日本語を含む {japanese}件のうち \
                                  {failed}件がUTF-8として読めません)"));
        Encoding::Cp932
    } else {
        Encoding::Utf8
    }
}

// ------------------------------------------------------------------ 開く
pub const WAY_COPY: &str = "手元への写し";
pub const WAY_PLAIN: &str = "素のパス";
const MAGIC: &[u8; 16] = b"SQLite format 3\0";

fn looks_like_sqlite(path: &Path) -> io::Result<bool> {
    use io::Read;
    let mut head = Vec::new();
    crate::pyos::opened(std::fs::File::open(path), path)?.take(16).read_to_end(&mut head)?;
    Ok(head == MAGIC)
}

/// 開いた取り込み元と、決めた文字の入れ方
pub struct Reader {
    conn: Connection,
    pub encoding: Encoding,
}

impl Reader {
    fn prepare(conn: Connection) -> rusqlite::Result<Self> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // 引けることまで確かめる(開くだけではファイルに触らない)
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        let encoding = sniff_encoding(&conn);
        Ok(Self { conn, encoding })
    }

    pub fn query(&self, sql: &str, params: &[Value]) -> Source<Vec<Row>> {
        select(&self.conn, sql, params, &|b| Some(decode_text(b, self.encoding))).map_err(|e| error_text(&e))
    }

    pub fn table_names(&self) -> Source<Vec<String>> {
        table_list(&self.conn).map_err(|e| error_text(&e))
    }

    pub fn columns(&self, table: &str) -> Source<Vec<String>> {
        column_list(&self.conn, table).map_err(|e| error_text(&e))
    }
}

fn not_opened(path: &Path, way: &str, why: &str) -> String {
    format!("{} を開けませんでした: {way}: {why}", file_name(path))
}

/// 写しを読み取り専用で開く
pub fn open_with(copier: &Copier, path: &Path) -> Source<Reader> {
    if !path.exists() {
        return Err(format!("ファイルが見つかりません: {}", path.display()));
    }
    let full = abspath(path);
    let fail = |why: &str| not_opened(path, WAY_COPY, why);
    if !looks_like_sqlite(&full).unwrap_or(false) {
        return Err(fail("sqlite3 のファイルではありません"));   // 別物なら共有を往復させない
    }
    let copy = copier.local_copy(&full).map_err(|e| fail(&e))?;
    // 写しなので WAL の戻し(付属ファイルの作り直し)は許す。中身を書く文だけ断る
    let open = || -> rusqlite::Result<Reader> {
        let conn = Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.pragma_update(None, "query_only", 1)?;
        Reader::prepare(conn)
    };
    open().map_err(|e| fail(&error_text(&e)))
}

/// 読み取り専用で開く(同じファイルに何文も引くとき)
pub fn open_read_only(path: &Path) -> Source<Reader> {
    open_with(source_copy::shared(), path)
}

pub fn is_readable(path: &Path) -> bool {
    open_read_only(path).is_ok()
}

// ------------------------------------------------------------------ 読む
/// 表の一覧。**読めなければ理由**(空は「表が無い」と確かめたときだけ)
pub fn table_names(path: &Path) -> Source<Vec<String>> {
    open_read_only(path)?.table_names().map_err(|e| format!("{} の表の一覧を読めません: {e}", file_name(path)))
}

/// 列の一覧。読めなければ理由
pub fn table_columns(path: &Path, table: &str) -> Source<Vec<String>> {
    open_read_only(path)?.columns(table).map_err(|e| format!("{} の表 {table} の列を読めません: {e}", file_name(path)))
}

/// 読み取り専用で1文だけ引く
pub fn read_query(path: &Path, sql: &str, params: &[Value]) -> Source<Vec<Row>> {
    open_read_only(path)?.query(sql, params).map_err(|e| format!("{} を読めませんでした: {e}", file_name(path)))
}

pub fn read_table(path: &Path, table: &str) -> Source<Vec<Row>> {
    open_read_only(path)?
        .query(&format!("SELECT * FROM {}", quote_identifier(table)), &[])
        .map_err(|e| format!("{} の {table} を読めませんでした: {e}", file_name(path)))
}

/// 表ごとの行数。数えられない表は -1。開けなければ理由
pub fn table_counts(path: &Path) -> Source<Vec<(String, i64)>> {
    let db = open_read_only(path)?;
    let count = |t: &String| {
        let rows = db.query(&format!("SELECT COUNT(*) AS n FROM {}", quote_identifier(t)), &[]);
        match rows.as_deref() {
            Ok([row]) => match row.get("n") {
                Value::Int(n) => *n,
                _ => -1,
            },
            _ => -1,
        }
    };
    Ok(db.table_names()?.iter().map(|t| (t.clone(), count(t))).collect())
}

/// 中身が変わったかの目印(開かない)。本体が無い・見られないなら None
pub fn file_stamp(path: &Path) -> Option<source_copy::Stamp> {
    let one = |extra: &str| {
        let m = std::fs::metadata(with_suffix(path, extra)).ok()?;
        Some((m.len(), m.modified().ok()?))
    };
    let parts: source_copy::Stamp = ["", "-wal", "-journal"].iter().map(|e| one(e)).collect();
    parts[0].is_some().then_some(parts)
}

/// 開いてみて分かったこと(画面に「なぜ開けないか」を出す)
#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub path: String,
    pub exists: bool,
    pub size: u64,
    pub is_sqlite: bool,
    /// どの手で開けたか(開けなければ空)
    pub opened_by: String,
    pub journal: String,
    pub sidecars: Vec<String>,
    pub tables: Vec<String>,
    pub encoding: String,
    pub error: String,
}

pub fn probe(path: &Path) -> Probe {
    let mut out = Probe { path: path.display().to_string(), ..Probe::default() };
    match path.try_exists() {
        Ok(true) => out.exists = true,
        Ok(false) => out.error = "ファイルがありません".into(),
        Err(e) => out.error = e.to_string(),
    }
    if !out.exists {
        return out;
    }
    match crate::pyos::metadata(path).and_then(|m| Ok((m.len(), looks_like_sqlite(path)?))) {
        Ok((size, ok)) => (out.size, out.is_sqlite) = (size, ok),
        Err(e) => {
            out.error = e.to_string();
            return out;
        }
    }
    out.sidecars = ["wal", "shm", "journal"].iter().filter(|e| with_suffix(path, &format!("-{e}")).exists())
        .map(|e| e.to_string()).collect();
    match open_read_only(path) {
        Ok(db) => {
            out.opened_by = WAY_COPY.into();
            out.encoding = db.encoding.name().into();
            let journal = db.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).map_err(|e| error_text(&e));
            match journal.and_then(|j| Ok((j, db.table_names()?))) {
                Ok(found) => (out.journal, out.tables) = found,
                Err(e) => out.error = e,
            }
        }
        Err(e) => out.error = e,
    }
    out
}

// ------------------------------------------------------------------ 書く(書き戻し)
/// 書き戻し用に開いた取り込み元。**共有のファイルに書けるのはここだけ**
pub struct SourceConnection {
    path: PathBuf,
    db: Reader,
}

impl SourceConnection {
    /// 開く。ファイルが無ければ**作らずに**断る
    pub fn open(path: &Path) -> Source<Self> {
        if !path.exists() {
            return Err(format!("ファイルが見つかりません: {}", path.display()));
        }
        let open = || Reader::prepare(Connection::open_with_flags(abspath(path), OpenFlags::SQLITE_OPEN_READ_WRITE)?);
        let db = open().map_err(|e| not_opened(path, WAY_PLAIN, &error_text(&e)))?;
        Ok(Self { path: path.to_path_buf(), db })
    }

    pub fn query(&self, sql: &str, params: &[Value]) -> Source<Vec<Row>> {
        self.db.query(sql, params)
    }

    pub fn table_names(&self) -> Source<Vec<String>> {
        self.db.table_names()
    }

    /// 1文を実行し、影響のあった行数を返す(行を書く文でなければ -1)
    pub fn execute(&self, sql: &str, params: &[Value]) -> Source<i64> {
        crate::sqlite_toolkit::run(&self.db.conn, sql, params).map_err(|e| error_text(&e))
    }

    /// いくつかの文を1つのまとまりで。途中で落ちたら全部戻す
    pub fn execute_all(&mut self, statements: &[(String, Vec<Value>)]) -> Source<()> {
        let mut run = || -> rusqlite::Result<()> {
            let tx = self.db.conn.transaction()?;      // 確定しなければ、抜けるときに戻る
            for (sql, params) in statements {
                tx.execute(sql, rusqlite::params_from_iter(params))?;
            }
            tx.commit()
        };
        run().map_err(|e| error_text(&e))
    }

    pub fn insert(&self, table: &str, values: &[(&str, Value)]) -> Source<i64> {
        if values.is_empty() {
            return Err("入れる値がありません。".into());
        }
        let cols: Vec<String> = values.iter().map(|(k, _)| quote_identifier(k)).collect();
        let sql = format!("INSERT INTO {} ({}) VALUES ({})", quote_identifier(table), cols.join(", "),
                          vec!["?"; values.len()].join(", "));
        self.execute(&sql, &just_values(values))
    }

    /// 条件に合う行を書き換える。**条件が空なら断る**(全行の書き換えになる)
    pub fn update(&self, table: &str, values: &[(&str, Value)], cond: &[(&str, Value)]) -> Source<i64> {
        if values.is_empty() {
            return Err("書き換える値がありません。".into());
        }
        let sql = format!("UPDATE {} SET {} WHERE {}", quote_identifier(table), pairs(values, ", "), where_text(cond)?);
        self.execute(&sql, &[just_values(values), just_values(cond)].concat())
    }

    /// 条件に合う行を消す。条件が空なら断る
    pub fn delete(&self, table: &str, cond: &[(&str, Value)]) -> Source<i64> {
        let sql = format!("DELETE FROM {} WHERE {}", quote_identifier(table), where_text(cond)?);
        self.execute(&sql, &just_values(cond))
    }
}

impl Drop for SourceConnection {
    /// 書き戻したので、次に読むときは写し直す
    fn drop(&mut self) {
        source_copy::shared().forget(Some(&self.path));
    }
}

fn just_values(pairs: &[(&str, Value)]) -> Vec<Value> {
    pairs.iter().map(|(_, v)| v.clone()).collect()
}

fn pairs(values: &[(&str, Value)], sep: &str) -> String {
    values.iter().map(|(k, _)| format!("{} = ?", quote_identifier(k))).collect::<Vec<_>>().join(sep)
}

fn where_text(cond: &[(&str, Value)]) -> Source<String> {
    if cond.is_empty() { Err("どの行かが決まっていません。".into()) } else { Ok(pairs(cond, " AND ")) }
}

// ------------------------------------------------------------------ 探す
/// あるか。**届かない・見られないときは Err**
fn there(path: &Path) -> io::Result<bool> {
    match path.try_exists() {
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => Ok(false),
        other => other,
    }
}

/// 拡張子を除いた名前。終わりの点は拡張子とみなさない(Python の `Path.stem`)
pub fn stem_of(name: &str) -> String {
    let path = Path::new(name);
    let part = if name.ends_with('.') { path.file_name() } else { path.file_stem() };
    part.map_or(String::new(), |s| s.to_string_lossy().into_owned())
}

/// 名前で探す(`.sqlite3` → `.db`)。届かないときは Err(「無いなら作る」所はこちら)
pub fn find_strict(dir: &Path, names: &[&str]) -> io::Result<Option<PathBuf>> {
    for name in names {
        let stem = stem_of(name);
        for suffix in SUFFIXES {
            let candidate = dir.join(format!("{stem}{suffix}"));
            if there(&candidate)? {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

pub fn find(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    find_strict(dir, names).ok().flatten()
}

/// 打たれた名前で探す。拡張子まで打たれていれば、まずその名前そのもの
pub fn find_named(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = strip(name);
    if name.is_empty() {
        return None;
    }
    if Path::new(name).extension().is_some_and(|e| !e.is_empty()) {
        let candidate = dir.join(name);
        match std::fs::metadata(&candidate) {
            Ok(m) if m.is_file() => return Some(candidate),
            Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return None,
            _ => {}
        }
    }
    find(dir, &[name])
}

pub fn folder_reachable(dir: &Path) -> bool {
    dir.is_dir()
}

/// 第1パスを探した結果
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    pub path: Option<PathBuf>,
    /// 最後に見たとき、フォルダに届いていたか
    pub reachable: bool,
    /// 見た回数
    pub tries: u32,
}

impl Located {
    /// フォルダには届き、3回見てもファイルが無い(= 第2パスへ移ってよい)
    pub fn absent(&self) -> bool {
        self.path.is_none() && self.reachable
    }
    /// 3回ともフォルダに届かなかった(= 無いとは言えない)
    pub fn unreachable(&self) -> bool {
        self.path.is_none() && !self.reachable
    }
}

/// 第1パスの探し方。3回見てから決め、「無い・届かない」は1分だけ覚える
pub struct Locator {
    pub tries: u32,
    pub wait: Duration,
    pub remember: Duration,
    /// 見る前に呼ぶ(何回目か)。試験で「途中で見えるようになる」を作る
    pub before_try: Option<Box<dyn Fn(u32) + Send + Sync>>,
    seen: Mutex<HashMap<(PathBuf, String, bool), (Instant, Located)>>,
}

impl Default for Locator {
    fn default() -> Self {
        Self { tries: 3, wait: Duration::from_secs(1), remember: Duration::from_secs(60), before_try: None,
               seen: Mutex::default() }
    }
}

static LOCATOR: OnceLock<Locator> = OnceLock::new();

/// アプリ全体で使う1つ
pub fn locator() -> &'static Locator {
    LOCATOR.get_or_init(Locator::default)
}
/// 使い始める前に決める(試験で待ちを無くす)。もう使っていれば何もしない
pub fn set_locator(l: Locator) {
    let _ = LOCATOR.set(l);
}

impl Locator {
    /// `named` は打たれた名前の探し方(`find_named`)
    pub fn locate(&self, dir: &Path, name: &str, named: bool) -> Located {
        let key = (abspath(dir), name.to_string(), named);
        if let Some((at, hit)) = self.seen.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            if at.elapsed() < self.remember {
                return hit.clone();
            }
        }
        let mut reachable = false;
        for tries in 1..=self.tries {
            if tries > 1 {
                std::thread::sleep(self.wait);
            }
            if let Some(hook) = &self.before_try {
                hook(tries);
            }
            reachable = folder_reachable(dir);
            let found = if !reachable { None } else if named { find_named(dir, name) } else { find(dir, &[name]) };
            if found.is_some() {
                if tries > 1 {
                    log::info(NAME, &format!("{name}: {tries}回目で見つかりました({})", dir.display()));
                }
                return Located { path: found, reachable: true, tries };
            }
        }
        let result = Located { path: None, reachable, tries: self.tries };
        let why = if reachable { "ファイルがありません" } else { "フォルダに届きません" };
        log::warn(NAME, &format!("{name}: {}回見て{why}({})", self.tries, dir.display()));
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (Instant::now(), result.clone()));
        result
    }

    /// 覚えた「無い・届かない」を捨てる(「取り込む」を押したとき)
    pub fn forget(&self) {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// フォルダにある取り込み元らしいファイル(設定画面に出す)
pub fn list_source_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path())
        .filter(|p| SUFFIXES.iter().any(|s| {
            let name = file_name(p);
            if cfg!(windows) { name.to_lowercase().ends_with(s) } else { name.ends_with(s) }
        }))
        .collect();
    found.sort();
    found
}
