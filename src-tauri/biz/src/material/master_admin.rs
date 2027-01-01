//! マスタ管理(元: `master_admin.py`・`presenters/master.py`)。
//!
//! 直すのは**共有フォルダの梱包資材マスタ**。手元は総入れ替えの写しなので、書いたあとその表を取り込み直す。
//! 見るのはいつでも、直すのはパスワードを通してから

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{json, Map, Value as J};

use super::admin_session::Session;
use super::checklist::row_json;
use super::data_sync::{master_tables, shown, Sync, TableResult};
use super::import_specs::{master_spec, Spec};
use super::special_rules::program_rule_notes;
use super::{must, outer_condition};
use crate::log;
use crate::master_browse::{ROW_KEY, ROW_LIMIT};
use crate::pyjson::py_str;
use crate::pynum::{int_str, py_float, strip, trunc, Value};
use crate::source_db::{self, quote_identifier, SourceConnection};
use crate::sql_sort::order_terms;
use crate::sqlite_toolkit::{now_db_string, select, utf8, Row};

const NAME: &str = "coil_tool.master_admin";
/// 空欄なら今の日時を入れる列
const STAMPS: [&str; 2] = ["更新日時", "登録日時"];

/// 直せる表(札・説明)。並びは触る頻度の順
const MANAGED: [(&str, &str, &str); 4] = [
    ("包装仕様", "包", "パレット種類・リプラ・梱包単位・高さの指定。判定の入口"),
    ("パレット", "パ", "種類ごとの適合範囲(巾・丈の上下限)と記号・Ｗ"),
    ("リプラサイズ", "リ", "在庫にあるリプラの定尺"),
    (outer_condition::TABLE, "外", "包装仕様Noごとに、外径でパレット種類を決める条件(順番の小さい順に、最初に当たった行。\
                                   外径_以上・外径_以下 の空は「決めていない」)。表があればマスタが優先です"),
];
fn managed(table: &str) -> bool {
    MANAGED.iter().any(|m| m.0 == table)
}
/// このツールが共有に作ってよい表。上流の表は作らない(無い事情が「0件」に化ける)
fn can_create(table: &str) -> bool {
    table == outer_condition::TABLE
}

/// 直せない表の理由。直せる表なら空
fn view_only_why(table: &str) -> &'static str {
    match table {
        t if managed(t) => "",
        "PalletMaster" | "BoardMaster" | "CornerboardMaster" | "梱包保護材" | "松板角材" => "板側の表です。梱包資材総合ツールのマスタ管理から直します。",
        "PalletPatterns" => "実績から貯まる表です。梱包資材総合ツールが書きます。",
        "資材パレット注文管理" | "パレット入出庫履歴" => "梱包資材総合ツールが書き戻す表です。",
        "Form状態管理" => "上流の設備が書く表です。",
        "アクセス権限" => "梱包資材総合ツールの権限表です。このツールは読みません。",
        "班員名簿" => "日報ツールが持つ名簿です。人の出入りはそちらで直します(ここで直すと、日報と食い違います)。",
        _ => "このツールが直す表ではありません。中身の確認だけできます。",
    }
}

/// 断り。種類は画面が見る(文言から推し量らない)
#[derive(Debug)]
pub struct No {
    pub reason: &'static str,
    pub message: String,
}
impl No {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self { reason, message: message.into() }
    }
    pub fn status(&self) -> u16 {
        match self.reason {
            "bad_value" => 400,
            "not_allowed" => 403,
            "no_row" | "already_exists" => 409,
            _ => 422,
        }
    }
}
const GONE: &str = "その行はもうありません。一覧を出し直してください。";

/// 直せる列。**取り込み元の名前で指す**(手元では寄せていることがある)
struct Column {
    name: &'static str,
    local: &'static str,
    kind: &'static str,
    required: bool,
    stamp: bool,
    note: String,
}
fn kind_label(kind: &str) -> &'static str {
    match kind {
        "int" => "整数",
        "real" => "小数",
        _ => "文字",
    }
}

/// 列の型と必須は手元の表から、扱う列は取り込みの決まりから
fn columns(conn: &Connection, table: &str, present: &[String]) -> Vec<Column> {
    let Some(spec) = master_spec(table) else { return vec![] };
    let info = |conn: &Connection| select(conn, &format!("PRAGMA table_info({})", quote_identifier(table)), &[], &utf8).unwrap_or_default();
    let mut found = info(conn);
    if found.is_empty() && table == outer_condition::TABLE {
        // 手元にまだ表が無い。型は表の決まりから引く
        let blank = must(Connection::open_in_memory());
        must(outer_condition::ensure_local(&blank));
        found = info(&blank);
    }
    spec.columns.iter().filter_map(|&(local, name, _)| {
        let row = found.iter().find(|r| r.get("name").py_str() == local)?;
        if !present.iter().any(|p| p == name) {
            return None;
        }
        let declared = row.get("type").py_str().to_uppercase();
        let kind = match () {
            _ if declared.contains("INT") => "int",
            _ if ["REAL", "FLOA", "DOUB"].iter().any(|k| declared.contains(k)) => "real",
            _ => "text",
        };
        let (key, stamp) = (spec.required.contains(&local), STAMPS.contains(&local));
        let bare = *row.get("notnull") != Value::Int(0) && *row.get("dflt_value") == Value::Null;
        let mut note = match () {
            _ if stamp => "空欄なら今の日時が入ります".to_string(),
            _ if key => "この列が空の行は、取り込みのときに捨てられます".into(),
            _ => String::new(),
        };
        if name != local {
            note = format!("{note}{}手元では「{local}」", if note.is_empty() { "" } else { " / " });
        }
        Some(Column { name, local, kind, required: !stamp && (key || bare), stamp, note })
    }).collect()
}

/// 表はあるのに、読む列が1つも無い(空の窓を出すだけでは分からない)。そうでなければ空
fn mismatch_why(table: &str, present: &[String]) -> String {
    let expected: Vec<&str> = master_spec(table).map_or(vec![], |s: &Spec| s.columns.iter().map(|c| c.1).collect());
    if expected.is_empty() || expected.iter().any(|e| present.iter().any(|p| p == e)) {
        return String::new();
    }
    let have = if present.is_empty() { "(列が無い)".into() } else { present.join(", ") };
    format!("{table} は取り込み元にありますが、列名が想定と違うため1つも打ち込めません。このツールが読む列名は {} です。\
             取り込み元の実際の列名({have})と見比べて、列名を合わせてください。", expected.join(" / "))
}

fn source_columns(path: &Path, table: &str) -> Vec<String> {
    source_db::table_columns(path, table).unwrap_or_default()
}

/// 画面からの頼み
#[derive(Debug, Default)]
pub struct Ask {
    pub table: String,
    pub query: String,
    pub sort: String,
    pub sort_dir: String,
}

pub struct Admin<'a> {
    pub sync: &'a Sync,
    pub session: &'a Session,
    pub conn: &'a Connection,
    /// 認証の状態(画面に渡す形)
    pub auth: &'a dyn Fn() -> J,
}

impl Admin<'_> {
    fn dir(&self) -> PathBuf {
        self.sync.cfg.places().master_dir
    }
    fn found(&self) -> Option<PathBuf> {
        self.sync.cfg.places().find_master(&self.sync.cfg.known.master_db)
    }
    fn label(&self) -> String {
        format!("梱包資材マスタ({})", self.sync.cfg.known.master_db)
    }
    fn not_found(&self) -> String {
        format!("{}が見つかりません。{} を確かめてください。", self.label(), self.dir().display())
    }

    /// 取り込み元にその表が無いことの意味と、次にできること
    fn missing_why(&self, table: &str) -> String {
        if can_create(table) {
            return format!("{table} はまだありません。取り込みのときに自動で作りますが、共有の梱包資材マスタに\
                書けなくて(読み取り専用・ほかの人が使用中など)まだ作れていません。いまは 1C1103(ｲｽﾞﾐﾒﾀﾙ)の\
                パレット種類をプログラムの規則(外径 800 未満は全面、800〜990 は強度UP)で決めています。\
                次の取り込みでまた作ります。「表を作る」を押してもここで作れます(パスワードが要ります)。\
                作ったあとはマスタ(この表)が優先です。");
        }
        format!("{table} が取り込み元にありません。{}の置き場所({})と、ファイルの中身を確かめてください。\
                 このツールは取り込み元に表を作りません ── 無いのは資材課側の事情なので、空の表を作るとその事情が\
                 「0件」に化けてしまいます。", self.label(), self.dir().display())
    }

    fn may_edit(&self, open: bool) -> &'static str {
        if open {
            return "";
        }
        "マスタを直すにはパスワードが要ります。設定のいちばん上でパスワードを入れてください。(見るだけならそのままできます)"
    }

    // -------------------------------------------------------------- 見る
    /// 取り込み元にある表ぜんぶ。直せないもの・無いものも理由を付けて出す
    fn tables(&self, path: Option<&Path>) -> Vec<J> {
        let counts = path.and_then(|p| source_db::table_counts(p).ok()).unwrap_or_default();
        if counts.is_empty() {
            return vec![];
        }
        let info = |table: &str, mark: &str, note: &str, rows: i64, editable: bool, why: String, missing: bool| {
            json!({"table": table, "label": table, "mark": mark, "note": note, "rows": rows, "editable": editable, "why": why,
                   "missing": missing, "creatable": missing && can_create(table)})
        };
        let mut out: Vec<J> = MANAGED.iter().map(|(table, mark, note)| match counts.iter().find(|c| c.0 == *table) {
            Some((_, rows)) => info(table, mark, note, *rows, true, String::new(), false),
            None => info(table, mark, note, 0, false, self.missing_why(table), true),
        }).collect();
        let mut others: Vec<_> = counts.iter().filter(|c| !managed(&c.0)).collect();
        others.sort();
        out.extend(others.iter().map(|(t, rows)| info(t, "他", "", *rows, false, view_only_why(t).into(), false)));
        out
    }

    /// 表の中身。手元ではなく取り込み元から直に読む(直ったかをここで確かめられるように)
    fn page(&self, path: Option<&Path>, table: &str, ask: &Ask) -> (Vec<String>, Map<String, J>) {
        let edit = managed(table);
        let base = json!({
            "table": table, "label": table, "rules": {}, "creatable": false, "columns": [], "rows": [], "total": 0, "shown": 0,
            "editable": edit, "why": view_only_why(table), "note": "", "error": "", "missing": false, "row_key": ROW_KEY,
            "sort": "", "sort_dir": "asc",
        });
        let mut view = base.as_object().cloned().unwrap_or_default();
        let mut set = |k: &str, v: J| view.insert(k.into(), v);
        let Some(path) = path else {
            set("error", self.not_found().into());
            return (vec![], view);
        };
        let names = source_columns(path, table);
        if names.is_empty() {
            if edit {
                set("missing", true.into());
                set("editable", false.into());
                set("creatable", can_create(table).into());
                set("why", self.missing_why(table).into());
            } else {
                set("error", format!("{table} は取り込み元にありません。").into());
            }
            return (names, view);
        }
        set("columns", json!(names));
        let (mut filter, mut params) = (String::new(), vec![]);
        let text = strip(&ask.query);
        if !text.is_empty() {
            let conds: Vec<String> = names.iter().map(|n| format!("CAST({} AS TEXT) LIKE ?", quote_identifier(n))).collect();
            filter = format!(" WHERE ({})", conds.join(" OR "));
            params = vec![Value::from(format!("%{text}%")); names.len()];
        }
        // もう無い列を指した並び替えは、断らずに既定へ戻す
        let mut order = "ORDER BY rowid ASC".to_string();
        let down = ask.sort_dir == "desc";
        if names.contains(&ask.sort) {
            order = format!("ORDER BY {}, rowid ASC", order_terms(&quote_identifier(&ask.sort), if down { "DESC" } else { "ASC" }));
            set("sort", ask.sort.clone().into());
        }
        set("sort_dir", if down { "desc" } else { "asc" }.into());
        let quoted = quote_identifier(table);
        let total = source_db::read_query(path, &format!("SELECT COUNT(*) AS n FROM {quoted}{filter}"), &params)
            .map(|rows| rows.first().map_or(0, |r| if let Value::Int(n) = r.get("n") { *n } else { 0 }));
        let rows = total.and_then(|n| {
            set("total", n.into());
            params.push((ROW_LIMIT as i64).into());
            source_db::read_query(path, &format!("SELECT rowid AS \"{ROW_KEY}\", * FROM {quoted}{filter} {order} LIMIT ?"), &params).map(|r| (n, r))
        });
        match rows {
            Err(why) => {
                set("error", why.into());
            }
            Ok((total, rows)) => {
                set("rules", self.rules(table, &rows));
                set("shown", rows.len().into());
                set("rows", rows.iter().map(row_json).collect());
                let hidden = total - rows.len() as i64;
                if hidden > 0 {
                    set("note", format!("{total}件のうち {}件を出しています(ほか {hidden}件)。絞り込むと目当ての行が出ます。", rows.len()).into());
                }
            }
        }
        (names, view)
    }

    /// プログラムの規則が優先される行の札(マスタを直しても効かないので、直す前に分かるように)
    fn rules(&self, table: &str, rows: &[Row]) -> J {
        if table != "包装仕様" {
            return json!({});
        }
        let outer = outer_condition::present(self.conn);
        let of = |r: &Row, k: &str| r.get(k).text_or_empty();
        rows.iter().filter_map(|r| {
            let no: String = strip(&of(r, "包装仕様NO")).chars().take(6).collect();
            let notes = program_rule_notes(&no, &of(r, "サイズ"), outer);
            (!notes.is_empty()).then(|| (r.get(ROW_KEY).py_str(), J::from(super::special_rules::rule_tag(&notes.join("・")))))
        }).collect::<Map<_, _>>().into()
    }

    /// 最初の描画ぶん。**共有フォルダには触らない**
    pub fn frame(&self) -> J {
        let why = self.may_edit(self.session.remains().is_some());
        json!({
            "can_edit": why.is_empty(), "edit_why": why, "source_dir": shown(&self.dir()), "auth": (self.auth)(),
            "loaded": false, "source": "", "tables": [], "table": "", "query": "", "columns": [], "page": null,
            "row_key": ROW_KEY, "message": "", "sync_note": "",
        })
    }

    /// 画面を開いたとき・直したあとに返す、まるごとの状態
    pub fn browse(&self, ask: &Ask, message: &str) -> J {
        let mut view = self.frame();
        view["message"] = message.into();
        view["sync_note"] = self.sync_note().into();
        let found = self.found();
        let tables = self.tables(found.as_deref());
        let names: Vec<&str> = tables.iter().filter_map(|t| t["table"].as_str()).collect();
        // 指定が無い・取り込み元に無いときは先頭
        let table = names.iter().find(|n| !ask.table.is_empty() && **n == ask.table).or(names.first()).map_or(String::new(), |n| n.to_string());
        let (present, mut page) = self.page(found.as_deref().filter(|_| !table.is_empty()), &table, ask);
        let cols = if table.is_empty() { vec![] } else { columns(self.conn, &table, &present) };
        if cols.is_empty() && !table.is_empty() && page["missing"] == false && page["error"] == "" && page["editable"] == true {
            let why = mismatch_why(&table, &present);
            if !why.is_empty() {
                page.insert("why".into(), why.into());
            }
        }
        view["loaded"] = true.into();
        view["source"] = found.as_deref().map_or(String::new(), shown).into();
        view["tables"] = tables.into();
        view["table"] = table.into();
        view["query"] = ask.query.clone().into();
        view["columns"] = cols.iter().map(|c| json!({"name": c.name, "local": c.local, "kind": c.kind, "required": c.required, "note": c.note,
                                                     "kind_label": kind_label(c.kind)})).collect();
        view["page"] = page.into();
        view
    }

    /// 共有を直に見る画面なので、手元が追いついていないと「画面は新しいのに計算は古い」になる。変わっていれば取り込み直す
    fn sync_note(&self) -> String {
        let Ok(fresh) = catch_unwind(AssertUnwindSafe(|| self.sync.freshness(self.conn))) else { return String::new() };
        if fresh.importing {
            return "取り込み中です。終わるまで、計算は前の写しで動きます。".into();
        }
        if !fresh.check.master.is_empty() {
            return "共有のマスタに、手元へまだ取り込んでいない変更があります(計算は手元の写しで動きます)。上の「いま取り込む」を押してください。".into();
        }
        let done: Vec<&str> = fresh.refreshed.iter().map(String::as_str).filter(|t| master_tables().any(|m| m == *t)).collect();
        if done.is_empty() {
            return String::new();
        }
        format!("共有のマスタが変わっていたので、手元へ取り込み直しました({})。資材計算をやり直すと新しい値になります。", done.join("・"))
    }

    // -------------------------------------------------------------- 直す
    /// 書く前の関門。順は **許されるか → 表 → 届くか → 表が本当にあるか**
    fn ready(&self, table: &str) -> Result<(PathBuf, Vec<String>), No> {
        self.allowed()?;
        if !managed(table) {
            return Err(No::new("not_editable", view_only_why(table)));
        }
        let path = self.found().ok_or_else(|| No::new("no_source", self.not_found()))?;
        let present = source_columns(&path, table);
        let why = if present.is_empty() { self.missing_why(table) } else { mismatch_why(table, &present) };
        if why.is_empty() { Ok((path, present)) } else { Err(No::new("not_creatable", why)) }
    }
    fn allowed(&self) -> Result<(), No> {
        let why = self.may_edit(self.session.is_open());
        if why.is_empty() { Ok(()) } else { Err(No::new("not_allowed", why)) }
    }

    /// 画面の値を取り込み元の形に。`filling` は新しい行(送られてこなかった必須の列も見る)
    fn clean(&self, table: &str, values: &Map<String, J>, filling: bool, present: &[String]) -> Result<Vec<(&'static str, Value)>, No> {
        let bad = |c: &Column, why: &str| No::new("bad_value", format!("「{}」は{why}", c.name));
        let mut out = vec![];
        for c in columns(self.conn, table, present) {
            let given = values.get(c.name);
            if given.is_none() && !filling {
                continue;
            }
            let raw = given.map_or(String::new(), py_str);
            let raw = strip(&raw);
            let number = || py_float(raw).ok_or_else(|| bad(&c, &format!("{}で入れてください。", kind_label(c.kind))));
            out.push((c.name, match c.kind {
                _ if raw.is_empty() && c.stamp => now_db_string().into(),
                _ if raw.is_empty() && c.required => return Err(bad(&c, "空にできません。")),
                _ if raw.is_empty() => Value::Null,
                "int" => {
                    let n = number()?;
                    if n.is_nan() {
                        return Err(bad(&c, "整数で入れてください。"));
                    }
                    Value::Int(must(must(trunc(n).and_then(int_str)).parse::<i64>()))
                }
                "real" => number()?.into(),
                _ => raw.into(),
            }));
        }
        Ok(out)
    }

    /// 1つの書き込み。`work` は影響のあった行数を返す
    fn write(&self, table: &str, path: &Path, work: impl FnOnce(&SourceConnection) -> Result<i64, String>) -> Result<i64, No> {
        SourceConnection::open(path).and_then(|src| work(&src)).map_err(|why| self.write_failed(table, why))
    }
    fn write_failed(&self, table: &str, why: String) -> No {
        log::warn(NAME, &format!("{table} へ書けませんでした: {why}"));
        No::new("write_failed", format!("取り込み元へ書けませんでした: {why}"))
    }

    pub fn save(&self, table: &str, key: Value, values: &Map<String, J>) -> Result<String, No> {
        let (path, present) = self.ready(table)?;
        let clean = self.clean(table, values, false, &present)?;
        if clean.is_empty() {
            return Err(No::new("bad_value", "変える値がありません。"));
        }
        if self.write(table, &path, |src| src.update(table, &clean, &[("rowid", key.clone())]))? == 0 {
            return Err(No::new("no_row", GONE));
        }
        log::info(NAME, &format!("マスタを直しました: {table} rowid={} {}", key.py_str(), names(&clean)));
        Ok(format!("{table}の1行を直しました{}", self.follow(&path, table)))
    }

    pub fn add(&self, table: &str, values: &Map<String, J>) -> Result<String, No> {
        let (path, present) = self.ready(table)?;
        let clean = self.clean(table, values, true, &present)?;
        if clean.is_empty() {
            return Err(No::new("bad_value", "入れる値がありません。"));
        }
        self.write(table, &path, |src| src.insert(table, &clean))?;
        log::info(NAME, &format!("マスタに足しました: {table} {}", names(&clean)));
        Ok(format!("{table}に1行足しました{}", self.follow(&path, table)))
    }

    pub fn delete(&self, table: &str, key: Value) -> Result<String, No> {
        let (path, _) = self.ready(table)?;
        if self.write(table, &path, |src| src.delete(table, &[("rowid", key.clone())]))? == 0 {
            return Err(No::new("no_row", GONE));
        }
        log::info(NAME, &format!("マスタから消しました: {table} rowid={}", key.py_str()));
        Ok(format!("{table}の1行を消しました{}", self.follow(&path, table)))
    }

    /// このツールが足した表を共有に作る。空では作らない(いまの規則と同じ結果になる行を入れる)
    pub fn create(&self, table: &str) -> Result<String, No> {
        self.allowed()?;
        if !can_create(table) {
            return Err(No::new("not_editable", format!("{table} はこのツールが作る表ではありません。")));
        }
        let path = self.found().ok_or_else(|| No::new("no_source", self.not_found()))?;
        let made = source_columns(&path, table).is_empty()
            && outer_condition::create_in_source(&path).map_err(|why| self.write_failed(table, why))?;
        if !made {
            return Err(No::new("already_exists", format!("{table} は取り込み元にもうあります。一覧を出し直してください。")));
        }
        let n = outer_condition::SEEDS;
        log::info(NAME, &format!("取り込み元に表を作りました: {table} ({n} 行)"));
        Ok(format!("{table}を作り、いまの規則と同じ {n}行を入れました。これからはマスタ(この表)が優先です{}", self.follow(&path, table)))
    }

    /// 書いた表だけ取り込み直し、手元を追いつかせる(飛ばすと「直したのに効かない」)
    fn follow(&self, path: &Path, table: &str) -> String {
        let Ok(got) = catch_unwind(AssertUnwindSafe(|| self.sync.reimport_master(self.conn, table, Some(path)))) else {
            return "。ただし手元に取り込めなかったので「いま取り込む」を押してください".into();
        };
        let TableResult { ok, rows, error, filled, duplicates, .. } = got;
        if !ok {
            return format!("。ただし手元に取り込めませんでした: {error}");
        }
        // 同じファイルのほかの表も(ファイルの目印が変わるため)。落ちても、直した表は入っている
        let _ = catch_unwind(AssertUnwindSafe(|| self.sync.catch_up_master(self.conn, path, table)));
        let mut notes = vec![format!("手元も{rows}件に更新しました")];
        if !filled.is_empty() {
            notes.push(format!("なお取り込み元に無い列がありました({})", filled.join(", ")));
        }
        if !duplicates.is_empty() {
            notes.push(format!("同じ番号の行が2つ以上あったので先の行を使いました({})", duplicates[..duplicates.len().min(5)].join(", ")));
        }
        notes.push("資材計算をやり直すと新しい値になります".into());
        format!("。{}。", notes.join("、"))
    }
}

/// ログに出す、書いた列の名前
fn names(values: &[(&str, Value)]) -> String {
    let mut all: Vec<&str> = values.iter().map(|v| v.0).collect();
    all.sort_unstable();
    format!("[{}]", all.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", "))
}
