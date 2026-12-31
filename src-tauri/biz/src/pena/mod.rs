//! ペナラベル(元: `modules/packing_pena_label/app`)。

use serde_json::{Map, Value as J};

use crate::pynum::Value;

// ペ2 風袋計算の中身・バーコード・ラベルの割り付け
pub mod barcode39;
pub mod label_align;
pub mod label_layout;
pub mod label_sheet;
pub mod label_sheet_master;
pub mod list_calc;
pub mod material_table;
pub mod size_extra;
pub mod size_master;
pub mod tare_calc;
pub mod tare_figure;
pub mod workflow;
mod wide_table;
// ペ1 資材重量の読み方・マスタ管理
pub mod access_bridge;
pub mod master_admin;
pub mod material_repo;
// ペ3・ペ4 指定サイズ・設定・印刷
pub mod all_size;
pub mod api;
pub mod coil_outer;
pub mod config;
pub mod csv_sample;
pub mod distribution;
pub mod form;
pub mod pages;
mod pages_admin;
pub mod record;
pub mod screen_guard;
pub mod settings;
pub mod store;

/// チップボールの選択肢 → (外径mm, 半径mm)
pub const TIP_DIAMETER: [(&str, i64, i64); 3] = [("TIP1000", 1100, 550), ("TIP950", 1000, 500), ("TIP820", 900, 450)];

/// (外径mm, 半径mm)。選んでいない・知らない名前は None
pub fn tip_diameter(tip: &str) -> Option<(i64, i64)> {
    TIP_DIAMETER.iter().find(|t| t.0 == tip).map(|t| (t.1, t.2))
}

/// Python の `html.escape(text, quote=True)`
pub fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// JSON から読んだ値を、数・文字の決まりに渡せる形へ
pub fn to_value(v: &J) -> Value {
    match v {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap_or(f64::NAN)), Value::Int),
        J::String(s) => Value::Text(s.clone()),
        other => Value::Text(crate::pyjson::dumps(other)),
    }
}

/// Python の `float(値)`(JSON から読んだ値)。読めなければ None
pub fn py_float_of(v: &J) -> Option<f64> {
    match v {
        J::Bool(b) => Some(*b as i64 as f64),
        J::Number(n) => n.as_f64(),
        J::String(s) => crate::pynum::py_float(s),
        _ => None,
    }
}

/// 文字の欄(無ければ空)
pub(crate) fn text<'a>(m: &'a Map<String, J>, key: &str) -> &'a str {
    m.get(key).and_then(J::as_str).unwrap_or("")
}

/// Python の真偽(空・0・null は偽)
pub fn truthy(v: &J) -> bool {
    match v {
        J::Array(a) => !a.is_empty(),
        J::Object(o) => !o.is_empty(),
        other => to_value(other).truthy(),
    }
}
