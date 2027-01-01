//! マスタ管理(見るだけ)。共有フォルダの sqlite3 の中身を見る(明1。元: `meisai/master_browse.py`)
//!
//! - 表は全部出す。行は 200 行ずつで、出さなかった分は必ず数で言う
//! - 絞り込みはどの列でも(`%` `_` は文字どおり)。並べ替えは実在する列だけ
//! - 共有を待つのは決めた秒数まで。応えないまま残っている読み込みに重ねない
//! - **どのファイルにも書かない。** CSV は書き出し先に書くだけ(ダウンロードしない・開かない)

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Map, Value as J};

use crate::log;
use crate::pynum::{repr, strip, Value};
use crate::pyos::os_error;
use crate::record_file::csv_line;
use crate::source_copy::Stamp;
use crate::source_db::{self, quote_identifier, Reader};
use crate::sql_sort::order_terms;
use crate::sqlite_toolkit::Row;

const NAME: &str = "meisai.master_browse";
pub const ROW_LIMIT: usize = 200;
pub const ROW_KEY: &str = "__行";
pub const READ_WAIT: Duration = Duration::from_secs(15);
pub const EXCEL_MAX_ROWS: usize = 1_048_575;
const FIX_HINT: &str = "置き場所は「設定」→「置き場所・取り込み」の「梱包資材マスタのフォルダ（共有）」\
                        で変えられます（変えるとすぐ、ここもその場所を見ます）。";

/// 画面にそのまま出す断り
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub message: String,
    /// 置き場所の話(画面は設定のその欄へ飛べるボタンを出す)
    pub place: bool,
}

impl Refusal {
    pub fn plain(message: impl Into<String>) -> Self {
        Self { message: message.into(), place: false }
    }
    /// 置き場所の話。直し方を添える
    pub fn place(message: impl std::fmt::Display) -> Self {
        Self { message: format!("{message}。{FIX_HINT}"), place: true }
    }
}

/// 見るファイル1つ
pub struct Source {
    pub key: &'static str,
    pub label: &'static str,
    note: &'static str,
    /// 既定の並びを、新しいもの(あとから入ったもの)が上にするか
    newest_first: bool,
}

pub static SOURCES: [Source; 2] = [
    Source {
        key: "master",
        label: "梱包資材マスタ",
        note: "梱包資材総合ツールのマスタ管理で直す表です。ここでは中身を見るだけです。\
               紙面の右上の文字（表「梱包明細打ち出し」）は、このアプリの「設定」から変えます。",
        newest_first: false,
    },
    Source {
        key: "history",
        label: "梱包明細履歴",
        note: "このアプリが書く明細の履歴です（全ライン・3年）。ここでは中身を見るだけです。\
               紙を探して紙面を作り直すのは「履歴」からです。",
        newest_first: true,
    },
];

/// 知らない名前なら先頭
pub fn source_of(key: &str) -> &'static Source {
    SOURCES.iter().find(|s| s.key == key).unwrap_or(&SOURCES[0])
}

/// 表の説明。並びもこの順を先にする
const TABLE_NOTES: [(&str, &str, &str); 4] = [
    ("master", "梱包明細打ち出し", "紙面の右上の文字（ID=1 の行）。このアプリが読みます"),
    ("history", "明細履歴", "1行 = 紙1枚"),
    ("history", "明細履歴_副番", "1行 = コイル1本（送信ID で紙とつながります）"),
    ("history", "整理記録", "3年より古い行を最後に整理した日"),
];

fn table_note(source: &Source, table: &str) -> &'static str {
    TABLE_NOTES.iter().find(|(k, t, _)| *k == source.key && *t == table).map_or("", |(_, _, n)| n)
}

/// 既定の並びに使う列。明細履歴は何台ものPCがまとめて送るので、入った順は出した順と揃わない
fn default_sort(source: &Source, table: &str) -> &'static str {
    if source.key == "history" && table == "明細履歴" { "出力日時" } else { "" }
}

/// 梱包資材マスタの場所。無ければ理由(届かないのか、無いのか)
pub fn find_master(folder: &Path, name: &str) -> Result<PathBuf, Refusal> {
    match source_db::find(folder, &[name]) {
        Some(path) => Ok(path),
        None if !folder.is_dir() => Err(Refusal::place(format!("共有フォルダに届きません: {}", folder.display()))),
        None => Err(Refusal::place(format!("{name} が見つかりません: {}", folder.display()))),
    }
}

/// 画面からの頼み
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub table: String,
    pub query: String,
    pub sort: String,
    pub descending: bool,
}

// ------------------------------------------------------------------ 待つのは決めた時間まで
#[derive(Default)]
struct Running {
    started: Vec<(u64, Instant)>,
    /// 待ちきれずに「応えません」と返したもの(まだ裏で待っている)
    overdue: Vec<u64>,
    next: u64,
}

/// 見る人。アプリに1つ
#[derive(Default)]
pub struct Browser {
    running: Arc<Mutex<Running>>,
    counts: Arc<Mutex<HashMap<PathBuf, (Stamp, HashMap<String, i64>)>>>,
}

/// 終わったら(途中で止まっても)一覧から抜く
struct Ticket(Arc<Mutex<Running>>, u64);
impl Drop for Ticket {
    fn drop(&mut self) {
        let mut r = self.0.lock().unwrap_or_else(|e| e.into_inner());
        r.started.retain(|(id, _)| *id != self.1);
        r.overdue.retain(|id| *id != self.1);
    }
}

impl Browser {
    fn bounded<T: Send + 'static>(&self, limit: Duration, run: impl FnOnce() -> T + Send + 'static) -> Result<T, Refusal> {
        let id = {
            let mut r = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if !r.overdue.is_empty() || r.started.iter().any(|(_, at)| at.elapsed() >= limit) {
                return Err(Refusal::plain("前の読み込みが、まだ共有の応えを待っています。少し待ってから、もう一度押してください。"));
            }
            r.next += 1;
            let id = r.next;
            r.started.push((id, Instant::now()));
            id
        };
        let ticket = Ticket(self.running.clone(), id);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("master-browse".into())
            .spawn(move || {
                let value = run();
                drop(ticket);
                let _ = tx.send(value);
            })
            .map_err(|e| Refusal::plain(format!("読み込みを始められません: {e}")))?;
        rx.recv_timeout(limit).map_err(|_| {
            let mut r = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if r.started.iter().any(|(i, _)| *i == id) {
                r.overdue.push(id);
            }
            Refusal::plain(format!("共有フォルダが{}秒以内に応えません。ネットワークを確かめてから、もう一度押してください。",
                                   crate::pynum::format_g(limit.as_secs_f64(), 6)))
        })
    }

    /// 表の一覧と、選んだ表の1ページ(画面へ返す形)。`find` は見るファイルを探す(共有を見るので、待つ側で呼ぶ)
    pub fn browse(&self, source: &'static Source, folder: &Path, ask: Ask, wait: Duration,
                  find: impl FnOnce() -> Result<PathBuf, Refusal> + Send + 'static) -> J {
        let started = Instant::now();
        let mut body = blank(source, folder, &ask);
        let counts = self.counts.clone();
        let read = self.bounded(wait, move || find().and_then(|path| read(&counts, source, &path, &ask)));
        match read.and_then(|r| r) {
            Ok(filled) => {
                log::info(NAME, &format!("マスタ管理: {} / {} を見ました({}行中 {}行・{:.1}秒)", source.label,
                    filled["table"].as_str().unwrap_or(""), filled["total"], filled["shown"], started.elapsed().as_secs_f64()));
                body.extend(filled);
            }
            Err(why) => {
                log::warn(NAME, &format!("マスタ管理: {} を読めません: {}", source.label, why.message));
                body.insert("error".into(), json!(why.message));
                body.insert("fix".into(), json!(if why.place { "share" } else { "" }));
            }
        }
        J::Object(body)
    }
}

fn blank(source: &Source, folder: &Path, ask: &Ask) -> Map<String, J> {
    let sources: Vec<J> = SOURCES.iter().map(|s| json!({"key": s.key, "label": s.label})).collect();
    let body = json!({
        "source": source.key, "label": source.label, "source_note": source.note, "sources": sources,
        "folder": folder.display().to_string(), "path": "", "error": "", "fix": "", "tables": [], "table": "",
        "table_note": "", "query": strip(&ask.query), "columns": [], "rows": [], "total": 0, "shown": 0, "note": "",
        "sort": "", "sort_dir": if ask.descending { "desc" } else { "asc" }, "order_label": "",
        "row_key": ROW_KEY, "limit": ROW_LIMIT,
    });
    if let J::Object(o) = body { o } else { Map::new() }
}

// ------------------------------------------------------------------ 読む
fn count(db: &Reader, table: &str, cond: &Cond) -> Result<i64, String> {
    let rows = db.query(&format!("SELECT COUNT(*) AS n FROM {}{}", quote_identifier(table), cond.text), &cond.params)?;
    Ok(rows.first().map_or(0, |r| if let Value::Int(n) = r.get("n") { *n } else { 0 }))
}

/// 絞り込みの条件(どの列でも)
struct Cond {
    text: String,
    params: Vec<Value>,
}

impl Cond {
    fn new(columns: &[String], query: &str) -> Self {
        let text = strip(query);
        if text.is_empty() || columns.is_empty() {
            return Self { text: String::new(), params: vec![] };
        }
        let escaped: String = text.chars().flat_map(|c| if "\\%_".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
        let each: Vec<String> =
            columns.iter().map(|n| format!("CAST({} AS TEXT) LIKE ?1 ESCAPE '\\'", quote_identifier(n))).collect();
        Self { text: format!(" WHERE ({})", each.join(" OR ")), params: vec![format!("%{escaped}%").into()] }
    }
}

/// 並び(rowid を使う / 使わない)と、並べ替えに使った列
struct Order {
    with_rowid: String,
    plain: String,
    sort: String,
}

impl Order {
    fn new(source: &Source, columns: &[String], ask: &Ask, default: &str) -> Self {
        let has = |name: &str| !name.is_empty() && columns.iter().any(|c| c == name);
        if has(&ask.sort) {
            let terms = order_terms(&quote_identifier(&ask.sort), if ask.descending { "DESC" } else { "ASC" });
            // 同じ値の並びが揺れないように rowid で確定させる
            return Self { with_rowid: format!(" ORDER BY {terms}, rowid ASC"), plain: format!(" ORDER BY {terms}"), sort: ask.sort.clone() };
        }
        let direction = if source.newest_first { "DESC" } else { "ASC" };
        let first = has(default).then(|| format!("{} {direction}", quote_identifier(default)));
        let plain = first.as_ref().map_or(String::new(), |f| format!(" ORDER BY {f}"));
        let head = first.map_or(String::new(), |f| f + ", ");
        Self { with_rowid: format!(" ORDER BY {head}rowid {direction}"), plain, sort: String::new() }
    }
}

/// 行を引く。rowid の無い表は、rowid を使わない並びで引き直す。戻りの真偽は rowid があったか
fn select(db: &Reader, table: &str, cond: &Cond, order: &Order, limit: Option<usize>) -> Result<(Vec<Row>, bool), String> {
    let quoted = quote_identifier(table);
    let tail = limit.map_or(String::new(), |n| format!(" LIMIT {n}"));
    let first = db.query(&format!("SELECT rowid AS \"{ROW_KEY}\", * FROM {quoted}{}{}{tail}", cond.text, order.with_rowid), &cond.params);
    match first {
        Ok(rows) => Ok((rows, true)),
        Err(why) if !why.contains("rowid") => Err(why),
        Err(_) => Ok((db.query(&format!("SELECT * FROM {quoted}{}{}{tail}", cond.text, order.plain), &cond.params)?, false)),
    }
}

/// 画面へ返す1マス。JSON に載らない値(バイナリ・無限大)は文字にする
pub(crate) fn cell(value: &Value) -> J {
    match value {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(v) if v.is_finite() => json!(v),
        Value::Float(v) => json!(repr(*v)),
        Value::Text(t) => json!(t),
        Value::Blob(b) => json!(binary(b)),
    }
}

fn binary(b: &[u8]) -> String {
    format!("（バイナリ {} バイト）", b.len())
}

/// 3桁ごとの区切り(Python の `{:,}`)
pub fn commas(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

type Counts = Mutex<HashMap<PathBuf, (Stamp, HashMap<String, i64>)>>;

fn read(counts: &Counts, source: &Source, path: &Path, ask: &Ask) -> Result<Map<String, J>, Refusal> {
    // 目印は開く前に取る(開いたあとだと、その間に書かれた分の行数を古いまま覚える)
    let stamp = source_db::file_stamp(path);
    let db = source_db::open_read_only(path).map_err(Refusal::plain)?;
    fill(counts, &db, source, path, stamp, ask).map_err(|e| Refusal::plain(format!("{}を読めません: {e}", source.label)))
}

/// 表ごとの行数。ファイルが変わっていなければ控えを使う。数えられない表は -1
fn count_all(counts: &Counts, db: &Reader, path: &Path, stamp: Option<Stamp>, names: &[String]) -> HashMap<String, i64> {
    let mut kept = counts.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(now), Some((then, known))) = (&stamp, kept.get(path)) {
        if now == then && known.len() == names.len() && names.iter().all(|n| known.contains_key(n)) {
            return known.clone();
        }
    }
    drop(kept);
    let none = Cond { text: String::new(), params: vec![] };
    let fresh: HashMap<String, i64> = names.iter().map(|n| (n.clone(), count(db, n, &none).unwrap_or(-1))).collect();
    if let Some(stamp) = stamp {
        kept = counts.lock().unwrap_or_else(|e| e.into_inner());
        kept.insert(path.to_path_buf(), (stamp, fresh.clone()));
    }
    fresh
}

fn fill(counts: &Counts, db: &Reader, source: &Source, path: &Path, stamp: Option<Stamp>, ask: &Ask) -> Result<Map<String, J>, String> {
    let mut out = Map::new();
    out.insert("path".into(), json!(path.display().to_string()));
    let all = db.table_names()?;
    // 説明のある表(このアプリが使う表)が先、残りは名前順
    let known = TABLE_NOTES.iter().filter(|(k, _, _)| *k == source.key).map(|(_, t, _)| t.to_string());
    let mut names: Vec<String> = known.filter(|t| all.contains(t)).collect();
    names.extend(all.into_iter().filter(|n| table_note(source, n).is_empty()));
    let mut number = count_all(counts, db, path, stamp, &names);

    let table = names.iter().find(|n| **n == ask.table).or(names.first()).cloned().unwrap_or_default();
    let mut shown = 0;
    if !table.is_empty() {
        let columns = db.columns(&table)?;
        let cond = Cond::new(&columns, &ask.query);
        let default = Some(default_sort(source, &table)).filter(|d| columns.iter().any(|c| c == d)).unwrap_or("");
        let order = Order::new(source, &columns, ask, default);
        let total = if cond.text.is_empty() {
            // 見ている表は数え直す(「ほか N行」に使う)
            let fresh = count(db, &table, &cond).unwrap_or(-1);
            number.insert(table.clone(), fresh);
            fresh.max(0)
        } else {
            count(db, &table, &cond)?
        };
        let (rows, has_rowid) = select(db, &table, &cond, &order, Some(ROW_LIMIT))?;
        shown = rows.len();
        let rows: Vec<J> = rows.iter().enumerate().map(|(i, row)| {
            let mut record: Map<String, J> = row.0.iter().map(|(k, v)| (k.clone(), cell(v))).collect();
            if !has_rowid {
                record.insert(ROW_KEY.into(), json!(i + 1));
            }
            J::Object(record)
        }).collect();
        let label = match (&order.sort, default) {
            (s, _) if !s.is_empty() => format!("{s} の{}順", if ask.descending { "大きい" } else { "小さい" }),
            (_, "") if !has_rowid => "並びは決まっていません（rowid の無い表）".into(),
            (_, d) if !d.is_empty() => format!("{d} の{}順", if source.newest_first { "新しい" } else { "古い" }),
            _ => if source.newest_first { "入った順（新しいものが上）" } else { "入った順" }.into(),
        };
        let hidden = total - shown as i64;
        if hidden > 0 {
            out.insert("note".into(), json!(format!("{}行のうち {}行を出しています（ほか {}行）。絞り込むと目当ての行が出ます。",
                                                    commas(total), commas(shown as i64), commas(hidden))));
        }
        out.insert("columns".into(), json!(columns));
        out.insert("rows".into(), J::Array(rows));
        out.insert("total".into(), json!(total));
        out.insert("sort".into(), json!(order.sort));
        out.insert("order_label".into(), json!(label));
    }
    let tables: Vec<J> = names.iter().map(|n| json!({"table": n, "rows": number[n], "note": table_note(source, n)})).collect();
    out.insert("tables".into(), J::Array(tables));
    out.insert("table_note".into(), json!(table_note(source, &table)));
    out.insert("table".into(), json!(table));
    out.insert("shown".into(), json!(shown));
    Ok(out)
}

// ------------------------------------------------------------------ CSV
/// 日時の列は Excel に日時として読ませる
const DATETIME_COLUMNS: [&str; 4] = ["出力日時", "作り直し日時", "最後に紙面を開いた日時", "更新日時"];

/// CSV の1マス。Excel で開いたとき元の文字のまま出るようにする(副番 1-10 が日付に化けない)
pub fn excel_cell(column: &str, value: &Value) -> String {
    static MISREAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+\s*[-/]\s*\d+|0\d+|[=+\-@])").unwrap());
    let text = match value {
        Value::Null => return String::new(),
        Value::Blob(b) => binary(b),
        Value::Text(t) => t.clone(),
        other => return other.py_str(),
    };
    if !DATETIME_COLUMNS.contains(&column) && MISREAD.is_match(&text) {
        format!("=\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// 表を CSV に書き出す(絞り込み・並べ替えのまま、全行。UTF-8 の BOM 付き・CRLF)。書くだけ
pub fn export_csv(source: &Source, path: &Path, ask: &Ask, out_dir: &Path, max_rows: usize) -> Result<J, Refusal> {
    let unread = |e: String| Refusal::plain(format!("{}を読めません: {e}", source.label));
    let db = source_db::open_read_only(path).map_err(Refusal::plain)?;
    let table = &ask.table;
    if !db.table_names().map_err(unread)?.contains(table) {
        return Err(Refusal::plain(format!("{}に表「{table}」がありません。", source.label)));
    }
    let columns = db.columns(table).map_err(unread)?;
    let cond = Cond::new(&columns, &ask.query);
    let order = Order::new(source, &columns, ask, default_sort(source, table));
    let (rows, _) = select(&db, table, &cond, &order, None).map_err(unread)?;

    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|\s]+"#).unwrap());
    let file = format!("{}_{}_{}.csv", source.label, UNSAFE.replace_all(table, "_"), chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let target = out_dir.join(&file);
    let written = rows.len().min(max_rows);
    let save = || -> std::io::Result<()> {
        let mut out = std::io::BufWriter::new(std::fs::File::create(&target)?);
        // `__行` は書かない(取り込み元の列ではない)
        out.write_all(("\u{feff}".to_string() + &csv_line(&columns)).as_bytes())?;
        for row in &rows[..written] {
            let cells: Vec<String> = row.0[row.0.len() - columns.len()..].iter().map(|(c, v)| excel_cell(c, v)).collect();
            out.write_all(csv_line(&cells).as_bytes())?;
        }
        out.flush()
    };
    save().map_err(|e| {
        let _ = std::fs::remove_file(&target); // 書きかけを残さない
        Refusal::plain(format!("CSV を書けません: {}", os_error(&e, &target)))
    })?;

    let mut note = String::new();
    let query = strip(&ask.query);
    if !query.is_empty() {
        note += &format!("絞り込み「{query}」に合う行だけです。");
    }
    if rows.len() > written {
        note += &format!("Excel で開ける{}行までで止めました（ほか {}行は書いていません。絞り込んでください）。",
                         commas(max_rows as i64), commas((rows.len() - written) as i64));
    }
    if written == 0 {
        note += "合う行はありませんでした（見出しだけのファイルです）。";
    }
    log::info(NAME, &format!("マスタ管理: {} / {table} を書き出しました: {}({written}行)", source.label, target.display()));
    Ok(json!({"file": file, "folder": out_dir.display().to_string(), "rows": written, "note": note}))
}
