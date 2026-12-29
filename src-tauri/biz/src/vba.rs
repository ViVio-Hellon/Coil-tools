//! 資材計算の VBA の決まり(土1。元: `coil_tool/vba.py`)。
//!
//! ペナラベルの `vba_compat` とは**わざと別**(True の値・全角数字・カンマの扱いが違う。両方そのまま移す)。

use crate::pynum::{self, digit, format_g, int_str, leading_number, py_float, strip, Dec15, Num, NumError, Rounding, Value};

/// `strip()` して、半角・全角の空白を除く
fn tight(text: &str) -> String {
    strip(text).chars().filter(|c| !matches!(c, ' ' | '\u{3000}')).collect()
}

/// VBA `Val()`。読めるところまでを数にする("12abc" は 12)。読めなければ 0
pub fn val(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => *b as i64 as f64,
        Value::Int(i) => *i as f64,
        Value::Float(v) => *v,
        other => val_str(&other.py_str()),
    }
}

/// 文字の `Val()`。全角の数字も読む
pub fn val_str(text: &str) -> f64 {
    leading_number(&tight(text), false).unwrap_or(0.0)
}

/// VBA `IsNumeric()`。「データなし」を「指定なし」と読むのに使う
pub fn is_numeric(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => false,
        Value::Int(_) => true,
        Value::Float(v) => v.is_finite(),
        other => is_numeric_str(&other.py_str()),
    }
}

pub fn is_numeric_str(text: &str) -> bool {
    py_float(&tight(text)).is_some()
}

/// VBA `Round(x, 0)`。銀行丸め(2.5 → 2、3.5 → 4)
pub fn round_half_even(v: f64) -> Num<f64> {
    pynum::trunc(v)?;
    Ok(v.round_ties_even() + 0.0)
}

fn to_int(v: f64, how: Rounding) -> Num<f64> {
    let d = Dec15::new(v)?;
    let n: f64 = d.scaled(0, how).parse().map_err(|_| NumError("数にできません"))?;
    Ok(if d.negative && n != 0.0 { -n } else { n })
}

/// Excel `RoundUp(x, 0)`。0 から遠い側へ。有効数字 15 桁で見る(1640 ÷ 65.6 は 25 のまま)
pub fn round_up(v: f64) -> Num<f64> {
    to_int(v, Rounding::Up)
}

/// Excel `RoundDown(x, 0)`。0 の側へ。有効数字 15 桁で見る(1760 ÷ 70.4 は 25)
pub fn round_down(v: f64) -> Num<f64> {
    to_int(v, Rounding::Down)
}

/// Double を Single へ落とす。Single に入らない大きさは断る(VBA のオーバーフロー)
pub fn to_single(v: f64) -> Num<f64> {
    let s = v as f32;
    if s.is_infinite() && v.is_finite() {
        return Err(NumError("Single に入りません"));
    }
    Ok(s as f64)
}

/// VBA の Single どうしの一致
pub fn num_equal(a: f64, b: f64) -> Num<bool> {
    Ok(to_single(a)? == to_single(b)?)
}

pub fn num_in(v: f64, candidates: &[f64]) -> Num<bool> {
    for c in candidates {
        if num_equal(v, *c)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// VBA `Format(x, "0.00")`。有効数字 15 桁で見て四捨五入。数でなければそのまま返す
pub fn fmt(value: &Value, decimals: usize) -> Num<String> {
    if !is_numeric(value) {
        return Ok(if *value == Value::Null { String::new() } else { value.py_str() });
    }
    let d = Dec15::new(val(value))?;
    let mut s = d.quantize(decimals as i32, Rounding::HalfUp)?;
    let zero = s.chars().all(|c| digit(c) == Some(0));
    if s.len() <= decimals {
        s = format!("{}{s}", "0".repeat(decimals + 1 - s.len()));
    }
    if decimals > 0 {
        s.insert(s.len() - decimals, '.');
    }
    Ok(if d.negative && !zero { format!("-{s}") } else { s })
}

pub fn fmt_f(v: f64, decimals: usize) -> Num<String> {
    fmt(&Value::Float(v), decimals)
}

/// `CStr`(有効数字 15 桁)。整数は整数のまま、小数は小数のまま
pub fn num_text(v: f64) -> String {
    if v.is_finite() && v.trunc() == v && v.abs() < 1e15 {
        return format!("{:.0}", v + 0.0);
    }
    format_g(v, 15)
}

/// 整数の文字(小数は 0 の側へ落とす)。0 も "0"
pub fn int_text(v: f64) -> Num<String> {
    int_str(v)
}
