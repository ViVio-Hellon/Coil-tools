//! 発注票と発注履歴(元: `order_sheet_service.py`・`order_history.py`)。
//!
//! ```text
//! チェックリスト ─ expand(1セルの2つを2件に)─▶ 明細 ─ aggregate(角サイズ + 長さ)─▶ 角サイズごとに1枚
//! ```

use chrono::{Local, NaiveDate, NaiveDateTime};
use rusqlite::Connection;

use super::checklist::{all_or_nothing, load_all, today_label};
use super::models::{blank, text};
use crate::log;
use crate::pena::to_value;
use crate::pynum::{strip, trunc, Num};
use crate::sqlite_toolkit::{fetch_all, now_db_string, run, Retry, Row};
use crate::user_settings::UserSettings;
use crate::vba::{num_text, val, val_str};

/// 原紙の定尺(マスタの「リプラサイズ」が空のときだけ使う)
const DEFAULT_LENGTHS: [f64; 8] = [700.0, 800.0, 900.0, 950.0, 1000.0, 1050.0, 1100.0, 1150.0];
/// 定尺に無い長さを書き足せる行数
const EXTRA_ROWS: usize = 4;
const MAX_SIZES: usize = 3;
const KINDS: [&str; 2] = ["リプラ", "LVS"];
/// 長さを持たない角サイズ
const NO_LENGTH: &str = "80×80";
const WARN_DAYS: i64 = 14;

pub const REASON_EMPTY: &str = "nothing_to_order";
pub const REASON_TOO_MANY: &str = "too_many_extra_lengths";

/// いま使う定尺(小さい順): マスタ → 設定 → 原紙
fn stock_lengths(conn: &Connection, own: &UserSettings) -> Vec<f64> {
    let tidy = |mut all: Vec<f64>| {
        all.retain(|n| *n > 0.0);
        all.sort_by(f64::total_cmp);
        all.dedup();
        all
    };
    let rows = fetch_all(conn, "SELECT リプラ長さ FROM リプラサイズ", &[], "order_stock_lengths", Retry::default()).unwrap_or_default();
    let found = tidy(rows.iter().map(|r| val(r.get("リプラ長さ"))).collect());
    if !found.is_empty() {
        return found;
    }
    match own.load().get("stock_lengths").and_then(|v| v.as_array()) {
        Some(list) if !list.is_empty() => tidy(list.iter().map(|v| val(&to_value(v))).collect()),
        _ => DEFAULT_LENGTHS.to_vec(),
    }
}

/// 明細1件
#[derive(Debug, Clone, Default)]
struct Detail {
    lot: String,
    kind: String,
    size: String,
    length: String,
    count: String,
}

/// 改行で入っている2つを2件に戻す。改行が無ければ1件のまま
fn expand(rows: &[Row]) -> Vec<Detail> {
    let mut out = vec![];
    for row in rows {
        let of = |k: &str| row.get(k).text_or_empty();
        let kind = of("コイル間");
        if !KINDS.contains(&kind.as_str()) {
            continue;
        }
        let (lengths, counts) = (of("リプラ長さ"), of("リプラ本数"));
        let (lengths, counts): (Vec<&str>, Vec<&str>) = (lengths.split('\n').collect(), counts.split('\n').collect());
        let part = |length: &str, count: &str| Detail {
            lot: of("LotNo"), kind: kind.clone(), size: of("リプラサイズ"), length: strip(length).into(), count: strip(count).into(),
        };
        out.push(part(lengths[0], counts[0]));
        if lengths.len() > 1 || counts.len() > 1 {
            let last = |all: &[&str]| if all.len() > 1 { all[all.len() - 1].to_string() } else { String::new() };
            out.push(part(&last(&lengths), &last(&counts)));
        }
    }
    out
}

struct Sum {
    size: String,
    length: String,
    count: i64,
    lots: Vec<String>,
}

/// 同じ角サイズ・同じ長さを1件にまとめる(ロットは出てきた順・重なりなし)
fn aggregate(details: &[&Detail], kind: &str) -> Num<Vec<Sum>> {
    let mut out: Vec<Sum> = vec![];
    for d in details.iter().filter(|d| d.kind == kind && !(d.length.is_empty() && d.count.is_empty())) {
        let i = out.iter().position(|s| s.size == d.size && s.length == d.length).unwrap_or_else(|| {
            out.push(Sum { size: d.size.clone(), length: d.length.clone(), count: 0, lots: vec![] });
            out.len() - 1
        });
        out[i].count += trunc(val_str(&d.count))? as i64;
        if !d.lot.is_empty() && !out[i].lots.contains(&d.lot) {
            out[i].lots.push(d.lot.clone());
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct SheetRow {
    pub length: String,
    pub lots: String,
    pub count: String,
}
/// 発注票1枚
#[derive(Debug, Clone, Default)]
pub struct Sheet {
    pub kind: String,
    pub size: String,
    pub day: String,
    pub worker: String,
    pub rows: Vec<SheetRow>,
    /// 「LOTで分ける」で作ったときの、その票のロット
    pub lot: String,
}

/// 角サイズ1つぶんの票。書き足した長さも返す(多すぎれば票は None)
fn sheet_of(entries: &[Sum], size: &str, lengths: &[f64]) -> (Option<Vec<SheetRow>>, Vec<String>) {
    let total = lengths.len() + EXTRA_ROWS;
    if size == NO_LENGTH {
        return (Some(vec![SheetRow::default(); total]), vec![]);
    }
    let mine: Vec<&Sum> = entries.iter().filter(|e| e.size == size && !e.length.is_empty()).collect();
    let mut extra: Vec<String> = vec![];
    for e in &mine {
        if !lengths.contains(&val_str(&e.length)) && !extra.contains(&e.length) {
            extra.push(e.length.clone());
        }
    }
    if extra.len() > EXTRA_ROWS {
        return (None, extra);
    }
    let mut slots: Vec<String> = lengths.iter().map(|n| num_text(*n)).chain(extra.iter().cloned()).collect();
    slots.resize(total, String::new());
    let rows = slots.into_iter().map(|length| {
        let hit = mine.iter().rev().find(|e| !length.is_empty() && val_str(&e.length) == val_str(&length));
        SheetRow {
            // 0 本は空欄にする
            count: hit.filter(|e| e.count != 0).map_or(String::new(), |e| e.count.to_string()),
            lots: hit.map_or(String::new(), |e| e.lots.join(" ")),
            length,
        }
    }).collect();
    (Some(rows), extra)
}

/// 最近、同じロットで出ていた1件
#[derive(Debug, Clone)]
pub struct Duplicate {
    pub lot: String,
    pub day: String,
    pub worker: String,
    pub size: String,
    pub count: String,
    pub days: i64,
}
impl Duplicate {
    pub fn when(&self) -> String {
        if self.days == 0 { "本日".into() } else { format!("{}日前", self.days) }
    }
    pub fn message(&self) -> String {
        format!("ロット「{}」は {}({})に発注済みです。\n担当者　： {}\n登録内容： {} / {}本", self.lot, self.when(), self.day, self.worker, self.size, self.count)
    }
}

fn day_of(text: &str) -> Option<NaiveDate> {
    let text = strip(text);
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").map(|t| t.date()).ok()
        .or_else(|| ["%Y-%m-%d", "%Y/%m/%d"].iter().find_map(|f| NaiveDate::parse_from_str(text, f).ok()))
}

/// 2週間以内に同じロットを出していないか(ロットごとに、いちばん新しい1件)。**読めなければ Err**(重なり無しとは言わない)
fn duplicates(conn: &Connection, sheets: &[Sheet]) -> Result<Vec<Duplicate>, String> {
    let today = Local::now().date_naive();
    let (mut found, mut seen): (Vec<Duplicate>, Vec<String>) = Default::default();
    let lots = sheets.iter().flat_map(|s| &s.rows).flat_map(|r| r.lots.split([' ', '\u{3000}'])).filter(|p| !p.is_empty());
    for part in lots {
        if seen.iter().any(|s| s == part) {
            continue;
        }
        seen.push(part.into());
        let sql = "SELECT * FROM 発注履歴 WHERE LotNo LIKE ? ORDER BY 登録日時 DESC, id DESC";
        let rows = fetch_all(conn, sql, &[format!("%{part}%").into()], "find_duplicates", Retry::default())
            .ok_or_else(|| format!("発注履歴を読めません(LotNo {part})"))?;
        found.extend(rows.iter().find_map(|row| {
            let of = |k: &str| row.get(k).py_str();
            let days = (today - day_of(&of("登録日時"))?).num_days();
            (0..=WARN_DAYS).contains(&days).then(|| Duplicate {
                lot: part.into(), day: of("処理日"), worker: of("担当者"), size: of("サイズ"), count: of("数量"), days,
            })
        }));
    }
    Ok(found)
}

#[derive(Debug, Default)]
pub struct Built {
    pub sheets: Vec<Sheet>,
    pub duplicates: Vec<Duplicate>,
    /// 断る理由(作れたら空)
    pub reason: &'static str,
    pub extra: Vec<String>,
    /// 履歴を読めず、重なりを確かめていない
    pub unchecked: bool,
}

/// チェックリストから発注票を起こす。履歴との重なりは知らせるだけで、止めない。
/// `by_lot` ならロットごとに票を分ける(本数はそのロットの行だけで数え直す)
pub fn build(conn: &Connection, own: &UserSettings, worker: &str, check: bool, by_lot: bool) -> Num<Built> {
    let refused = |reason, extra| Ok(Built { reason, extra, ..Built::default() });
    let details = expand(&load_all(conn));
    if details.is_empty() {
        return refused(REASON_EMPTY, vec![]);
    }
    let lengths = stock_lengths(conn, own);
    let mut lots: Vec<&str> = vec![];
    if by_lot {
        for d in details.iter().filter(|d| !(d.length.is_empty() && d.count.is_empty())) {
            if !lots.contains(&d.lot.as_str()) {
                lots.push(&d.lot);
            }
        }
    } else {
        lots.push("");
    }
    let mut out = Built::default();
    for lot in lots {
        let mine: Vec<&Detail> = details.iter().filter(|d| !by_lot || d.lot == lot).collect();
        for kind in KINDS {
            let entries = aggregate(&mine, kind)?;
            let mut sizes: Vec<&str> = vec![];
            for e in entries.iter().filter(|e| !e.size.is_empty()) {
                if !sizes.contains(&e.size.as_str()) {
                    sizes.push(&e.size);
                }
            }
            for size in sizes.into_iter().take(MAX_SIZES) {
                let (rows, extra) = sheet_of(&entries, size, &lengths);
                let Some(rows) = rows else { return refused(REASON_TOO_MANY, extra) };
                if size == NO_LENGTH || rows.iter().any(|r| !r.count.is_empty()) {
                    out.sheets.push(Sheet { kind: kind.into(), size: size.into(), day: today_label(), worker: worker.into(), rows, lot: lot.into() });
                    for n in extra {
                        if !out.extra.contains(&n) {
                            out.extra.push(n);
                        }
                    }
                }
            }
        }
    }
    if out.sheets.is_empty() {
        return refused(REASON_EMPTY, vec![]);
    }
    if check {
        match duplicates(conn, &out.sheets) {
            Ok(found) => out.duplicates = found,
            Err(why) => {
                log::warn("coil_tool.order_sheet_service", &format!("発注履歴を確かめられませんでした: {why}"));
                out.unchecked = true;
            }
        }
    }
    Ok(out)
}

/// 出した内容を履歴へ足す(ロットと数量の両方がある行だけ)。書いた件数
pub fn commit(conn: &Connection, sheets: &[Sheet], worker: &str) -> Result<usize, String> {
    let (day, stamp) = (today_label(), now_db_string());
    let rows: Vec<_> = sheets.iter().flat_map(|s| s.rows.iter().filter(|r| !blank(&r.lots) && !blank(&r.count)).map(move |r| (s, r))).collect();
    if rows.is_empty() {
        return Ok(0);
    }
    all_or_nothing(conn, || {
        for (s, r) in &rows {
            let values = [&day, worker, &s.kind, &s.size, &r.length, &r.lots, &r.count, "本", &stamp].map(text);
            run(conn, "INSERT INTO 発注履歴 (処理日, 担当者, 品名, サイズ, 長さ, LotNo, 数量, 単位, 登録日時) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)", &values)?;
        }
        Ok(())
    })?;
    log::info("coil_tool.order_history", &format!("発注履歴に {} 件追記しました", rows.len()));
    Ok(rows.len())
}

/// 画面に出す履歴(新しい順)
pub fn recent(conn: &Connection) -> Vec<Row> {
    fetch_all(conn, "SELECT * FROM 発注履歴 ORDER BY 登録日時 DESC, id DESC LIMIT ?", &[200i64.into()], "history_recent", Retry::default()).unwrap_or_default()
}
