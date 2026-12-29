//! ペナラベルの VBA の決まり(土1。元: `packing_pena_label/app/services/vba_compat.py`)。

use unicode_normalization::UnicodeNormalization;

use crate::pynum::{format_g, int_str, leading_number, py_float, repr, strip, Dec15, Num, NumError, Rounding, Value};

/// Excel の `PI()`
pub const PI: f64 = std::f64::consts::PI;

/// `Dim x As Single`。入らない大きさはそのまま
pub fn single(v: f64) -> f64 {
    let s = v as f32;
    if s.is_infinite() && v.is_finite() { v } else { s as f64 }
}

/// VBA `Val()`。**True は -1**、全角の数字は読まない
pub fn val(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => if *b { -1.0 } else { 0.0 },
        Value::Int(i) => *i as f64,
        Value::Float(v) => *v,
        other => {
            let s: String = strip(&other.py_str()).chars().filter(|c| !matches!(c, ' ' | '\t')).collect();
            leading_number(&s, true).unwrap_or(0.0)
        }
    }
}

/// `StrConv(s, vbNarrow)`。全角の英数記号を半角へ(NFKC)
pub fn to_narrow(s: &str) -> String {
    s.nfkc().collect()
}

/// VBA `CDbl()`。数にできなければ断る。桁区切りは読む
pub fn cdbl(value: &Value) -> Num<f64> {
    match value {
        Value::Bool(b) => Ok(if *b { -1.0 } else { 0.0 }),
        Value::Int(i) => Ok(*i as f64),
        Value::Float(v) => Ok(*v),
        other => py_float(&strip(&to_narrow(&other.py_str())).replace(',', "")).ok_or(NumError("CDbl: 数にできません")),
    }
}

/// VBA `IsNumeric()`
pub fn is_numeric(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => true,
        other => {
            let s = to_narrow(&other.py_str());
            let s = strip(&s);
            !s.is_empty() && py_float(&s.replace(',', "")).is_some()
        }
    }
}

fn rounded(v: f64, digits: i32, how: Rounding) -> Num<f64> {
    let d = Dec15::new(v)?;
    let n = d.quantize(digits, how)?;
    let r: f64 = format!("{n}e{}", -digits).parse().map_err(|_| NumError("数にできません"))?;
    Ok(if d.negative { -r } else { r })
}

/// 四捨五入(半分は 0 から遠い側)。Excel の ROUND
pub fn round_half_up(v: f64, digits: i32) -> Num<f64> {
    rounded(v, digits, Rounding::HalfUp)
}

pub fn ws_round(v: f64, digits: i32) -> Num<f64> {
    round_half_up(v, digits)
}

/// Excel の ROUNDUP。`(1234, -1)` → 1240
pub fn ws_roundup(v: f64, digits: i32) -> Num<f64> {
    rounded(v, digits, Rounding::Up)
}

/// VBA `Format`。使う書式だけ("0" "00" "0.0" "0.00" …)
pub fn fmt(value: &Value, pattern: &str) -> Num<String> {
    if *value == Value::Null || *value == Value::Text(String::new()) {
        return Ok(String::new());
    }
    let v = val(value);
    match pattern {
        "00" => {
            let s = int_str(v)?;
            Ok(if s.len() < 2 { format!("0{s}") } else { s })
        }
        "0" => int_str(round_half_up(v, 0)?),
        _ => {
            let zeros = pattern.strip_prefix("0.").filter(|z| !z.is_empty() && z.bytes().all(|b| b == b'0'));
            let n = zeros.ok_or(NumError("未対応の書式"))?.len();
            let r = round_half_up(v, n as i32)? + 0.0;
            Ok(format!("{:.n$}", if r == 0.0 { 0.0 } else { r }))
        }
    }
}

/// VBA `CStr`(数)。`digits` は Double 15・Single 7。文字はそのまま
pub fn cstr(value: &Value, digits: usize) -> String {
    let v = match value {
        Value::Null => return String::new(),
        Value::Int(i) => *i as f64,
        Value::Float(v) => *v,
        other => return other.py_str(),
    };
    if !v.is_finite() {
        return repr(v);
    }
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{:.0}", v + 0.0);
    }
    format_g(v, digits).replace('e', "E")
}

pub fn cstr_double(v: f64) -> String {
    cstr(&Value::Float(v), 15)
}

pub fn cstr_single(value: &Value) -> String {
    cstr(value, 7)
}
