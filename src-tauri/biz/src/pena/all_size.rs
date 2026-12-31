//! 全サイズのラベル(ペ3。元: `services/all_size.py`)。型番マスタから任意のサイズを選び、2枚の台紙に副番・検査番号・重量・型番を書く

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Map, Value as J};

use super::form::{normalize_kensa_no, validate_kensa_no, weight_number};
use super::label_layout::CellMap;
use super::material_repo::{csv_rows, stamp, Stamp};
use super::store::Store;
use super::truthy;
use crate::log;
use crate::pyjson::py_str;
use crate::pynum::strip;
use crate::sqlite_toolkit::{error_text, select};

const LOG: &str = "modules.packing_pena_label.app.services.all_size";
/// 型番マスタの表(梱包資材マスタの中)
const TABLE: &str = "型番";
const STATE: &str = "all_size_state";

/// 副番を書く行・列、見出しの行・列
pub(super) const SUB_ROWS: [[i64; 9]; 2] = [[3, 13, 23, 33, 43, 53, 63, 73, 83], [96, 106, 116, 126, 136, 146, 156, 166, 176]];
pub(super) const SUB_COLS: [i64; 2] = [7, 39];
pub(super) const HEAD_ROWS: [i64; 2] = [92, 185];
pub(super) const COL_SIZE: i64 = 2;
pub(super) const COL_KEN: i64 = 22;
pub(super) const COL_WEIGHT: i64 = 37;
const KATABAN_CELLS: [(i64, i64); 2] = [(4, 4), (97, 4)];

/// 型番マスタの1行
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    pub symbol: String,
    pub kataban: String,
    pub note: String,
}

/// 型番マスタ。読む順は DB の表「型番」→ CSV
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KatabanMaster {
    pub rows: Vec<Entry>,
    pub source: String,
    /// sqlite / csv(何も読めなければ空)
    pub kind: &'static str,
}

fn entry(get: impl Fn(&str) -> String) -> Option<Entry> {
    let of = |k: &str| strip(&get(k)).to_string();
    let name = of("サイズ名");
    (!name.is_empty()).then(|| Entry { name, symbol: of("記号"), kataban: of("型番"), note: of("備考") })
}

fn from_db(path: &str) -> Result<Vec<Entry>, String> {
    let why = |e: rusqlite::Error| error_text(&e);
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(why)?;
    conn.busy_timeout(std::time::Duration::from_secs(10)).map_err(why)?;
    let there = conn.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", [TABLE], |_| Ok(())).optional().map_err(why)?;
    if there.is_none() {
        return Ok(vec![]);
    }
    let rows = select(&conn, &format!("SELECT * FROM \"{TABLE}\" ORDER BY rowid"), &[], &|b| String::from_utf8(b.into()).ok()).map_err(why)?;
    Ok(rows.iter().filter_map(|r| entry(|k| match r.get(k) {
        crate::pynum::Value::Null => String::new(),
        v => v.py_str(),
    })).collect())
}

fn from_csv(path: &str) -> Result<Vec<Entry>, String> {
    let mut rows = csv_rows(Path::new(path))?.into_iter();
    let head = rows.next().unwrap_or_default();
    Ok(rows.filter_map(|r| entry(|k| head.iter().rposition(|h| h == k).and_then(|i| r.get(i).cloned()).unwrap_or_default())).collect())
}

impl KatabanMaster {
    /// `strict`(読み直し): DB を設定しているのに見えない・読めないときは理由(CSV へ黙って戻さない)
    pub fn load(csv: &str, db: &str, strict: bool) -> Result<Self, String> {
        let there = !db.is_empty() && Path::new(db).exists();
        if strict && !db.is_empty() && !there {
            return Err(format!("梱包資材マスタが見えません: {db}"));
        }
        if there {
            match from_db(db) {
                Ok(rows) if rows.is_empty() => {}
                Ok(rows) => return Ok(Self { rows, source: db.into(), kind: "sqlite" }),
                Err(why) if strict => return Err(why),
                Err(why) => log::warn(LOG, &format!("型番マスタ: DB の表「{TABLE}」を読めません、CSV を読みます: {why}")),
            }
        }
        if !csv.is_empty() && Path::new(csv).exists() {
            return Ok(Self { rows: from_csv(csv)?, source: csv.into(), kind: "csv" });
        }
        Ok(Self::default())
    }
    pub fn by_name(&self, name: &str) -> Option<&Entry> {
        self.rows.iter().find(|r| r.name == name)
    }
}

/// 2枚の台紙の名前
pub fn sheet_names(combo: &str) -> [String; 2] {
    [format!("{combo}1"), format!("{combo}2")]
}

/// 副番。2ケタは台紙ごとに通し(01〜36)、3ケタは上下のブロックで頭を分ける
pub fn sub_numbers(sheet: usize, three: bool) -> CellMap {
    let mut cells = CellMap::new();
    for (b, rows) in SUB_ROWS.iter().enumerate() {
        for (i, row) in rows.iter().enumerate() {
            for (side, col) in SUB_COLS.iter().enumerate() {
                let n = i + 1 + side * 9;
                let text = if three { format!("-{sheet}{}{n:02}", b + 1) } else { format!("-0{sheet}{:02}", n + b * 18) };
                cells.insert((*row, *col), text);
            }
        }
    }
    cells
}

/// 見出し(サイズ・検査番号・重量)。重量が空なら、サイズと検査番号も空に
fn header_cells(cells: &mut CellMap, sheet: &str, kensa: &str, weights: [&str; 2], three: bool) {
    for (i, row) in HEAD_ROWS.into_iter().enumerate() {
        let size = if three { format!("{sheet}-{}", i + 1) } else { sheet.into() };
        let none = weights[i].is_empty();
        cells.insert((row, COL_SIZE), if none { String::new() } else { size });
        cells.insert((row, COL_KEN), if none { "" } else { kensa }.into());
        cells.insert((row, COL_WEIGHT), weights[i].into());
    }
}

const BOTH: &str = "$A$1:$BJ$186";
const TOP: &str = "$A$1:$BJ$93";
const BOTTOM: &str = "$A$94:$BJ$186";

/// 印刷範囲。2ケタで条の少ないサイズは上のブロックだけ
pub fn print_area(top: &str, bottom: &str, three: bool, combo: &str) -> &'static str {
    match (three, top.is_empty(), bottom.is_empty()) {
        (true, false, false) => BOTH,
        (true, true, false) => BOTTOM,
        (true, false, true) => TOP,
        (true, true, true) => "",
        _ if ["1.0×63.0×Coil", "1.0×73×Coil", "0.6×82.5×Coil"].contains(&combo) => TOP,
        _ => BOTH,
    }
}
/// 印刷範囲に入るブロック(上, 下)
pub fn blocks_in_area(area: &str) -> (bool, bool) {
    match area.replace('$', "").to_uppercase().as_str() {
        "A1:BJ186" => (true, true),
        "A1:BJ93" => (true, false),
        "A94:BJ186" => (false, true),
        _ => (false, false),
    }
}

/// 決定で送られるもの(重量は w1=丈1・1-1、w2=丈2・2-1、w4=1-2、w5=2-2)
#[derive(Clone, Debug, Default)]
pub struct Order {
    pub combo: String,
    pub kensa_no: String,
    /// 選んでいなければ None
    pub three: Option<bool>,
    pub w: [String; 4],
}

struct Held {
    master: KatabanMaster,
    csv: String,
    db: String,
    /// 読めなかったときは None(次にまた読む)
    stamps: Option<[Option<Stamp>; 2]>,
}

/// 全サイズの画面の処理
pub struct AllSize {
    held: Mutex<Held>,
}

fn stamps_of(csv: &str, db: &str) -> [Option<Stamp>; 2] {
    [db, csv].map(|p| if p.is_empty() { None } else { stamp(Path::new(p)) })
}
fn no(message: impl Into<String>) -> J {
    json!({"ok": false, "level": "warn", "message": message.into()})
}
fn sheet_key(name: &str) -> String {
    format!("all_size_sheet::{name}")
}
fn text_of(sheet: &J, key: &str) -> String {
    sheet.get(key).filter(|v| truthy(v)).map_or(String::new(), py_str)
}

impl AllSize {
    pub fn new(csv: &str, db: &str) -> Self {
        let master = KatabanMaster::load(csv, db, false).unwrap_or_else(|why| {
            log::warn(LOG, &format!("型番マスタを読めません: {why}"));
            KatabanMaster::default()
        });
        Self { held: Mutex::new(Held { master, csv: csv.into(), db: db.into(), stamps: Some(stamps_of(csv, db)) }) }
    }
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn master(&self) -> KatabanMaster {
        self.held().master.clone()
    }

    /// ファイルが変わっていたら読み直す
    pub fn refresh(&self) -> bool {
        let (csv, db, before) = {
            let h = self.held();
            (h.csv.clone(), h.db.clone(), h.stamps.clone())
        };
        before != Some(stamps_of(&csv, &db)) && self.reload(&csv, &db)
    }

    /// 読み直す。読めない・空なら、いまの中身のまま false
    pub fn reload(&self, csv: &str, db: &str) -> bool {
        let stamps = stamps_of(csv, db);
        let read = KatabanMaster::load(csv, db, true);
        let mut h = self.held();
        (h.csv, h.db, h.stamps) = (csv.into(), db.into(), Some(stamps));
        match read {
            Err(why) => {
                log::warn(LOG, &format!("型番マスタを読み直せません（従来の内容を維持）: {why}"));
                h.stamps = None;
                false
            }
            Ok(new) if new.rows.is_empty() => {
                log::warn(LOG, &format!("型番マスタが空です（従来の内容を維持）: DB={} CSV={csv}", if db.is_empty() { "(未設定)" } else { db }));
                false
            }
            Ok(new) => {
                log::info(LOG, &format!("型番マスタを読み直しました: {} ({} 件)", new.source, new.rows.len()));
                h.master = new;
                true
            }
        }
    }

    // -------------------------------------------------------------- 保存したもの
    pub fn state(&self, store: &Store) -> Result<Map<String, J>, String> {
        Ok(store.kv(STATE)?.as_object().cloned().unwrap_or_default())
    }
    pub fn sheet(&self, store: &Store, name: &str) -> Result<J, String> {
        Ok(Some(store.kv(&sheet_key(name))?).filter(J::is_object).unwrap_or_else(|| json!({})))
    }

    /// サイズを選んだ: 前の台紙を捨てる。2ケタ・3ケタは選び直してもらう
    pub fn prepare(&self, store: &Store, combo: &str) -> Result<J, String> {
        if combo.is_empty() {
            return Ok(no("サイズが選択されていません"));
        }
        let names = sheet_names(combo);
        names.iter().try_for_each(|n| store.del_kv(&sheet_key(n)))?;
        let mut st = self.state(store)?;
        st.insert("comboText".into(), json!(combo));
        st.insert("threeDigit".into(), J::Null);
        store.set_kv(STATE, &st.into())?;
        Ok(json!({"ok": true, "message": format!("台紙を用意しました（{} / {}）", names[0], names[1]), "sheets": names}))
    }

    /// 決定
    pub fn submit(&self, store: &Store, o: &Order) -> Result<J, String> {
        self.refresh();
        if o.combo.is_empty() {
            return Ok(no("サイズが選択されていません"));
        }
        let master = self.master();
        let Some(entry) = master.by_name(&o.combo) else {
            return Ok(no(format!("おちつけシートがねぇぞ（型番マスタに {} がありません）", o.combo)));
        };
        let Some(three) = o.three else { return Ok(no("2ケタ、3ケタどちらにもチェックが入っていません")) };
        let ken = normalize_kensa_no(&o.kensa_no);
        if let Some(why) = validate_kensa_no(&ken) {
            return Ok(no(why));
        }
        let [w1, w2, w4, w5] = &o.w;
        // 空の台紙は使わない。入れてあるなら 0 より大きい数だけ
        let used: &[(&str, &String)] = if three { &[("1-1-?", w1), ("2-1-?", w2), ("1-2-?", w4), ("2-2-?", w5)] } else { &[("丈1", w1), ("丈2", w2)] };
        if let Some((name, value)) = used.iter().find(|(_, v)| !strip(v).is_empty() && weight_number(v).is_none()) {
            return Ok(no(format!("重量が数になっていません　{name}(「{value}」)。0 より大きい数で入れてください")));
        }
        let names = sheet_names(&o.combo);
        let weights = if three { [[w1, w4], [w2, w5]] } else { [[w1, w1], [w2, w2]] };
        let mut sheets = vec![];
        for (i, name) in names.iter().enumerate() {
            let pair = [weights[i][0].as_str(), weights[i][1].as_str()];
            let mut cells = sub_numbers(i + 1, three);
            header_cells(&mut cells, name, &ken, pair, three);
            cells.extend(KATABAN_CELLS.map(|at| (at, entry.kataban.clone())));
            let at = |row: usize, col: i64| cells[&(HEAD_ROWS[row], col)].clone();
            let sheet = json!({
                "sheetName": name, "sheetNo": i + 1, "kataban": entry.kataban, "threeDigit": three,
                "cells": cells.iter().map(|((r, c), v)| (format!("{r},{c}"), json!(v))).collect::<Map<_, _>>(),
                "printArea": print_area(pair[0], pair[1], three, &o.combo), "kensaNo": at(0, COL_KEN),
                "sizeTop": at(0, COL_SIZE), "sizeBottom": at(1, COL_SIZE), "weightTop": pair[0], "weightBottom": pair[1],
            });
            store.set_kv(&sheet_key(name), &sheet)?;
            sheets.push(sheet);
        }
        let st = json!({
            "comboText": o.combo, "kensaNo": ken, "threeDigit": three, "w1": w1, "w2": w2, "w4": w4, "w5": w5, "kataban": entry.kataban,
            "katabanLabel": format!("型番　{}", entry.kataban), "countLabel": format!("登録数{}件", master.rows.len()),
        });
        store.set_kv(STATE, &st)?;
        Ok(json!({"ok": true, "level": "info", "message": "反映しました", "sheets": sheets, "state": st}))
    }

    /// 決定したときの型番と、いまの型番マスタが違えば、その知らせ(印刷のときは印に頼らず読み直す)
    pub fn kataban_drift(&self, store: &Store, combo: &str) -> Result<String, String> {
        let (csv, db) = {
            let h = self.held();
            (h.csv.clone(), h.db.clone())
        };
        self.reload(&csv, &db);
        let master = self.master();
        if master.rows.is_empty() {
            return Ok(String::new());
        }
        let now = master.by_name(combo).map(|e| e.kataban.clone());
        let or_blank = |t: String| if t.is_empty() { "空".to_string() } else { t };
        for name in sheet_names(combo) {
            let sheet = self.sheet(store, &name)?;
            if text_of(&sheet, "weightTop").is_empty() && text_of(&sheet, "weightBottom").is_empty() {
                continue;
            }
            let before = sheet.get("kataban").map_or(String::new(), py_str);
            if now.as_ref() != Some(&before) {
                return Ok(format!("型番マスタが変わりました({} → {})。決定し直してください", or_blank(before), now.map_or("無し".into(), or_blank)));
            }
        }
        Ok(String::new())
    }

    /// 印刷する台紙。重量が1つも無ければ刷らない
    pub fn print_targets(&self, store: &Store, combo: &str) -> Result<J, String> {
        if combo.is_empty() {
            return Ok(no("サイズが選択されていません"));
        }
        let mut targets = vec![];
        for name in sheet_names(combo) {
            let sheet = self.sheet(store, &name)?;
            if !text_of(&sheet, "weightTop").is_empty() || !text_of(&sheet, "weightBottom").is_empty() {
                targets.push(name);
            }
        }
        if targets.is_empty() {
            return Ok(no("重量インプットがありません"));
        }
        Ok(json!({"ok": true, "message": format!("{} を印刷しますか？", targets.join(" / ")), "targets": targets}))
    }
}

/// 保存した台紙のマス(`"行,列"` → 文字)
pub fn cells_of(sheet: &J) -> BTreeMap<(i64, i64), String> {
    sheet["cells"].as_object().into_iter().flatten().filter_map(|(k, v)| {
        let (r, c) = k.split_once(',')?;
        Some(((r.parse().ok()?, c.parse().ok()?), py_str(v)))
    }).collect()
}
