//! 計算の入れ物(元: `models.py`)。VBA のフォーム1画面ぶんを、同じ受け渡しの形で持つ

use std::collections::BTreeSet;

use serde_json::{json, Map, Value as J};

use crate::pyjson::py_str;
use crate::pynum::Value;
use crate::sqlite_toolkit::Row;
use crate::vba;

// 色 ── どの決まりで決まったか(現場が見て判断に使う)
pub const FLAGS: [&str; 7] = [FLAG_WEIGHT, FLAG_COUNT, FLAG_HEIGHT, FLAG_SPEC, FLAG_NO_SINGLE, FLAG_SINGLE_SPLIT, FLAG_SPACER_DIFFERS];
pub const FLAG_WEIGHT: &str = "weight";
pub const FLAG_COUNT: &str = "count";
pub const FLAG_HEIGHT: &str = "height";
pub const FLAG_SPEC: &str = "spec";
pub const FLAG_NO_SINGLE: &str = "no_single";
pub const FLAG_SINGLE_SPLIT: &str = "single_split";
pub const FLAG_SPACER_DIFFERS: &str = "spacer_differs";

/// 「指定が無い」を表す文字
pub const NO_DATA: &str = "データなし";

/// 文字だけの入れ物を作る。`fields()` は見本との比べ・画面への受け渡しに使う
macro_rules! text_struct {
    ($(#[$doc:meta])* $name:ident { $($field:ident),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Default, PartialEq)]
        pub struct $name { $(pub $field: String),+ }

        impl $name {
            pub const NAMES: &'static [&'static str] = &[$(stringify!($field)),+];

            pub fn fields(&self) -> Vec<(&'static str, &str)> {
                vec![$((stringify!($field), self.$field.as_str())),+]
            }

            /// 名前で入れる。知らない名前なら false
            pub fn set(&mut self, name: &str, value: impl Into<String>) -> bool {
                match name {
                    $(stringify!($field) => self.$field = value.into(),)+
                    _ => return false,
                }
                true
            }
        }
    };
}

text_struct! {
    /// 受注1件ぶん。数量も**文字のまま**持つ(空と 0 と「データなし」を分けるため)
    OrderInfo {
        受注番号, 受注材質, 受注調質, 受注板厚, 受注板幅, 用途コード, 用途名, 包装仕様NO, 納入先名称, 取引先名称,
        製品単重, 梱包単位_重量, 梱包単位_枚数, コイル外径_MAX, コイル外径_目標, コイル外径_MIN, コイル内径_目標,
        工場用コメント, 営業納期, 比重, 梱包コード, 出荷日,
    }
}

text_struct! {
    /// チェックリストの1行(文字のまま)
    ChecklistRow {
        依頼日, LotNo, 用途名, パレット種類, 台数, 営業納期, コイル間, リプラ長さ, リプラ本数, リプラサイズ, 緩衝材, 依頼者, 入荷日,
    }
}

text_struct! {
    /// 包装仕様マスタの1行
    PackagingSpec {
        包装仕様NO, 納入先名称, 用途名, パレット, サイズ, 種類, リプラサイズ, コイル間スペーサー, 最下部スペーサー,
        下本数, 緩衝材, コイル間は間紙入, 梱包単位_重量, 重量範囲, 梱包単位_枚数, 枚数範囲, 梱包総高さ, 高さ範囲,
    }
}

impl PackagingSpec {
    pub fn from_row(row: &Row) -> Self {
        let mut spec = Self::default();
        for name in Self::NAMES {
            spec.set(name, row.get(name).text_or_empty());
        }
        spec
    }
}

/// パレットマスタの1行
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PalletRow {
    pub 種類: String,
    pub 巾下限: f64,
    pub 巾上限: f64,
    pub 丈下限: f64,
    pub 丈上限: f64,
    pub 新記号: String,
    pub W: f64,
}

impl PalletRow {
    pub fn from_row(row: &Row) -> Self {
        let num = |name: &str| vba::val(row.get(name));
        Self {
            種類: row.get("種類").text_or_empty(),
            巾下限: num("巾下限"),
            巾上限: num("巾上限"),
            丈下限: num("丈下限"),
            丈上限: num("丈上限"),
            新記号: row.get("新記号").text_or_empty(),
            W: num("W"),
        }
    }
}

text_struct! {
    /// 計算で埋まる欄。まとめて消せるように1つにしてある
    Results {
        パレット種類, パレット名称, パレットサイズ, PFlag, 特殊Flag, 積数, 台数, Re_積数, Re_積数_割, Re_台数, 総高さ,
        コイル間, リプラサイズ, 最下部本数, 最下部長さ, 最下部長さ_短, 長い本数, 短い本数, リプラ長さ, 本数, 緩衝材,
        HB枚数, 間リプラ種類, 最下部リプラ種類, IMI中間長さ, IMI中間本数, TotalC,
    }
}

/// フォーム1画面ぶん。`r` が計算で埋まる欄
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CalcState {
    pub LOT: String,
    pub 検入数: String,
    pub 外径: String,
    pub order: OrderInfo,
    pub 候補: Vec<String>,
    pub 単重再計算: String,
    pub r: Results,
    pub flags: BTreeSet<&'static str>,
    /// 計算を続けられなかった理由・知らせ
    pub messages: Vec<String>,
    /// 計算した時点の「取り込みの世代」
    pub 世代: String,
}

impl CalcState {
    /// 控え・Python に渡す形(Python の `dataclasses.asdict` と同じ欄)
    pub fn to_json(&self) -> J {
        let texts = |all: Vec<(&'static str, &str)>| all.into_iter().map(|(k, v)| (k.to_string(), J::from(v))).collect::<Map<_, _>>();
        let mut out = texts(self.r.fields());
        out.extend(texts(vec![("LOT", &self.LOT), ("検入数", &self.検入数), ("外径", &self.外径), ("単重再計算", &self.単重再計算), ("世代", &self.世代)]));
        out.insert("order".into(), texts(self.order.fields()).into());
        out.insert("候補".into(), json!(self.候補));
        out.insert("flags".into(), json!(self.flags));
        out.insert("messages".into(), json!(self.messages));
        out.into()
    }
    /// 控えから作り直す。**知らない欄は捨てる**(版が変わっても読める)
    pub fn from_json(v: &J) -> Self {
        let mut out = Self::default();
        let list = |v: &J| v.as_array().into_iter().flatten().map(py_str).collect::<Vec<_>>();
        for (k, v) in v.as_object().into_iter().flatten() {
            match k.as_str() {
                "order" => v.as_object().into_iter().flatten().for_each(|(k, v)| {
                    out.order.set(k, py_str(v));
                }),
                "候補" => out.候補 = list(v),
                "messages" => out.messages = list(v),
                "flags" => out.flags = FLAGS.into_iter().filter(|f| list(v).iter().any(|x| x == f)).collect(),
                "LOT" => out.LOT = py_str(v),
                "検入数" => out.検入数 = py_str(v),
                "外径" => out.外径 = py_str(v),
                "単重再計算" => out.単重再計算 = py_str(v),
                "世代" => out.世代 = py_str(v),
                name => {
                    out.r.set(name, py_str(v));
                }
            }
        }
        out
    }

    pub fn mark(&mut self, flag: &'static str) {
        self.flags.insert(flag);
    }

    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }

    /// 知らせを足す(同じ文は1回だけ)
    pub fn note(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.messages.contains(&message) {
            self.messages.push(message);
        }
    }

    /// 計算で埋まる欄・印・知らせを消す(入力は残す)。**消し方はここ1か所**
    pub fn clear_results(&mut self, keep_stack: bool) {
        let stack = std::mem::take(&mut self.r.積数);
        self.r = Results::default();
        self.flags.clear();
        self.messages.clear();
        self.世代.clear();
        if keep_stack {
            self.r.積数 = stack;
        }
    }

    pub fn soft_clear(&mut self) {
        self.clear_results(false);
    }

    /// 入力ごと消す(LotNo を打ち直したとき)
    pub fn form_clear(&mut self) {
        self.soft_clear();
        self.検入数.clear();
        self.外径.clear();
        self.単重再計算.clear();
        self.order = OrderInfo::default();
        self.候補.clear();
    }

    pub fn 積数値(&self) -> f64 {
        vba::val_str(&self.r.積数)
    }
    pub fn 台数値(&self) -> f64 {
        vba::val_str(&self.r.台数)
    }
    pub fn Re_台数値(&self) -> f64 {
        vba::val_str(&self.r.Re_台数)
    }
    pub fn 検入数値(&self) -> f64 {
        vba::val_str(&self.検入数)
    }
    pub fn 外径値(&self) -> f64 {
        vba::val_str(&self.外径)
    }
}

/// 空白だけも「空」(Python の `not str(x).strip()`)
pub(crate) fn blank(s: &str) -> bool {
    crate::pynum::strip(s).is_empty()
}

pub(crate) fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}
