//! 取り込み元の列 → 手元の列の対応表(明3。元: `meisai/import_specs.py`)。
//! 取り込み元は全列 TEXT なので、変換を挟まないと `ｵｰﾀﾞｰ板丈 = 0`(実値は `'0.0'`)が引けない。

use crate::log;
use crate::pynum::{leading_number, py_float, strip, Value};

/// 取り込み元の表の名前(4ファイル共通)
pub const SOURCE_TABLE: &str = "仕掛";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conv {
    Text,
    Int,
    /// 割数。整数でなければ取り込まない
    Whole,
    /// VBA の `Val()` と同じ読み方
    Real,
}
use Conv::*;

/// (手元の列, 取り込み元の列, 変換)
pub type Spec = [(&'static str, &'static str, Conv)];

fn text(value: &Value) -> String {
    if *value == Value::Null { String::new() } else { strip(&value.py_str()).to_string() }
}

/// Python では `int()` が例外になって取り込み全体が止まる所。同じく止める(途中まで書いた分は戻る)
fn whole(v: f64) -> Value {
    if !v.is_finite() || v.abs() >= 9.2e18 {
        panic!("cannot convert float infinity to integer");
    }
    Value::Int(v.trunc() as i64)
}

/// VBA `Val()`: 空白を飛ばして、先頭から数として読める分だけ。読める所が無ければ None
fn vba_val(text: &str) -> Option<f64> {
    let plain: String = text.chars().filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{3000}'))
        .map(|c| if matches!(c, 'd' | 'D') { 'e' } else { c }).collect();
    leading_number(&plain, true)
}

/// Python の `repr(文字)`(ログの文)
fn quoted(text: &str) -> String {
    let q = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => { out.push('\\'); out.push(c); }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

impl Conv {
    /// 変換して、読めなければ列の既定の値(NOT NULL の列なので空にはしない)
    pub fn read(self, value: &Value) -> Value {
        let text = text(value);
        match self {
            Text => Value::Text(text),
            Int => py_float(&text).filter(|v| !v.is_nan()).map_or(Value::Int(0), whole),
            Real => Value::Float(vba_val(&text).unwrap_or(0.0)),
            Whole => {
                let v = if text.is_empty() { 0.0 } else { vba_val(&text).unwrap_or(0.0) };
                if v.is_finite() && v != v.trunc() {
                    log::warn("meisai.import_specs", &format!(
                        "割数が整数ではないため 0 で取り込みます(前工程実績数は画面で入れる): {}", quoted(&text)));
                    return Value::Int(0);
                }
                whole(v)
            }
        }
    }
}

const LOT: &Spec = &[
    ("ロット番号", "ﾛｯﾄ番号", Text), ("用途コード", "用途ｺｰﾄﾞ", Text), ("用途名", "用途名", Text), ("製造材質", "製造材質", Text),
    ("製造調質", "製造調質", Text), ("製造板厚", "製造板厚", Real), ("製造板幅", "製造板幅", Real), ("オーダー板厚", "ｵｰﾀﾞｰ板厚", Real),
    ("オーダー板幅", "ｵｰﾀﾞｰ板幅", Real), ("オーダー板丈", "ｵｰﾀﾞｰ板丈", Real), ("設計_設備コース", "設計_設備ｺｰｽ", Text),
    ("実績_設備コース", "実績_設備ｺｰｽ", Text),
];
const HIKI: &Spec = &[("ロット番号", "ﾛｯﾄ番号", Text), ("受注番号", "受注番号", Text), ("引当番号", "引当番号", Text)];
const ODR: &Spec = &[
    ("受注番号", "受注番号", Text), ("包装仕様NO", "包装仕様NO", Text), ("取引先名称", "取引先名称", Text), ("納入先名称", "納入先名称", Text),
];
const LS4: &Spec = &[
    ("ロット番号", "ﾛｯﾄ番号", Text), ("当工程設計_設備名", "当工程設計_設備名", Text), ("当工程設計_縦割数", "当工程設計_縦割数", Whole),
    ("当工程設計_横割数", "当工程設計_横割数", Whole), ("当工程設計_枚本数", "当工程設計_枚本数", Int), ("製造板厚", "製造板厚", Real),
    ("製造板幅", "製造板幅", Real), ("製造板丈", "製造板丈", Real),
];
/// 仕掛当工程を**実績の形式**(名前が LS4LOT 以外)から取るとき。ほかの列は既定のまま
pub const RESULTS: &Spec = &[
    ("ロット番号", "ﾛｯﾄ番号", Text), ("当工程設計_縦割数", "BOX設計_縦割数", Whole), ("当工程設計_横割数", "BOX設計_横割数", Whole),
];

pub fn spec(table: &str) -> &'static Spec {
    match table {
        "仕掛ロット" => LOT,
        "仕掛引当" => HIKI,
        "仕掛受注" => ODR,
        _ => LS4,
    }
}

/// 空の行は入れない列。第2パスから足すときの「同じもの」の決め方でもある
pub fn key(table: &str) -> &'static str {
    if table == "仕掛受注" { "受注番号" } else { "ロット番号" }
}
