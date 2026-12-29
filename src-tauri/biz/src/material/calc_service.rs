//! 計算Start と、積数を手で直したときの計算し直し(元: `calc_service.py`)

use rusqlite::Connection;

use super::models::{blank, CalcState, FLAG_NO_SINGLE, FLAG_SINGLE_SPLIT};
use super::ripla_service::{self, ShapeView};
use super::{pallet_service, stack_service};
use crate::pynum::{int_str, trunc, Num};
use crate::vba::{self, int_text, val_str};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CalcResult {
    pub ok: bool,
    pub reason: String,
    pub total_ripla: f64,
    pub shape: ShapeView,
}

impl CalcResult {
    fn refused(reason: &str) -> Self {
        Self { reason: reason.into(), ..Self::default() }
    }
}

/// 検入数が空・1未満なら断る
pub fn refuse_inspection_count(state: &mut CalcState) -> Option<CalcResult> {
    if blank(&state.検入数) {
        state.note("検入数を入力してください");
        return Some(CalcResult::refused("no_inspection_count"));
    }
    if state.検入数値() < 1.0 {
        state.note("検入数には1以上を入れてください");
        return Some(CalcResult::refused("bad_inspection_count"));
    }
    None
}

/// パレットまで。断るならその結果
fn pallet(conn: &Connection, state: &mut CalcState) -> Num<Option<CalcResult>> {
    pallet_service::pallet_type(conn, state);
    pallet_service::pallet_size(conn, state)?;
    Ok(pallet_service::refuse_without_pallet(state)
        .then(|| CalcResult::refused(pallet_service::REASON_NO_PALLET)))
}

fn finish(conn: &Connection, state: &mut CalcState) -> Num<CalcResult> {
    let total_ripla = ripla_service::calculate(conn, state)?;
    let shape = ripla_service::shape_view(&state.r.パレット種類, trunc(val_str(&state.r.最下部本数))?);
    Ok(CalcResult { ok: true, reason: String::new(), total_ripla, shape })
}

/// 計算Start。`Err` は、Python なら例外で止まる入力(無限大など)
pub fn calculate(conn: &Connection, state: &mut CalcState) -> Num<CalcResult> {
    state.soft_clear();                                // 先に消す(断ったとき前の結果を残さない)
    if let Some(refused) = refuse_inspection_count(state) {
        return Ok(refused);
    }
    if let Some(refused) = pallet(conn, state)? {
        return Ok(refused);
    }
    if let Err(reason) = stack_service::calculate(conn, state)? {
        return Ok(CalcResult::refused(reason));
    }
    finish(conn, state)
}

/// 手で入れた積数から台数。1本積み不可の品は、最後の1本の台を2台に分ける
fn units_for_stack(conn: &Connection, state: &mut CalcState) -> Num<f64> {
    let (ins, stack) = (state.検入数値(), state.積数値());
    let no_single = pallet_service::get_spec(conn, &state.order.包装仕様NO)
        .is_some_and(|spec| stack_service::no_single_by_rule(&state.order, &spec));
    if !no_single {
        return vba::round_up(ins / stack);
    }
    state.mark(FLAG_NO_SINGLE);
    let (count, equal) = stack_service::split_for_no_single(state, stack, ins)?;
    if count > 0.0 && state.has(FLAG_SINGLE_SPLIT) {
        let rest = trunc(ins - if equal { 0.0 } else { count * stack })?;
        let (big, small) = (int_str(((rest + 1.0) / 2.0).floor())?, int_str((rest / 2.0).floor())?);
        let how = if equal {
            format!("{}本を {big}本・{small}本 の2台)", int_str(rest)?)
        } else {
            format!("{}本 × {}台 + 別枠 {big}本・{small}本 の2台)", int_text(stack)?, int_str(count)?)
        };
        state.note(format!("1本積み不可のため、最後の台が1本にならないように分けました({how}"));
    }
    Ok(count)
}

/// 積数を手で直したとき。台数は積数から出し直す(規則・高さでは動かさない)。`units` はバリ揃えの結果転送
pub fn recalculate_from_stack(conn: &Connection, state: &mut CalcState, units: Option<f64>) -> Num<CalcResult> {
    state.clear_results(true);
    if blank(&state.r.積数) {
        state.note("積数を入力してください");
        return Ok(CalcResult::refused("no_stack"));
    }
    if let Some(refused) = refuse_inspection_count(state) {
        return Ok(refused);
    }
    if let Some(refused) = pallet(conn, state)? {
        return Ok(refused);
    }
    if state.積数値() <= 0.0 {
        state.note("積数には1以上を入れてください");
        return Ok(CalcResult::refused("zero_stack"));
    }
    let units = match units {
        Some(units) => units,
        None => {
            let units = units_for_stack(conn, state)?;
            if units <= 0.0 {
                state.note("検入数が1本のため、1本積み不可の振り分けができません。積数を手で入れてください");
                state.r.台数.clear();
                return Ok(CalcResult::refused("no_single_one_coil"));
            }
            units
        }
    };
    state.r.台数 = int_text(units)?;
    finish(conn, state)
}
