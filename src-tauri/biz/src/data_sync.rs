//! 仕掛台帳の取り込み(明3。元: `meisai/data_sync.py`)。手元DB の台帳の表と `取り込み記録` を書くのはここだけ。
//!
//! ```text
//! 第1パス(3回見る) ─無─▶ 第2パス ─無─▶ アプリのフォルダの写し
//!    │ 読む前に目印を取る → 読む → 表を総入れ替え → 記録
//!    └ 第2パスにも同じ表があれば、第1パスに無いロット(受注)だけ足す
//! ```
//! **読めない・届かない・元が空のときは、手元を前の中身のまま残す。**

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::Connection;
use serde_json::{json, Value as J};

use crate::import_specs::{key, spec, Spec, RESULTS, SOURCE_TABLE};
use crate::log;
use crate::ls4_source::{self, choose_table, missing_required, COL_LOT, COL_START};
use crate::pynum::{strip, Value};
use crate::source_copy::{abspath, file_name, Stamp};
use crate::source_db::{self, file_stamp, find, find_named, locator};
use crate::sqlite_toolkit::{error_text, now_db_string, run, select, Row};

const NAME: &str = "meisai.data_sync";
/// 仕掛当工程(LS4)の表。名前を変えられるのはここだけ
const LS4: &str = "仕掛当工程";
const RESULTS_TABLE: &str = "仕掛ロット_実績";
const RESULTS_NOTE: &str = "仕掛ロット(実績)";

/// 取り込み元の置き場所と名前。設定を変えるとすぐ効くよう、要求のたびに作る
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub app_dir: PathBuf,
    /// 仕掛台帳のフォルダと、3つのファイル(手元の表名, ファイル名)
    pub lot_dir: PathBuf,
    pub lot: Vec<(String, String)>,
    /// 梱包課共有のフォルダと、1つのファイル
    pub konpo_dir: PathBuf,
    pub konpo: Vec<(String, String)>,
    /// 第2パス(4ファイル共通)のフォルダ
    pub second_dir: Option<PathBuf>,
    /// 第2パスだけ名前を変えた表
    pub second: HashMap<String, String>,
}

pub type Found = Vec<(String, PathBuf)>;

pub(crate) fn of<'a>(found: &'a Found, table: &str) -> Option<&'a PathBuf> {
    found.iter().find(|(t, _)| t == table).map(|(_, p)| p)
}

impl Sources {
    /// 第1パスで探す名前
    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.lot.iter().chain(&self.konpo).map(|(t, n)| (t.as_str(), n.as_str()))
    }
    fn is_konpo(&self, table: &str) -> bool {
        self.konpo.iter().any(|(t, _)| t == table)
    }
    fn primary(&self, table: &str) -> &Path {
        if self.is_konpo(table) { &self.konpo_dir } else { &self.lot_dir }
    }
    /// 第2パスのファイル名。設定していない表は第1パスと同じ名前
    pub fn second_files(&self) -> Vec<(&str, &str)> {
        self.files().map(|(t, n)| (t, self.second.get(t).map_or(n, String::as_str))).collect()
    }

    /// 見つからなかったファイル(手元の表名 → 名前)
    pub fn missing(&self, found: &Found) -> J {
        self.files().filter(|(t, _)| of(found, t).is_none()).map(|(t, n)| (t.to_string(), json!(n))).collect::<serde_json::Map<_, _>>().into()
    }

    /// 第2パスのファイル。第1パスと同じファイルは数えない(2度読まない)
    pub fn find_second(&self) -> Found {
        let Some(dir) = &self.second_dir else { return Vec::new() };
        let first = |table: &str, name: &str| {
            if self.is_konpo(table) { find_named(&self.konpo_dir, name) } else { find(&self.lot_dir, &[name]) }
        };
        let firsts: HashMap<&str, Option<PathBuf>> = self.files().map(|(t, n)| (t, first(t, n))).collect();
        self.second_files().into_iter().filter_map(|(table, name)| {
            let path = find_named(dir, name)?;
            let same = firsts[table].as_deref().is_some_and(|f| same_file(f, &path));
            (!same).then(|| (table.to_string(), path))
        }).collect()
    }

    /// 4ファイルを探す。見つかったものだけ(届いた分だけでも最新にする)
    pub fn find(&self) -> Found {
        let second = self.find_second();
        self.files().filter_map(|(table, name)| {
            let first = locator().locate(self.primary(table), name, self.is_konpo(table)).path;
            let path = first.or_else(|| of(&second, table).cloned()).or_else(|| find(&self.app_dir, &[name]))?;
            Some((table.to_string(), path))
        }).collect()
    }

    /// 第1パスのフォルダに3回とも届かなかったか(届かなければ、そのフォルダ)
    pub fn unreachable(&self, table: &str) -> Option<&Path> {
        let (_, name) = self.files().find(|(t, _)| *t == table)?;
        let dir = self.primary(table);
        locator().locate(dir, name, self.is_konpo(table)).unreachable().then_some(dir)
    }

    /// 第1パスに**届かない**ので、代わりのファイルで入れ替えないときの理由。
    /// 前に第1パスから取り込んでいて、いま「届くが無い」と言い切れないとき
    fn held_back(&self, conn: &Connection, table: &str, path: &Path) -> String {
        let primary = self.primary(table);
        if path.parent().is_some_and(|p| same_file(p, primary)) {
            return String::new();
        }
        let last = one_text(conn, "SELECT ファイル FROM 取り込み記録 WHERE テーブル = ?", table).unwrap_or_default();
        let last = Path::new(&last);
        if last.as_os_str().is_empty() || same_file(last, path) || !last.parent().is_some_and(|p| same_file(p, primary)) {
            return String::new();
        }
        let name = self.files().find(|(t, _)| *t == table).map_or_else(|| file_name(path), |(_, n)| n.to_string());
        let located = locator().locate(primary, &name, self.is_konpo(table));
        if located.absent() {
            return String::new();
        }
        let (dir, other) = (primary.display(), file_name(path));
        if located.path.is_some() {
            format!("{table}: 第1パス({dir})のファイルが見つかったので、{other} では入れ替えず、次の取り込みで第1パスから読みます")
        } else {
            format!("{table}: 第1パス({dir})に届かないので、手元は前の中身のままにしました\
                     ({other} で入れ替えていません。届くようになったら取り込み直します)")
        }
    }

    /// 見つからなかったときに言う場所と名前
    fn not_found(&self, wanted: &dyn Fn(&str) -> bool) -> String {
        let names = |files: &mut dyn Iterator<Item = (&str, &str)>| {
            files.filter(|(t, _)| wanted(t)).map(|(_, n)| n.to_string()).collect::<Vec<_>>().join(", ")
        };
        let pairs = |v: &[(String, String)]| names(&mut v.iter().map(|(t, n)| (t.as_str(), n.as_str())));
        let mut places = Vec::new();
        for (dir, files) in [(&self.lot_dir, &self.lot), (&self.konpo_dir, &self.konpo)] {
            if files.iter().any(|(t, _)| wanted(t)) {
                places.push(format!("{} に {} を", dir.display(), pairs(files)));
            }
        }
        if let Some(dir) = &self.second_dir {
            places.push(format!("(第2パスは {} に {})", dir.display(), names(&mut self.second_files().into_iter())));
        }
        format!("取り込み元が見つかりません。{}置いてください。", places.join("、"))
    }
}

pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let full = abspath(p);
        if cfg!(windows) { full.to_string_lossy().replace('/', "\\").to_lowercase().into() } else { full.into_os_string() }
    };
    norm(a) == norm(b)
}

/// 仕掛当工程を実績の形式で読むファイルか(名前が LS4LOT 以外)
fn is_results_file(table: &str, path: &Path) -> bool {
    table == LS4 && ls4_source::is_results_name(&file_name(path))
}

// ------------------------------------------------------------------ 結果
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub imported: Vec<(String, i64)>,
    pub errors: Vec<String>,
    /// 知らせ(失敗ではない)
    pub notes: Vec<String>,
}

impl Outcome {
    fn count(&mut self, table: &str, n: i64) {
        match self.imported.iter_mut().find(|(t, _)| t == table) {
            Some(hit) => hit.1 = n,
            None => self.imported.push((table.into(), n)),
        }
    }
    fn counted(&self, table: &str) -> Option<i64> {
        self.imported.iter().find(|(t, _)| t == table).map(|(_, n)| *n)
    }
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
    pub fn summary(&self) -> String {
        if self.imported.is_empty() && !self.ok() {
            return "取り込めませんでした".into();
        }
        let parts: Vec<String> = self.imported.iter().map(|(t, n)| format!("{t} {}件", comma(*n))).collect();
        let mut text = if parts.is_empty() { "0件".into() } else { parts.join(" / ") };
        if !self.ok() {
            text += &format!("（{}件の問題あり）", self.errors.len());
        }
        text
    }
}

/// 3桁ごとに区切る(Python の `{n:,}`)
fn comma(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ------------------------------------------------------------------ 読む
type Tables = Vec<(String, Vec<String>)>;

/// 表と列。表の一覧を引けなければ空
fn tables_of(path: &Path) -> Tables {
    let names = source_db::table_names(path).unwrap_or_else(|why| {
        log::warn(NAME_SOURCE, &format!("テーブル一覧を引けません ({}): {why}", path.display()));
        Vec::new()
    });
    names.into_iter().map(|t| {
        let columns = source_db::table_columns(path, &t).unwrap_or_default();
        (t, columns)
    }).collect()
}
const NAME_SOURCE: &str = "coil_packing_tools.source_db";

/// 実績の形式の列をそろえていないとき、足りないと言う列
fn best_missing(tables: &Tables) -> Vec<&'static str> {
    let best = tables.iter().find(|t| t.0 == SOURCE_TABLE).or(tables.first());
    missing_required(best.map_or(&[], |t| &t.1))
}

enum NotRead {
    /// 元の表が空(書き直している途中かもしれない)。手元は前のまま
    Empty(String),
    Failed(String),
}
impl NotRead {
    fn why(self) -> String {
        match self {
            NotRead::Empty(w) | NotRead::Failed(w) => w,
        }
    }
}

struct Source {
    rows: Vec<Row>,
    spec: &'static Spec,
    results: bool,
    note: String,
}

/// 取り込み元の行と対応表。LS4LOT 以外の名前なら、実績の形式からロットごとに作業開始がいちばん新しい1行
fn read_source(table: &str, path: &Path) -> Result<Source, NotRead> {
    let name = file_name(path);
    if !is_results_file(table, path) {
        let rows = source_db::read_table(path, SOURCE_TABLE).map_err(NotRead::Failed)?;
        return Ok(Source { rows, spec: spec(table), results: false, note: String::new() });
    }
    let tables = tables_of(path);
    let Some(picked) = choose_table(&tables, SOURCE_TABLE) else {
        return Err(NotRead::Failed(format!("{name} に実績の形式の列がありません: {}(名前が LS4LOT 以外のファイルは実績の形式で読みます)",
                                           best_missing(&tables).join(", "))));
    };
    let all = source_db::read_table(path, picked).map_err(NotRead::Failed)?;
    if all.is_empty() {
        return Err(NotRead::Empty(format!("{name} の表が空です(書き直し中かもしれません)")));
    }
    let rows: Vec<Row> = ls4_source::pick_rows(&all, None).into_iter().cloned().collect();
    let note = format!("{LS4}: {name} は実績の形式で読みました(月を問わず、ロットごとにいちばん新しい行 {}ロット / 全 {}行)",
                       comma(rows.len() as i64), comma(all.len() as i64));
    Ok(Source { rows, spec: RESULTS, results: true, note })
}

/// 第2パスのファイルに足りない列(取り込み元の列名)。読めなければ空
pub fn second_missing_columns(path: &Path, table: &str) -> Vec<&'static str> {
    if is_results_file(table, path) {
        let tables = tables_of(path);
        if tables.is_empty() || choose_table(&tables, SOURCE_TABLE).is_some() {
            return Vec::new();
        }
        return best_missing(&tables);
    }
    let have = source_db::table_columns(path, SOURCE_TABLE).unwrap_or_default();
    if have.is_empty() {
        return Vec::new();
    }
    spec(table).iter().map(|s| s.1).filter(|src| !have.iter().any(|h| h == src)).collect()
}

/// 元の `_更新情報` にある作成日時。無ければ空(LS4LOT には無い)
fn source_created_at(path: &Path) -> String {
    let rows = source_db::read_table(path, "_更新情報").unwrap_or_default();
    rows.iter().find(|r| strip(&r.get("項目").text_or_empty()) == "作成日時")
        .map_or(String::new(), |r| strip(&r.get("値").text_or_empty()).to_string())
}

/// 対応表のとおりに変換した行。鍵が空なら None
struct Reader<'a> {
    spec: &'a Spec,
    at: Vec<Option<usize>>,
    key: usize,
}
impl<'a> Reader<'a> {
    fn new(spec: &'a Spec, key: &str, first: Option<&Row>) -> Self {
        let at = spec.iter().map(|(_, src, _)| first.and_then(|r| r.0.iter().rposition(|(n, _)| n == src))).collect();
        Self { spec, at, key: spec.iter().position(|s| s.0 == key).unwrap_or(0) }
    }
    fn read(&self, row: &Row) -> Option<Vec<Value>> {
        let values: Vec<Value> = self.spec.iter().zip(&self.at)
            .map(|((_, _, conv), at)| conv.read(at.map_or(&Value::Null, |i| &row.0[i].1))).collect();
        (!strip(&values[self.key].py_str()).is_empty()).then_some(values)
    }
    fn insert_sql(&self, table: &str) -> String {
        let cols: Vec<String> = self.spec.iter().map(|s| format!("\"{}\"", s.0)).collect();
        format!("INSERT INTO \"{table}\" ({}) VALUES ({})", cols.join(", "), vec!["?"; cols.len()].join(", "))
    }
}

/// まとめて書く。途中で失敗したら全部戻る
fn write_all(conn: &Connection, clear: Option<&str>, insert: &str, rows: &[Vec<Value>]) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    if let Some(table) = clear {
        tx.execute(&format!("DELETE FROM \"{table}\""), [])?;
    }
    let mut add = tx.prepare(insert)?;
    for row in rows {
        add.execute(rusqlite::params_from_iter(row))?;
    }
    drop(add);
    tx.commit()
}

// ------------------------------------------------------------------ 取り込む
/// 1つの表を総入れ替えで取り込む。鍵の列が無い・読めない・元が空なら入れ替えない
fn import_table(conn: &Connection, table: &str, path: &Path, out: &mut Outcome) -> Done<()> {
    // 目印は読む前に取る(読んでいる間に上流が書いた分を「取り込んだ」と覚えない)
    let stamp = file_stamp(path);
    let created_at = source_created_at(path);
    let kept = || conn.query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let src = match read_source(table, path) {
        Ok(src) => src,
        Err(NotRead::Empty(why)) => {
            out.count(table, 0);
            out.notes.push(format!("{table}: {why}。手元は前の中身のまま({}件)です。入れ替えていません", comma(kept())));
            log::warn(NAME, &format!("{table}: {why}(手元は前の中身のまま)"));
            return Ok(());
        }
        Err(NotRead::Failed(why)) => {
            log::warn(NAME, &format!("{table}: 読み取り失敗 {why}"));
            out.errors.push(format!("{table}: {why}"));
            return Ok(());
        }
    };
    if file_stamp(path) != stamp {
        log::info(NAME, &format!("{table}: 読んでいる間に元が書き換わりました。次の取り込みで読み直します"));
    }
    if !src.note.is_empty() {
        out.notes.push(src.note.clone());
    }
    if src.rows.is_empty() && !src.results {
        out.count(table, 0);
        let kept = kept();
        if kept > 0 {
            out.notes.push(format!("{table}: 元の表が空なので、手元は前の中身のまま({}件)です。入れ替えていません", comma(kept)));
        }
        // この形の元は見た、とだけ覚える(「新しい台帳があります」を出し続けない)
        if let Some(at) = &stamp {
            run(conn, "UPDATE 取り込み記録 SET 目印 = ?, 更新時刻 = ? WHERE テーブル = ? AND ファイル = ?",
                &[stamp_text(&stamp).into(), mtime(at).into(), table.into(), path.display().to_string().into()])
                .map_err(|e| error_text(&e))?;
        }
        return Ok(());
    }

    let reader = Reader::new(src.spec, key(table), src.rows.first());
    let missing: Vec<&str> = if src.rows.is_empty() { vec![] } else {
        src.spec.iter().zip(&reader.at).filter(|(_, at)| at.is_none()).map(|(s, _)| s.1).collect()
    };
    if !missing.is_empty() {
        let key_src = src.spec[reader.key].1;
        let note = format!("{table}: 元のファイルに無い列があります: {}", missing.join(", "));
        if missing.contains(&key_src) {
            out.errors.push(format!("{note} ── {key_src} が無いので取り込みません"));
            log::warn(NAME, &format!("{table}: 鍵の列が無いため取り込みを見送りました: ['{key_src}']"));
            return Ok(());
        }
        out.errors.push(format!("{note} ── その列は空で取り込みます"));
        log::warn(NAME, &format!("{table}: 元に無い列: ['{}']", missing.join("', '")));
    }
    let rows: Vec<Vec<Value>> = src.rows.iter().filter_map(|r| reader.read(r)).collect();
    if let Err(e) = write_all(conn, Some(table), &reader.insert_sql(table), &rows) {
        log::error(NAME, &format!("{table}: 取り込み中にエラー: {}", error_text(&e)));
        out.errors.push(format!("{table}: {}", error_text(&e)));
        return Ok(());
    }
    let n = rows.len() as i64;
    out.count(table, n);
    note_imported(conn, table, path, n, &stamp, &created_at)?;
    log::info(NAME, &format!("{table}: {n}件取り込み({}件スキップ)", src.rows.len() - rows.len()));
    Ok(())
}

/// 第2パスから、第1パスに無いロット(受注)だけを足す。読めなければ一言残して何もしない
fn merge_second(conn: &Connection, table: &str, path: &Path, out: &mut Outcome) -> Done<()> {
    let key = key(table);
    let stamp = file_stamp(path);
    let src = match read_source(table, path) {
        Ok(src) => src,
        Err(why) => {
            let why = why.why();
            out.errors.push(format!("{table}: 第2パスのファイルを読めませんでした({why})"));
            log::warn(NAME, &format!("{table}: 2つ目 {} を読めません: {why}", path.display()));
            return Ok(());
        }
    };
    let reader = Reader::new(src.spec, key, src.rows.first());
    let key_src = src.spec[reader.key].1;
    if second_missing_columns(path, table).contains(&key_src) {
        out.errors.push(format!("{table}: 第2パスのファイル {} に鍵の列がありません({key_src})。第2パスからは足していません", file_name(path)));
        return Ok(());
    }
    let have: HashSet<String> = select(conn, &format!("SELECT DISTINCT \"{key}\" AS k FROM \"{table}\""), &[], &utf8)
        .map_err(|e| error_text(&e))?.iter().map(|r| r.get("k").py_str()).collect();
    let rows: Vec<Vec<Value>> = src.rows.iter().filter_map(|r| reader.read(r))
        .filter(|v| !have.contains(&v[reader.key].py_str())).collect();
    if let Err(e) = write_all(conn, None, &reader.insert_sql(table), &rows) {
        log::error(NAME, &format!("{table}: 2つ目から足す途中でエラー: {}", error_text(&e)));
        out.errors.push(format!("{table}: 第2パスから足せませんでした({})", error_text(&e)));
        return Ok(());
    }
    let added = rows.len() as i64;
    note_imported(conn, &second_note(table), path, added, &stamp, &source_created_at(path))?;
    if added > 0 {
        out.count(table, out.counted(table).unwrap_or(0) + added);
        let keys: HashSet<String> = rows.iter().map(|v| v[reader.key].py_str()).collect();
        out.notes.push(format!("{table}: 第1パスに無い{} {}件({}行)を第2パス({})から足しました",
                               if key == "受注番号" { "受注" } else { "ロット" }, comma(keys.len() as i64), comma(added), file_name(path)));
    }
    log::info(NAME, &format!("{table}: 2つ目({})から {added}行 足しました", path.display()));
    Ok(())
}

/// 仕掛ロットから外れた(LS4 を通り終えた)ロットのために、実績の形式のファイルから用途・材質・板厚などを入れる
fn import_results_lots(conn: &Connection, paths: &[&PathBuf], out: &mut Outcome) -> Done<()> {
    let (place, mark) = results_mark(paths);                 // 目印は読む前に
    let mut best: Vec<(String, Row)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for path in paths {
        let tables = tables_of(path);
        let Some(picked) = choose_table(&tables, SOURCE_TABLE) else { continue };
        let rows = match source_db::read_table(path, picked) {
            Ok(rows) => rows,
            Err(why) => {
                out.errors.push(format!("{RESULTS_NOTE}: {} を読めませんでした({why})。前の中身のままです", file_name(path)));
                log::warn(NAME, &format!("{RESULTS_NOTE}: {} を読めません: {why}", path.display()));
                return Ok(());
            }
        };
        for row in rows {
            let lot = strip(&row.get(COL_LOT).text_or_empty()).to_uppercase();
            if lot.is_empty() {
                continue;
            }
            match at.get(&lot) {
                Some(&i) => {
                    if row.get(COL_START).text_or_empty() > best[i].1.get(COL_START).text_or_empty() {
                        best[i].1 = row;
                    }
                }
                None => {
                    at.insert(lot.clone(), best.len());
                    best.push((lot, row));
                }
            }
        }
    }
    if best.is_empty() {
        log::info(NAME, &format!("{RESULTS_NOTE}: 実績のファイルにロットの行がありません(前の中身のまま)"));
        return Ok(());
    }
    let lots = spec("仕掛ロット");
    let rows: Vec<Vec<Value>> = best.iter().map(|(lot, row)| {
        lots.iter().map(|(col, src, conv)| if *col == "ロット番号" { lot.as_str().into() } else { conv.read(row.get(src)) }).collect()
    }).collect();
    if let Err(e) = write_all(conn, Some(RESULTS_TABLE), &Reader::new(lots, "ロット番号", None).insert_sql(RESULTS_TABLE), &rows) {
        log::error(NAME, &format!("{RESULTS_NOTE}: 取り込み中にエラー: {}", error_text(&e)));
        out.errors.push(format!("{RESULTS_NOTE}: {}", error_text(&e)));
        return Ok(());
    }
    let n = rows.len() as i64;
    run(conn, "INSERT INTO 取り込み記録 (テーブル, ファイル, 更新時刻, 取り込み日時, 元作成日時, 件数, 目印) VALUES (?, ?, 0, ?, '', ?, ?) \
               ON CONFLICT(テーブル) DO UPDATE SET ファイル=excluded.ファイル, 取り込み日時=excluded.取り込み日時, 件数=excluded.件数, \
               目印=excluded.目印",
        &[RESULTS_NOTE.into(), place.into(), now_db_string().into(), n.into(), mark.into()]).map_err(|e| error_text(&e))?;
    let names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
    out.notes.push(format!("仕掛ロットに無いロットのために、{} から {}ロットの用途・材質・板厚を取り込みました", names.join(", "), comma(n)));
    log::info(NAME, &format!("{RESULTS_NOTE}: {n} ロット取り込み"));
    Ok(())
}

/// 手元DB に書けない・読めない理由
type Done<T> = Result<T, String>;

/// 4ファイルまとめて取り込む。`force` でなければ、前から変わっていないファイルは飛ばす。`only` は取り込む表。
/// 同時に1つだけ動かすのは呼び手の仕事
pub fn import_all(conn: &Connection, src: &Sources, force: bool, only: Option<&[String]>, progress: &dyn Fn(i64, &str)) -> Done<Outcome> {
    let wanted = |t: &str| only.is_none_or(|o| o.iter().any(|x| x == t));
    let mut out = Outcome::default();
    if force {
        locator().forget();                                  // 押したときは「無い・届かない」を覚えたままにしない
    }
    let found: Found = src.find().into_iter().filter(|(t, _)| wanted(t)).collect();
    if found.is_empty() {
        out.errors.push(src.not_found(&wanted));
        progress(100, "取り込み元が見つかりません");
        return Ok(out);
    }
    let second = src.find_second();
    for (i, (table, path)) in found.iter().enumerate() {
        progress((100 * i / found.len()) as i64, &format!("{table} を読み込み中...（{}/{}）", i + 1, found.len()));
        let extra = of(&second, table).filter(|e| *e != path);
        if !force && !needs_import(conn, path)? && !extra.map_or(Ok(false), |e| needs_import(conn, e))? {
            log::info(NAME, &format!("{table}: 元が変わっていないので飛ばします ({})", file_name(path)));
            continue;
        }
        let why = src.held_back(conn, table, path);
        if !why.is_empty() {
            log::warn(NAME, &why);
            out.errors.push(why);
            continue;
        }
        import_table(conn, table, path, &mut out)?;
        if let Some(extra) = extra.filter(|_| out.counted(table).is_some()) {
            merge_second(conn, table, extra, &mut out)?;
        }
    }
    if wanted(LS4) {
        let results: Vec<&PathBuf> = [of(&found, LS4), of(&second, LS4)].into_iter().flatten().filter(|p| is_results_file(LS4, p)).collect();
        if !results.is_empty() && (force || results_changed(conn, &results)?) {
            import_results_lots(conn, &results, &mut out)?;
        }
    }
    for (table, name) in src.files().filter(|(t, _)| wanted(t) && of(&found, t).is_none()) {
        out.errors.push(format!("{name} が見つからないため {table} は更新していません"));
    }
    progress(100, &out.summary());
    Ok(out)
}

// ------------------------------------------------------------------ 目印と記録
fn ns(at: &std::time::SystemTime) -> i128 {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}
fn mtime(stamp: &Stamp) -> f64 {
    stamp[0].as_ref().map_or(0.0, |(_, at)| ns(at) as f64 / 1e9)
}
/// 目印を記録に書く形(Python の版が書いた記録とも比べられる)
fn stamp_text(stamp: &Option<Stamp>) -> String {
    let Some(parts) = stamp else { return String::new() };
    let parts: Vec<String> = parts.iter().map(|p| p.as_ref().map_or("null".into(), |(n, at)| format!("[{n},{}]", ns(at)))).collect();
    format!("[{}]", parts.join(","))
}
fn second_note(table: &str) -> String {
    format!("{table}(2つ目)")
}
fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}
fn rows_of(conn: &Connection, sql: &str, param: &str) -> Done<Vec<Row>> {
    select(conn, sql, &[param.into()], &utf8).map_err(|e| error_text(&e))
}
fn one_text(conn: &Connection, sql: &str, param: &str) -> Option<String> {
    rows_of(conn, sql, param).ok()?.first().map(|r| r.0[0].1.text_or_empty())
}

/// 前に取り込んだあと変わったか(開かずに、大きさと更新時刻だけ)。分からなければ「要る」、届かなければ「要らない」
fn needs_import(conn: &Connection, path: &Path) -> Done<bool> {
    let stamp = file_stamp(path);
    if stamp.is_none() {
        return Ok(false);
    }
    let rows = rows_of(conn, "SELECT 目印 FROM 取り込み記録 WHERE ファイル = ?", &path.display().to_string())?;
    Ok(rows.first().is_none_or(|r| r.get("目印").text_or_empty() != stamp_text(&stamp)))
}

fn note_imported(conn: &Connection, table: &str, path: &Path, n: i64, stamp: &Option<Stamp>, created_at: &str) -> Done<()> {
    // 読む前に届いていなかったら、いまの目印
    let stamp = stamp.clone().or_else(|| file_stamp(path));
    run(conn, "INSERT INTO 取り込み記録 (テーブル, ファイル, 更新時刻, 取り込み日時, 元作成日時, 件数, 目印) VALUES (?, ?, ?, ?, ?, ?, ?) \
               ON CONFLICT(テーブル) DO UPDATE SET ファイル=excluded.ファイル, 更新時刻=excluded.更新時刻, \
               取り込み日時=excluded.取り込み日時, 元作成日時=excluded.元作成日時, 件数=excluded.件数, 目印=excluded.目印",
        &[table.into(), path.display().to_string().into(), stamp.as_ref().map_or(0.0, mtime).into(), now_db_string().into(),
          created_at.into(), n.into(), stamp_text(&stamp).into()]).map_err(|e| error_text(&e))?;
    Ok(())
}

/// 実績のファイル(1つか2つ)の場所と目印。届かないものがあれば目印は空
fn results_mark(paths: &[&PathBuf]) -> (String, String) {
    let place: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    let marks: Option<Vec<String>> = paths.iter().map(|p| file_stamp(p).map(|s| stamp_text(&Some(s)))).collect();
    (place.join(" | "), marks.map_or(String::new(), |m| m.join(" | ")))
}
fn results_changed(conn: &Connection, paths: &[&PathBuf]) -> Done<bool> {
    let (place, mark) = results_mark(paths);
    if mark.is_empty() {
        return Ok(false);                                    // 届かない。前の中身のまま
    }
    let rows = rows_of(conn, "SELECT ファイル, 目印 FROM 取り込み記録 WHERE テーブル = ?", RESULTS_NOTE)?;
    Ok(rows.first().is_none_or(|r| r.get("ファイル").py_str() != place || r.get("目印").text_or_empty() != mark))
}

/// (手元の表, 記録の名前, 場所, 目印)
pub type Mark = (String, String, PathBuf, Option<Stamp>);

/// 取り込み元の目印。共有を見るので、呼び手が待つ時間を区切る
pub fn source_marks(src: &Sources) -> Vec<Mark> {
    let second = src.find_second();
    let mut out = Vec::new();
    for (table, path) in src.find() {
        let extra = of(&second, &table).filter(|e| **e != path).cloned();
        let stamp = file_stamp(&path);
        out.push((table.clone(), table.clone(), path, stamp));
        if let Some(extra) = extra {
            let stamp = file_stamp(&extra);
            out.push((table.clone(), second_note(&table), extra, stamp));
        }
    }
    out
}

/// 前に取り込んだあと、元が変わった表。一度も取り込んでいない表・いま届かない表は入れない
pub fn newer_sources(conn: &Connection, marks: &[Mark]) -> Done<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for (table, name, path, stamp) in marks {
        if stamp.is_none() || out.contains(table) {
            continue;
        }
        let rows = rows_of(conn, "SELECT ファイル, 目印 FROM 取り込み記録 WHERE テーブル = ?", name)?;
        if rows.first().is_some_and(|r| r.get("ファイル").py_str() != path.display().to_string()
                                        || r.get("目印").text_or_empty() != stamp_text(stamp)) {
            out.push(table.clone());
        }
    }
    Ok(out)
}

/// 取り込み元それぞれの鮮度(画面に出す)。`found` が None なら、いま元が届くかは見ていない
pub fn stamps(conn: &Connection, src: &Sources, found: Option<&Found>) -> Done<Vec<J>> {
    src.files().map(|(table, filename)| {
        // 場所ではなく表の名前で引く(届かない端末で「未取込」と出さない)
        let rows = rows_of(conn, "SELECT 取り込み日時, 元作成日時, 件数 FROM 取り込み記録 WHERE テーブル = ?", table)?;
        let text = |k: &str| rows.first().map_or(String::new(), |r| r.get(k).py_str());
        let (created, imported) = (text("元作成日時"), text("取り込み日時"));
        let count = rows.first().map_or(0, |r| if let Value::Int(n) = r.get("件数") { *n } else { 0 });
        let as_of = if imported.is_empty() { "未取込" } else if created.is_empty() { &imported } else { &created };
        let c: Vec<char> = as_of.chars().collect();
        // 年は落とさない(去年の台帳が今朝のものに見える)
        let short = if c.len() >= 16 && c[4] == '-' && matches!(c[10], 'T' | ' ') {
            format!("{} {}", c[..10].iter().collect::<String>(), c[11..16].iter().collect::<String>())
        } else {
            as_of.to_string()
        };
        Ok(json!({"table": table, "filename": filename, "found": found.map(|f| of(f, table).is_some()), "created_at": created,
                  "imported_at": imported, "count": count, "imported": !imported.is_empty(), "as_of": as_of, "as_of_short": short}))
    }).collect()
}

/// 仕掛台帳が取り込まれているか
pub fn has_lot_data(conn: &Connection) -> Done<bool> {
    conn.query_row("SELECT COUNT(*) FROM 仕掛ロット", [], |r| r.get::<_, i64>(0)).map(|n| n > 0).map_err(|e| error_text(&e))
}
