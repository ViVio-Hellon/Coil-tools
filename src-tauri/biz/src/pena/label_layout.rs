//! ラベル台紙へ書く値(元: `services/label_layout.py`)。「セルの位置 → 値」の表にして、保存・画面・印刷・CSV で使い回す

use std::collections::BTreeMap;

use serde_json::{json, Value as J};

use super::size_master as SM;
use crate::pynum::{Num, Value};
use crate::vba_compat::{cdbl, fmt, is_numeric};

/// (行, 列) → 値
pub type CellMap = BTreeMap<(i64, i64), String>;

/// ラベルに刷る重さ。小数1桁(四捨五入)。数でなければ打ったまま
pub fn weight_text(wt: &str) -> Num<String> {
    let v = Value::from(wt);
    if !is_numeric(&v) {
        return Ok(wt.into());
    }
    match cdbl(&v) {
        Ok(n) => fmt(&Value::Float(n), "0.0"),
        Err(_) => Ok(wt.into()),
    }
}

/// 列番号(1から)→ Excel の列名
pub fn col_letter(col: i64) -> String {
    let (mut s, mut n) = (vec![], col);
    while n > 0 {
        s.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    s.iter().rev().map(|b| *b as char).collect()
}

/// コイル番号 16 組の (左, 右)。左 01〜08・17〜24、右 09〜16・25〜32
pub fn coil_numbers(take: i64) -> Vec<(String, String)> {
    (0..16).map(|i| {
        let left = if i < 8 { i + 1 } else { i + 9 };
        (format!("-{take:02}{left:02}"), format!("-{take:02}{:02}", left + 8))
    }).collect()
}

/// 見出しとラベル 32 枚の、書き込むセル
pub fn build_label_cells(ken: &str, wt: &str, kataban: &str, take: i64) -> CellMap {
    let mut cells = CellMap::new();
    let mut put = |r: i64, c: i64, v: String| cells.insert((r, c), v);
    for (row, ken_col, wt_col) in [(SM::HDR_ROW1, SM::HDR_KEN_COL, SM::HDR_WT_COL), (SM::HDR_ROW2, SM::HDR_KEN_COL, SM::HDR_WT_COL)] {
        put(row, ken_col, ken.into());
        put(row, wt_col, wt.into());
    }
    for (base, (left, right)) in SM::LABEL_BASE_ROWS.into_iter().zip(coil_numbers(take)) {
        for (coil, c) in [(left, &SM::LEFT), (right, &SM::RIGHT)] {
            put(base + SM::OFS_COIL, c.coil, coil.clone());
            put(base + SM::OFS_KATABAN, c.kataban, kataban.into());
            put(base + SM::OFS_WEIGHT, c.weight, wt.into());
            put(base + SM::OFS_WEIGHT, c.coil, "kg".into());
            put(base + SM::OFS_BC_KATA, c.bc_kata, format!("*{kataban}*"));
            put(base + SM::OFS_BC_KEN, c.bc_ken, format!("*{ken}{coil} {wt}*"));
        }
    }
    cells
}

/// ラベル1枚を1件にした一覧(左・右の順に 32 件)
pub fn build_label_rows(ken: &str, wt: &str, kataban: &str, take: i64) -> Num<Vec<J>> {
    let shown = weight_text(wt)?;
    let mut rows = vec![];
    for (i, (base, (left, right))) in SM::LABEL_BASE_ROWS.into_iter().zip(coil_numbers(take)).enumerate() {
        for (side, coil, c) in [("L", left, &SM::LEFT), ("R", right, &SM::RIGHT)] {
            let at = |col: i64, ofs: i64| format!("{}{}", col_letter(col), base + ofs);
            rows.push(json!({
                "index": i + 1, "side": side, "baseRow": base, "coilNo": coil, "kataban": kataban, "kensaNo": ken,
                "weight": shown, "unit": "kg", "barcodeKataban": format!("*{kataban}*"), "barcodeKensa": format!("*{ken}{coil} {wt}*"),
                "cells": {
                    "barcodeKataban": at(c.bc_kata, SM::OFS_BC_KATA), "coilNo": at(c.coil, SM::OFS_COIL),
                    "kataban": at(c.kataban, SM::OFS_KATABAN), "weight": at(c.weight, SM::OFS_WEIGHT),
                    "barcodeKensa": at(c.bc_ken, SM::OFS_BC_KEN),
                },
            }));
        }
    }
    Ok(rows)
}

/// 1梱包ぶんの 本数・高さ・NW・GW
#[derive(Clone, Debug, Default)]
pub struct CoilInfo {
    pub coil_h: String,
    pub ta: String,
    pub nw: String,
    pub gw: String,
}

const INFO_COLS: [i64; 4] = [SM::COL_COILH, SM::COL_TA, SM::COL_NW, SM::COL_GW];

/// 書く行。2段と、`extra_row` があればもう2段
fn info_rows(data_row: i64, extra_row: i64) -> Vec<i64> {
    let mut rows = vec![data_row, data_row + 1];
    if extra_row > 0 {
        rows.extend([extra_row, extra_row + 1]);
    }
    rows
}

pub fn build_coil_info_cells(data_row: i64, extra_row: i64, info: [&CoilInfo; 2]) -> CellMap {
    info_rows(data_row, extra_row).into_iter().enumerate().flat_map(|(i, r)| {
        let c = info[i % 2];
        INFO_COLS.into_iter().zip([&c.coil_h, &c.ta, &c.nw, &c.gw]).map(move |(col, v)| ((r, col), v.clone()))
    }).collect()
}

/// クリアで消すセル
pub fn clear_coil_info_cells(data_row: i64, extra_row: i64) -> Vec<(i64, i64)> {
    info_rows(data_row, extra_row).into_iter().flat_map(|r| INFO_COLS.map(|c| (r, c))).collect()
}
