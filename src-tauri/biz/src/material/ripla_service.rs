//! リプラの長さと本数(元: `ripla_service.py`。VBA `リプラ計算`)。積数・台数・パレットのあとに呼ぶ

use rusqlite::Connection;

use super::models::{blank, CalcState, FLAG_SPACER_DIFFERS};
use super::pallet_service::get_spec;
use super::special_rules;
use crate::pynum::{trunc, Num};
use crate::sqlite_toolkit::{fetch_all, Retry};
use crate::vba::{self, int_text, val_str};

const SHORTEN_DEFAULT: f64 = 100.0;
const SHORTEN_EXPS: f64 = 350.0;
const EXPS: &str = "EXPS";
const FULL: &str = "全面";
/// EXPS の最下部は、長いのが1本・短いのが2本
const EXPS_LONG_COUNT: f64 = 1.0;
const EXPS_SHORT_COUNT: f64 = 2.0;
/// これ以上なら定尺から選び直す(倉庫でのカットを避ける)
const RESELECT_THRESHOLD: f64 = 800.0;
/// 長さを持たない固定品の角サイズ
const RIPLA_SIZE_FIXED: f64 = 80.0;
const SPACERS: [&str; 2] = ["リプラ", "LVS"];
/// 協豊製作所向け。コイル間は間紙
const INTERLEAF_MARK: &str = "〇";
const INTERLEAF_CUSHION: &str = "外装紙";

/// 最下部リプラの図。`kind` が空なら図なし
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShapeView {
    pub kind: String,
    pub bars: [bool; 3],
}

pub fn shape_view(pallet_type: &str, bottom_count: f64) -> ShapeView {
    if ![EXPS, FULL].contains(&pallet_type) {
        return ShapeView::default();
    }
    let bars = if bottom_count == 3.0 {
        [true, true, true]
    } else if bottom_count == 2.0 {
        [true, false, true]
    } else {
        [false; 3]
    };
    ShapeView { kind: pallet_type.into(), bars }
}

/// 角サイズを帳票の書き方に。30 → "30×40"
pub fn ripla_size_label(size: &str) -> Num<&'static str> {
    Ok(match trunc(val_str(size))? as i64 {
        30 => "30×40",
        40 => "40×60",
        80 => "80×80",
        _ => "",
    })
}

fn stock_lengths(conn: &Connection) -> Vec<f64> {
    let rows = fetch_all(conn, "SELECT リプラ長さ FROM リプラサイズ", &[], "stock_lengths", Retry::default());
    rows.unwrap_or_default().iter().map(|r| vba::val(r.get("リプラ長さ"))).collect()
}

/// `limit` 以下でいちばん長い定尺。無ければ 0
fn largest_within(lengths: &[f64], limit: f64) -> f64 {
    lengths.iter().copied().filter(|n| *n <= limit).reduce(f64::max).unwrap_or(0.0)
}

/// 長さ・本数・HB枚数を書き、総本数を返す。途中で抜けても総本数は 0 と書く
pub fn calculate(conn: &Connection, state: &mut CalcState) -> Num<f64> {
    let total = trunc(inner(conn, state)?)?;
    state.r.TotalC = int_text(total)?;
    Ok(total)
}

fn inner(conn: &Connection, state: &mut CalcState) -> Num<f64> {
    let spec_no = state.order.包装仕様NO.clone();
    let Some(spec) = get_spec(conn, &spec_no) else {
        return Ok(0.0);
    };
    let r = &mut state.r;
    r.コイル間 = spec.コイル間スペーサー.clone();
    r.リプラサイズ = spec.リプラサイズ.clone();
    r.最下部本数 = spec.下本数.clone();
    r.緩衝材 = spec.緩衝材.clone();
    r.間リプラ種類 = spec.コイル間スペーサー.clone();
    r.最下部リプラ種類 = spec.最下部スペーサー.clone();
    if spec.コイル間スペーサー != spec.最下部スペーサー {
        state.mark(FLAG_SPACER_DIFFERS);
    }
    if !SPACERS.contains(&spec.コイル間スペーサー.as_str()) {
        state.r.HB枚数 = int_text(state.台数値() * 2.0)?;
        return Ok(0.0);
    }
    let (atu, haba) = (val_str(&state.order.受注板厚), val_str(&state.order.受注板幅));
    if let Some(size) = special_rules::ripla_size_override(&spec_no, atu, haba)? {
        state.r.リプラサイズ = size.into();
    }
    if blank(&state.r.積数) {
        return Ok(0.0);
    }
    if val_str(&spec.リプラサイズ) == RIPLA_SIZE_FIXED {
        state.r.HB枚数 = int_text(state.台数値())?;
        return Ok(state.積数値() * 2.0 * state.台数値());
    }

    // ---- 長さ
    let lengths = stock_lengths(conn);
    if lengths.is_empty() {
        return Ok(0.0);
    }
    let pallet_size = val_str(&state.r.パレットサイズ);
    let exps = state.r.パレット種類 == EXPS;
    let bottom_length =
        if exps || state.r.パレット種類 == FULL { pallet_size } else { largest_within(&lengths, pallet_size) };
    let mut coil_length = bottom_length - if exps { SHORTEN_EXPS } else { SHORTEN_DEFAULT };
    if coil_length >= RESELECT_THRESHOLD {
        coil_length = largest_within(&lengths, coil_length);
    }

    // ---- 本数
    let (long_each, short_each) =
        if exps { (EXPS_LONG_COUNT, EXPS_SHORT_COUNT) } else { (val_str(&state.r.最下部本数), 0.0) };
    let units = state.台数値() + state.Re_台数値();
    let mut coil_count = coil_spacer_count(state, (state.積数値() - 1.0) * 2.0)?;
    if !blank(&state.r.Re_積数) {
        // 別枠は割ったままの積数で数える(2.5 → 1台 3本 × 2台 = 6本)
        let re = if blank(&state.r.Re_積数_割) { &state.r.Re_積数 } else { &state.r.Re_積数_割 };
        coil_count += (val_str(re) - 1.0) * 2.0 * state.Re_台数値();
    }
    let r = &mut state.r;
    r.最下部長さ = int_text(bottom_length)?;
    r.最下部長さ_短 = int_text(coil_length)?;
    r.長い本数 = int_text(units * long_each)?;
    r.短い本数 = int_text(units * short_each)?;
    r.リプラ長さ = int_text(coil_length)?;
    r.本数 = int_text(coil_count)?;

    let interleaf = spec.コイル間は間紙入 == INTERLEAF_MARK;
    if interleaf {
        r.最下部長さ_短.clear();
        r.リプラ長さ.clear();
        r.本数.clear();
        r.緩衝材 = INTERLEAF_CUSHION.into();
    }
    let imi = spec_no == special_rules::IMI_COVER_SPEC_NO;
    if imi {
        r.特殊Flag = special_rules::IMI_COVER_FLAG.into();
        r.リプラ長さ = int_text(special_rules::IMI_COIL_LENGTH)?;
        r.最下部長さ_短 = int_text(special_rules::IMI_BOTTOM_SHORT)?;
        r.IMI中間長さ = int_text(special_rules::IMI_MIDDLE_LENGTH)?;
        r.IMI中間本数 = int_text(units * 2.0)?;
        r.短い本数 = int_text(units * 2.0)?;
    }
    if spec_no == special_rules::KOTOBUKI_SPEC_NO {
        r.特殊Flag = special_rules::KOTOBUKI_FLAG.into();
    }
    r.HB枚数 = int_text(units)?;

    if interleaf {
        // 最下部だけ数える(VBA は型の不一致で止まる所。現場の判断で続ける)
        return Ok(val_str(&spec.下本数) * state.台数値());
    }
    let mut total = val_str(&r.本数) + val_str(&r.長い本数) + val_str(&r.短い本数);
    if imi {
        total += val_str(&r.IMI中間本数);
    }
    Ok(total)
}

/// コイル間のリプラの本数。割り切れないときは、最後の1台だけ別に数える
fn coil_spacer_count(state: &CalcState, per_layer: f64) -> Num<f64> {
    let units = state.台数値();
    if units <= 0.0 {
        return Ok(0.0);
    }
    let quotient = state.検入数値() / units;
    trunc(quotient)?;
    if quotient.floor() == quotient || !blank(&state.r.Re_積数) {
        return Ok(per_layer * units);
    }
    let full = units - 1.0;
    let rest = state.検入数値() - (full * state.積数値()) - 1.0;
    Ok((per_layer * full) + (rest * 2.0))
}
