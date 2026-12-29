//! バリ揃え梱包(元: `burr_split.py`。VBA `UFalmo`)。上バリと下バリを別の台に積む

use rusqlite::Connection;

use super::models::{blank, CalcState, OrderInfo, PackagingSpec};
use super::pallet_service::{get_spec, REASON_SPEC_NOT_FOUND};
use super::stack_service::{count_stack, has_value, per_weight, spec_gross, COUNT_RANGE_OK, ONE_COIL_WEIGHT};
use crate::pynum::{trunc, Num};
use crate::vba::{self, int_text, is_numeric_str, val_str};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BurrSplit {
    pub 上本数: f64,
    pub 下本数: f64,
    pub 残り検入数: f64,
    pub 積数: f64,
    pub 上台数: f64,
    pub 下台数: f64,
    pub 台数: f64,
    pub ok: bool,
    pub reason: String,
}

/// 検入数を上下へ分ける。合計が検入数を超えたら下バリ側を詰める
pub fn split(total: f64, upper: f64, lower: f64) -> (f64, f64, f64) {
    let upper = upper.min(total).max(0.0);
    let lower = lower.min(total - upper).max(0.0);
    (upper, lower, total - upper - lower)
}

/// 積数。**オーダーの重量だけは切り上げ**(計算Start は切り捨て。VBA のまま。不明点 Q5)
fn decide_stack(order: &OrderInfo, spec: &PackagingSpec) -> Num<f64> {
    let weight = val_str(&order.製品単重);
    if is_numeric_str(&order.梱包単位_重量) {
        return per_weight(val_str(&order.梱包単位_重量), weight, vba::round_up);
    }
    if is_numeric_str(&order.梱包単位_枚数) {
        return count_stack(&order.梱包単位_枚数);
    }
    if has_value(&spec.梱包単位_重量) {
        return per_weight(spec_gross(spec), weight, vba::round_down);
    }
    if has_value(&spec.梱包単位_枚数) {
        let known = COUNT_RANGE_OK.contains(&spec.枚数範囲.as_str());
        return if known { count_stack(&spec.梱包単位_枚数) } else { Ok(0.0) };
    }
    Ok(if weight > ONE_COIL_WEIGHT { 1.0 } else { 0.0 })
}

/// 上下の本数から台数を出す。`state` は書き換えない
pub fn calculate(conn: &Connection, state: &CalcState, upper: i64, lower: i64) -> Num<BurrSplit> {
    let refused = |reason: &str| Ok(BurrSplit { reason: reason.into(), ..BurrSplit::default() });
    if blank(&state.order.製品単重) {
        return refused("no_unit_weight");
    }
    if blank(&state.検入数) || state.検入数値() < 1.0 {
        return refused("no_inspection_count");
    }
    let Some(spec) = get_spec(conn, &state.order.包装仕様NO) else {
        return refused(REASON_SPEC_NOT_FOUND);
    };
    let (上本数, 下本数, 残り検入数) = split(trunc(state.検入数値())?, upper as f64, lower as f64);
    let mut out = BurrSplit { 上本数, 下本数, 残り検入数, ..BurrSplit::default() };
    let stack = decide_stack(&state.order, &spec)?;
    if stack <= 0.0 {
        out.reason = "zero_stack".into();
        return Ok(out);
    }
    let units = |n: f64| if n != 0.0 { vba::round_up(n / stack) } else { Ok(0.0) };
    out.上台数 = units(上本数)?;
    out.下台数 = units(下本数)?;
    out.台数 = out.上台数 + out.下台数;
    out.積数 = trunc(stack)?;
    out.ok = true;
    Ok(out)
}

/// 「結果転送」。前の結果を消してから積数と台数を入れる(リプラは呼ぶ側が計算し直す)
pub fn transfer(state: &mut CalcState, result: &BurrSplit) -> Num<()> {
    if result.ok {
        state.clear_results(false);
        state.r.積数 = int_text(result.積数)?;
        state.r.台数 = int_text(result.台数)?;
    }
    Ok(())
}
