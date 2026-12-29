//! 積数と台数(元: `stack_service.py`。VBA `台数計算`)。
//!
//! 5段の優先順位 → 包装仕様No別の上書き → 1本積み不可 → 高さの制限。順番を変えない

use rusqlite::Connection;

use super::models::{blank, CalcState, OrderInfo, PackagingSpec, FLAG_COUNT, FLAG_HEIGHT, FLAG_NO_SINGLE,
                    FLAG_SINGLE_SPLIT, FLAG_SPEC, FLAG_WEIGHT, NO_DATA};
use super::pallet_service::{get_spec, REASON_SPEC_NOT_FOUND};
use super::special_rules;
use crate::pynum::{int_str, repr, Num};
use crate::vba::{self, is_numeric_str, val_str};

/// パレットの上下で見込む高さ(mm)
const PALLET_TOP_AND_BOTTOM: f64 = 210.0;
/// 「蓋除き」のとき
const PALLET_TOP_ONLY: f64 = 80.0;
/// リプラサイズが「可変」のときの厚み
const VARIABLE_RIPLA: f64 = 30.0;
/// 指定が何も無いとき、これより重ければ1本積み(kg)
pub const ONE_COIL_WEIGHT: f64 = 500.0;
/// 重量範囲「程度」の上振れ(%)
pub const TOLERANCE_PERCENT: f64 = 10.0;
const COUNT_RANGE_NO_SINGLE: &str = "1不可";
pub const COUNT_RANGE_OK: [&str; 2] = ["以下", "max"];
const HEIGHT_RANGE_MINUS_PALLET: [&str; 3] = ["以下", "程度", "max"];
const HEIGHT_RANGE_NO_LID: &str = "蓋除き";
const HEIGHT_RANGE_EXCL_PALLET: &str = "パレット除き";
const VARIABLE: &str = "可変";

/// 計算できなければ `Err` に理由
pub type StackResult = Result<f64, &'static str>;

pub(crate) fn has_value(s: &str) -> bool {
    !blank(s) && is_numeric_str(s)
}

/// 枚数の指定から積数。小数点第1位で切り捨て
pub fn count_stack(s: &str) -> Num<f64> {
    vba::round_down(val_str(s))
}

/// 包装仕様の重量の上限(「程度」は +10%、範囲の言葉が違えば 0)
pub(crate) fn spec_gross(spec: &PackagingSpec) -> f64 {
    let base = val_str(&spec.梱包単位_重量);
    match spec.重量範囲.as_str() {
        "程度" => base + base * TOLERANCE_PERCENT / 100.0,
        "以下" | "max" => base,
        _ => 0.0,
    }
}

pub(crate) fn per_weight(gross: f64, weight: f64, round: fn(f64) -> Num<f64>) -> Num<f64> {
    if weight != 0.0 { round(gross / weight) } else { Ok(0.0) }
}

/// (積数, 1本積み不可か, 重量で決めたか)
fn decide_stack(state: &mut CalcState, spec: &PackagingSpec) -> Num<(f64, bool, bool)> {
    let order = state.order.clone();
    let weight = val_str(&order.製品単重);
    let mut stack = 0.0;
    let mut order_only = false;
    if is_numeric_str(&order.梱包単位_重量) {
        // 1. オーダーの重量
        stack = per_weight(val_str(&order.梱包単位_重量), weight, vba::round_down)?;
        state.mark(FLAG_WEIGHT);
        order_only = true;
    } else if is_numeric_str(&order.梱包単位_枚数) {
        // 2. オーダーの枚数
        stack = count_stack(&order.梱包単位_枚数)?;
        state.mark(FLAG_COUNT);
    } else if has_value(&spec.梱包単位_重量) {
        // 3. 包装仕様の重量
        order_only = true;
        stack = per_weight(spec_gross(spec), weight, vba::round_down)?;
        state.mark(FLAG_WEIGHT);
    } else if has_value(&spec.梱包単位_枚数) {
        // 4. 包装仕様の枚数
        if COUNT_RANGE_OK.contains(&spec.枚数範囲.as_str()) {
            stack = count_stack(&spec.梱包単位_枚数)?;
            state.mark(FLAG_COUNT);
        }
        if spec.枚数範囲 == COUNT_RANGE_NO_SINGLE {
            stack = count_stack(&spec.梱包単位_枚数)?;
        }
    } else if weight > ONE_COIL_WEIGHT {
        // 5. どれも無い。重いものは1本積み
        stack = 1.0;
    }
    let impossible = no_single_by_rule(&order, spec);
    if impossible {
        state.mark(FLAG_NO_SINGLE);
    }
    Ok((stack, impossible, order_only))
}

/// その品は1本積み不可か(枚数で決まる段で、枚数範囲が「1不可」)。決まりはここ1か所
pub fn no_single_by_rule(order: &OrderInfo, spec: &PackagingSpec) -> bool {
    if spec.枚数範囲 != COUNT_RANGE_NO_SINGLE || is_numeric_str(&order.梱包単位_重量) {
        return false;
    }
    is_numeric_str(&order.梱包単位_枚数) || (!has_value(&spec.梱包単位_重量) && has_value(&spec.梱包単位_枚数))
}

/// 最後の1台が1本だけになるときの分け方。(台数, 2台へ均等に分けたか)。台数 0 は「分けられない」
pub(crate) fn split_for_no_single(state: &mut CalcState, stack: f64, ins: f64) -> Num<(f64, bool)> {
    let x = vba::round_half_even(ins / stack)?;        // 銀行丸め(VBA の Round)
    if !(ins - (x * stack) == 1.0 && state.has(FLAG_NO_SINGLE)) {
        return Ok((vba::round_up(ins / stack)?, false));
    }
    if x < 1.0 {
        return Ok((0.0, false));                       // 1本しか無い
    }
    let equal = x == 1.0;
    let units = if equal {
        // 2台ぶんしかない。均等に分け、別枠(Re_)は使わない(管理表の台数が二重になる)
        state.r.積数 = vba::int_text(ins / 2.0)?;
        2.0
    } else {
        // 1台戻して、その分を2台に割る
        let units = x - 1.0;
        let re_stack = (ins - (units * stack)) / 2.0;
        state.r.Re_積数 = int_str(vba::round_down(re_stack)?)?;
        state.r.Re_積数_割 = repr(re_stack);           // リプラは割ったままの値(2.5)で数える
        state.r.Re_台数 = "2".into();
        state.r.積数 = vba::int_text(stack)?;
        units
    };
    state.mark(FLAG_SINGLE_SPLIT);
    state.mark(FLAG_SPEC);
    Ok((units, equal))
}

/// 高さの計算に使う、品ごとに決まった値
struct Height {
    ins: f64,
    haba: f64,
}

/// 上限の高さに収まる積数と台数へ取り直す
fn recalc_by_height(state: &mut CalcState, limit: f64, ripla: f64, h: &Height) -> Num<(f64, f64)> {
    let per_coil = ripla + h.haba;
    if per_coil <= 0.0 {
        return Ok((0.0, 0.0));
    }
    let stack = vba::round_down(limit / per_coil)?;
    state.mark(FLAG_HEIGHT);
    state.r.総高さ = vba::num_text(stack * per_coil + PALLET_TOP_AND_BOTTOM);
    if stack <= 0.0 {
        return Ok((0.0, 0.0));
    }
    Ok((stack, vba::round_up(h.ins / stack)?))
}

/// 梱包総高さの指定から見直す。重量で決めたときだけ高さ超過を見る。
/// 高さ超過で先に飛ぶと、「可変」のリプラは厚み 0 のまま(VBA の順番どおり)
fn height_from_spec(state: &mut CalcState, spec: &PackagingSpec, now: (f64, f64), h: &Height) -> Num<(f64, f64)> {
    let total = val_str(&spec.梱包総高さ);
    let ripla = val_str(&spec.リプラサイズ);
    let range = spec.高さ範囲.as_str();
    let pallet = if HEIGHT_RANGE_MINUS_PALLET.contains(&range) {
        Some(total - PALLET_TOP_AND_BOTTOM)
    } else if range == HEIGHT_RANGE_NO_LID {
        Some(total - PALLET_TOP_ONLY)
    } else {
        None
    };
    // パレット除きは、パレットの分を引かずに指定の高さをそのまま使う
    let limit = if range == HEIGHT_RANGE_EXCL_PALLET { total } else { pallet.unwrap_or(0.0) };
    if let Some(pallet) = pallet {
        if state.has(FLAG_WEIGHT) && (now.0 * ripla) + (now.0 * h.haba) > pallet {
            return recalc_by_height(state, limit, ripla, h);
        }
    }
    if spec.リプラサイズ == VARIABLE {
        return recalc_by_height(state, limit, VARIABLE_RIPLA, h);
    }
    Ok(now)
}

/// 重量だけで決めたときの上限(パレットの幅から1本分を引く)。ここで積数を入れ終える
fn height_from_pallet(state: &mut CalcState, spec: &PackagingSpec, now: (f64, f64), h: &Height) -> Num<(f64, f64)> {
    let ripla = if spec.リプラサイズ == VARIABLE { VARIABLE_RIPLA } else { val_str(&spec.リプラサイズ) };
    let per_coil = ripla + h.haba;
    let limit = val_str(&state.r.パレットサイズ) - per_coil;
    let new = if per_coil * now.0 > limit { recalc_by_height(state, limit, ripla, h)? } else { now };
    state.r.積数 = if new.0 > 0.0 { vba::int_text(new.0)? } else { String::new() };
    Ok(new)
}

fn refuse(state: &mut CalcState, message: &str, reason: &'static str) -> Num<StackResult> {
    state.note(message);
    state.r.積数.clear();
    state.r.台数.clear();
    Ok(Err(reason))
}

/// 積数と台数を決めて `state` へ書く
pub fn calculate(conn: &Connection, state: &mut CalcState) -> Num<StackResult> {
    for flag in [FLAG_WEIGHT, FLAG_COUNT, FLAG_HEIGHT, FLAG_SPEC, FLAG_NO_SINGLE, FLAG_SINGLE_SPLIT] {
        state.flags.remove(flag);
    }
    let order = state.order.clone();
    if order.包装仕様NO.is_empty() {
        return Ok(Err("no_spec_no"));
    }
    if blank(&state.検入数) {
        state.note("検入数を入力してください");
        return Ok(Err("no_inspection_count"));
    }
    let Some(spec) = get_spec(conn, &order.包装仕様NO) else {
        state.note(format!("包装仕様No {} がマスタに登録されていません", order.包装仕様NO));
        return Ok(Err(REASON_SPEC_NOT_FOUND));
    };
    if order.梱包単位_重量 == NO_DATA && order.梱包単位_枚数 == NO_DATA {
        state.note("引当データなし。計算ができません");
        return Ok(Err("no_allocation_data"));
    }
    let ins = state.検入数値();
    let atu = val_str(&order.受注板厚);
    let haba = val_str(&order.受注板幅);

    let (stack, _, order_only) = decide_stack(state, &spec)?;
    let (mut stack, by_rule) = special_rules::apply_stack_rules(state, stack, atu, haba)?;
    if stack <= 0.0 {
        return refuse(state, "積数が 0 になりました。製品単重と梱包単位の指定を確認してください", "zero_stack");
    }
    let (mut count, equal) = split_for_no_single(state, stack, ins)?;
    if count <= 0.0 {
        return refuse(state, "検入数が1本のため、1本積み不可の振り分けができません。積数を手で入れてください",
                      "no_single_one_coil");
    }

    let mut settled = false;
    if by_rule || is_numeric_str(&order.梱包単位_枚数) {
        // 「この品はこう積む」と決まっているものは、高さで動かさない
        special_rules::apply_height_display_rules(state, stack, haba, &spec.リプラサイズ);
    } else {
        let h = Height { ins, haba };
        if has_value(&spec.梱包総高さ) {
            (stack, count) = height_from_spec(state, &spec, (stack, count), &h)?;
        } else if order_only {
            (stack, count) = height_from_pallet(state, &spec, (stack, count), &h)?;
            settled = true;
        }
        if stack <= 0.0 {
            return refuse(state, "高さの制限に収まる積数がありません", "zero_stack_by_height");
        }
    }
    if !settled && !equal {
        state.r.積数 = vba::int_text(stack)?;
    }
    state.r.台数 = vba::int_text(count)?;
    Ok(Ok(count))
}
