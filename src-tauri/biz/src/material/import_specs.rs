//! 取り込み元のどの列を、手元のどの列に入れるか(元: `import_specs.py`)。手元の表の形は Python の `schema.sql`

use std::collections::HashSet;

use crate::pynum::{py_float, strip, Value};
use crate::sqlite_toolkit::Row;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conv {
    Text,
    /// 読めなければ 0(0 は「指定なし」)
    Real,
    Int,
    /// 空は「決めていない」のまま
    RealOrNone,
}
use Conv::*;

/// (手元の列, 取り込み元の列, 変換)
pub type Column = (&'static str, &'static str, Conv);

pub struct Spec {
    pub table: &'static str,
    pub columns: &'static [Column],
    /// 取り込み元に無くても止めない列
    pub optional: &'static [&'static str],
    /// 空なら行ごと写さない列
    pub required: &'static [&'static str],
    /// 同じ値の行は先の1行だけ(VBA は最初の1件しか見ない)
    pub unique: Option<&'static str>,
}

/// 仕掛台帳の側の表の名前(どのファイルでも同じ)
pub const LOT_SOURCE: &str = "仕掛";
pub const OUTER_CONDITION: &str = "パレット種類_外径条件";

/// 梱包資材マスタの4表(そろっていないと「古い」)と、共有にまだ無いことがある1表
pub static MASTER: [Spec; 4] = [
    Spec {
        table: "包装仕様", optional: &["最下部スペーサー", "ｺｲﾙ間は間紙入", "種類", "サイズ"], required: &["包装仕様NO"], unique: Some("包装仕様NO"),
        // 数値になりうる列も文字のまま(空・0・数でない、を分けて判定する)
        columns: &[
            ("包装仕様NO", "包装仕様NO", Text), ("納入先名称", "納入先名称", Text), ("用途名", "用途名", Text), ("パレット", "パレット", Text),
            ("サイズ", "サイズ", Text), ("種類", "種類", Text), ("リプラサイズ", "リプラサイズ", Text),
            ("コイル間スペーサー", "コイル間スペーサー", Text), ("最下部スペーサー", "最下部スペーサー", Text), ("下本数", "下本数", Text),
            ("緩衝材", "緩衝材", Text), ("コイル間は間紙入", "ｺｲﾙ間は間紙入", Text), ("梱包単位_重量", "梱包単位_重量", Text),
            ("重量範囲", "重量範囲", Text), ("梱包単位_枚数", "梱包単位_枚数", Text), ("枚数範囲", "枚数範囲", Text),
            ("梱包総高さ", "梱包総高さ", Text), ("高さ範囲", "高さ範囲", Text),
        ],
    },
    Spec {
        table: "パレット", optional: &[], required: &["種類"], unique: None,
        columns: &[
            ("種類", "種類", Text), ("巾下限", "巾下限", Real), ("巾上限", "巾上限", Real), ("丈下限", "丈下限", Real), ("丈上限", "丈上限", Real),
            ("新記号", "新記号", Text), ("W", "Ｗ", Real),
        ],
    },
    Spec {
        table: "リプラサイズ", optional: &["長さ"], required: &[], unique: None,
        columns: &[("リプラ長さ", "リプラ長さ", Real), ("長さ", "長さ", Text)],
    },
    Spec {
        table: "班員名簿", optional: &["管理番号", "苗字", "読み", "担当ライン"], required: &["名前"], unique: None,
        columns: &[
            ("管理番号", "管理番号", Text), ("苗字", "苗字", Text), ("班", "班", Text), ("名前", "名前", Text), ("読み", "読み", Text),
            ("担当ライン", "担当ライン", Text),
        ],
    },
];
pub static OPTIONAL_MASTER: Spec = Spec {
    table: OUTER_CONDITION, optional: &["順番", "備考"], required: &["包装仕様No", "パレット種類"], unique: None,
    columns: &[
        ("包装仕様No", "包装仕様No", Text), ("順番", "順番", Int), ("外径_以上", "外径_以上", RealOrNone), ("外径_以下", "外径_以下", RealOrNone),
        ("パレット種類", "パレット種類", Text), ("備考", "備考", Text),
    ],
};
pub static LOT: [Spec; 2] = [
    Spec {
        table: "仕掛引当", optional: &["出荷日"], required: &["ロット番号"], unique: None,
        columns: &[("ロット番号", "ﾛｯﾄ番号", Text), ("受注番号", "受注番号", Text), ("出荷日", "出荷日", Text)],
    },
    Spec {
        table: "仕掛受注", required: &["受注番号"], unique: Some("受注番号"),
        optional: &["コイル内径_目標", "梱包ｺｰﾄﾞ", "工場用ｺﾒﾝﾄ", "営業納期", "ｺｲﾙ外径_目標", "ｺｲﾙ外径_MIN"],
        columns: &[
            ("受注番号", "受注番号", Text), ("受注材質", "受注材質", Text), ("受注調質", "受注調質", Text), ("受注板厚", "受注板厚", Real),
            ("受注板幅", "受注板幅", Real), ("用途コード", "用途ｺｰﾄﾞ", Text), ("用途名", "用途名", Text), ("包装仕様NO", "包装仕様NO", Text),
            ("納入先名称", "納入先名称", Text), ("取引先名称", "取引先名称", Text), ("製品単重", "製品単重", Real),
            ("梱包単位_重量", "梱包単位_重量", Real), ("梱包単位_枚数", "梱包単位_枚数", Real), ("コイル外径_MAX", "ｺｲﾙ外径_MAX", Real),
            ("コイル外径_目標", "ｺｲﾙ外径_目標", Real), ("コイル外径_MIN", "ｺｲﾙ外径_MIN", Real), ("コイル内径_目標", "コイル内径_目標", Real),
            ("工場用コメント", "工場用ｺﾒﾝﾄ", Text), ("営業納期", "営業納期", Text), ("材質_比重", "材質_比重", Real), ("梱包コード", "梱包ｺｰﾄﾞ", Text),
        ],
    },
];

/// 梱包資材マスタの表(任意の表も)
pub fn master_spec(table: &str) -> Option<&'static Spec> {
    MASTER.iter().chain([&OPTIONAL_MASTER]).find(|s| s.table == table)
}
pub fn lot_spec(table: &str) -> Option<&'static Spec> {
    LOT.iter().find(|s| s.table == table)
}

pub fn text(v: &Value) -> String {
    if *v == Value::Null { String::new() } else { strip(&v.py_str()).to_string() }
}
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        other => py_float(&strip(&other.py_str()).replace(',', "")),
    }
}

impl Conv {
    fn read(self, v: &Value) -> Value {
        match self {
            Text => text(v).into(),
            Real => number(v).unwrap_or(0.0).into(),
            // Python では `int()` が例外になって取り込み全体が止まる所。同じく止める
            Int => match number(v).unwrap_or(0.0) {
                f if f.is_finite() => (f.trunc() as i64).into(),
                f => panic!("cannot convert float {} to integer", if f.is_nan() { "NaN" } else { "infinity" }),
            },
            RealOrNone => number(v).map_or(Value::Null, Value::Float),
        }
    }
}

impl Spec {
    fn has(available: &[String], src: &str) -> bool {
        available.iter().any(|a| a == src)
    }
    /// 取り込み元に無く、無いと困る列
    pub fn missing(&self, available: &[String]) -> Vec<&'static str> {
        self.columns.iter().map(|c| c.1).filter(|src| !Self::has(available, src) && !self.optional.contains(src)).collect()
    }
    /// 取り込み元に無かった列(既定値で埋めたもの)
    pub fn filled(&self, available: &[String]) -> Vec<&'static str> {
        self.columns.iter().map(|c| c.1).filter(|src| !Self::has(available, src)).collect()
    }
    pub fn at(&self, column: &str) -> usize {
        self.columns.iter().position(|c| c.0 == column).unwrap_or(0)
    }

    /// 手元の列の並びの行。鍵が空なら None
    pub fn convert(&self, row: &Row) -> Option<Vec<Value>> {
        // 同じ名前の列があれば後ろのほう(Python の `dict(zip(…))`)
        let out: Vec<Value> = self.columns.iter()
            .map(|(_, src, conv)| conv.read(row.0.iter().rev().find(|(n, _)| n == src).map_or(&Value::Null, |(_, v)| v))).collect();
        let filled = |key: &&str| !strip(&out[self.at(key)].py_str()).is_empty();
        self.required.iter().all(filled).then_some(out)
    }

    /// 鍵が重なる行は先に出てきたほうを残す。(残した行, 落とした鍵)
    pub fn drop_duplicates(&self, rows: Vec<Vec<Value>>) -> (Vec<Vec<Value>>, Vec<String>) {
        let Some(at) = self.unique.map(|k| self.at(k)) else { return (rows, vec![]) };
        let (mut seen, mut dropped) = (HashSet::new(), vec![]);
        let kept = rows.into_iter().filter(|row| {
            let key = row[at].py_str();
            let new = seen.insert(key.clone());
            if !new {
                dropped.push(key);
            }
            new
        }).collect();
        (kept, dropped)
    }
}
