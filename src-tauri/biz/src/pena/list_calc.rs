//! 羅列計算(1〜50本の一覧)と、積み高さの参考計算(元: `services/list_calc.py`)。計算は風袋計算と同じもの

use serde_json::{json, Map, Value as J};

use super::material_table::MaterialTable;
use super::tare_calc::{self as TC, Pack};
use crate::pynum::{repr, Num, Value};
use crate::vba_compat::{fmt, single, ws_roundup};

pub const MAX_COILS: i64 = 50;

pub const HEADERS: [&str; 16] = [
    "本数", "ﾋﾟﾝ\n(kg)", "ﾁｯﾌﾟﾎﾞｰﾙ\n(kg)", "ｽﾄﾚｯﾁﾌｨﾙﾑ\n(kg)", "ｴｻﾌｫｰﾑ\n(kg)", "ﾎﾟﾘｼｰﾄ\n(kg)", "ﾊｰﾄﾞﾎﾞｰﾄﾞ\n(kg)", "樹脂ﾊﾟﾚｯﾄ\n(kg)",
    "ﾍﾟｯﾄﾊﾞﾝﾄﾞ\n(kg)", "EX-DRY\n(kg)", "NW\n(kg)", "風袋\n(kg)", "GW\n(kg)", "ｺｲﾙ高さ\n(mm)", "梱包高さ\n(mm)", "ﾁｯﾌﾟﾎﾞｰﾙ高さ\n(mm)",
];
pub const COLUMN_KEYS: [&str; 16] = ["count", "pin", "tip", "sut", "esa", "por", "hb", "par", "pet", "dry", "nw", "hu", "gw",
                                     "coilHeight", "packHeight", "tipHeight"];

fn f1(v: f64) -> Num<String> {
    fmt(&Value::Float(v), "0.0")
}

/// 1〜50本の一覧。`pack` の本数と梱包の番号は使わない(丈1が見えていれば丈1の重さ)
pub fn build_list(table: &MaterialTable, pack: &Pack) -> Num<J> {
    let coil_no = if pack.take1 { 1 } else { 3 };
    let (mut rows, mut missing) = (vec![], Vec::<String>::new());
    for q in 1..=MAX_COILS {
        let m = TC::calculate_materials(table, &Pack { coils: q as f64, coil_no, ..pack.clone() })?;
        for name in &m.missing {
            if !missing.contains(name) {
                missing.push(name.clone());
            }
        }
        let disp = TC::display_values(&m)?;
        let mut row = Map::new();
        row.insert("count".into(), json!(q.to_string()));
        for (key, from) in COLUMN_KEYS[1..13].iter().zip(["PI", "TIP", "SUT", "ESA", "POR", "HB", "PAR", "PET", "DRY", "NW", "HU", "GW"]) {
            row.insert(key.to_string(), disp[from].clone());
        }
        row.insert("coilHeight".into(), json!(f1(m.TA * 1000.0)?));
        row.insert("packHeight".into(), json!(f1(ws_roundup(m.KTA, -1)?)?));
        row.insert("tipHeight".into(), json!(f1(m.TIPT * 1000.0)?));
        row.insert("raw".into(), json!({
            "pin": m.PIN, "tip": m.TIP, "sut": m.SUT, "esa": m.ESA, "por": m.POR, "hb": m.HB, "par": m.PAR, "pet": m.PET,
            "dry": m.DRY, "nw": m.NW, "hu": m.HU, "gw": m.GW, "ta": m.TA, "kta": m.KTA, "tipt": m.TIPT,
        }));
        rows.push(J::Object(row));
    }
    Ok(json!({"headers": HEADERS, "columnKeys": COLUMN_KEYS, "rows": rows, "missing": missing}))
}

/// 積み高さ計算(参考)。風袋計算と同じ式
pub fn quick_height(coils: f64, width_mm: f64) -> Num<J> {
    let tipt = single((coils + TC::CHIP_EXTRA_SHEETS) * TC::CHIP_THICKNESS_MM / 1000.0);
    let ta = single(TC::get_coil_ta(coils, width_mm));
    let kta = single((ta * 1000.0 + TC::PALLET_HEIGHT_MM * 2.0) + TC::HB_THICKNESS_MM * 2.0);
    let n = fmt(&Value::Float(coils), "0")?;
    let w = f1(width_mm)?;
    let (tip, all) = (f1(tipt * 1000.0)?, f1(coils * width_mm / 1000.0 * 1000.0)?);
    let (height, pack) = (f1(ta * 1000.0)?, f1(ws_roundup(kta, -1)?)?);
    let message = format!("積み高さ({w}mm × {n}本): チップボール {tip} / コイル {all} / コイル高さ {height} / 梱包高さ {pack}mm");
    Ok(json!({
        "count": n, "width": w, "tip": tip, "coils": all, "coilHeight": height, "packHeight": pack, "packRaw": f1(kta)?,
        "tipFormula": format!("({n}+1)枚 × {}", repr(TC::CHIP_THICKNESS_MM)),
        "coilsFormula": format!("{w} × {n}本"),
        "coilHeightFormula": "コイル + チップボール",
        "packFormula": format!("コイル高さ + パレット 150×2 + ハードボード {}×2 = {} → 10mm 切り上げ", repr(TC::HB_THICKNESS_MM), f1(kta)?),
        "message": message,
    }))
}
