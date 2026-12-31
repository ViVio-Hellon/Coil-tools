//! 指定サイズの入力の状態と、入力の確かめ(ペ3。元: `models` の `FormState`・`services/validation.py`)。文言と判定の順は VBA のまま

use serde_json::{json, Map, Value as J};

use super::size_extra::py_int;
use super::size_master::take_of;
use super::{tip_diameter, to_value, truthy};
use crate::pyjson::py_str;
use crate::pynum::{int_str, py_float, strip, Value};
use crate::vba_compat::{is_numeric, to_narrow};

/// ロット番号の形。画面はこの形がそろったら自動で引く
pub const LOT_PATTERN: &str = r"^[A-Z][A-Z0-9][0-9]{2}(?:[0-9][A-Z]|[A-Z][0-9])[0-9]$";

/// 梱包 1〜4 の欄。`[0]` が 1
pub type Four = [String; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct FormState {
    /// 選んでいるサイズ(台紙の番号)。無ければ 0
    pub selected_ob: i64,
    /// 選んでいる「同時」。無ければ 0
    pub selected_cb: i64,
    /// 名前付きの「同時」(0.8mm×53.5mm)
    pub named_cb: bool,
    pub tip: String,
    pub tip_note: String,
    pub lot_no: String,
    /// LOTNO で引いた検査番号
    pub lot_kensa: String,
    pub kensa_no: String,
    pub weight1: String,
    pub weight2: String,
    pub coil_h: Four,
    pub lbl_kensa_no: String,
    pub lbl_size1: String,
    pub lbl_weight1: String,
    pub lbl_size2: String,
    pub lbl_weight2: String,
    pub nw: Four,
    pub gw: Four,
    pub ta: Four,
}

impl Default for FormState {
    fn default() -> Self {
        let e = String::new;
        Self {
            selected_ob: 0, selected_cb: 0, named_cb: false, tip: "TIP1000".into(), tip_note: e(), lot_no: e(), lot_kensa: e(),
            kensa_no: e(), weight1: e(), weight2: e(), coil_h: Four::default(), lbl_kensa_no: e(), lbl_size1: e(), lbl_weight1: e(),
            lbl_size2: e(), lbl_weight2: e(), nw: Four::default(), gw: Four::default(), ta: Four::default(),
        }
    }
}

/// `値 or ""` の文字
pub fn or_empty(v: Option<&J>) -> String {
    v.filter(|v| truthy(v)).map_or(String::new(), py_str)
}
/// `int(値 or 0)`
pub fn int_or_zero(v: Option<&J>) -> i64 {
    v.filter(|v| truthy(v)).and_then(|v| py_int(&to_value(v))).unwrap_or(0)
}

/// 番号。数として読めなければ、Python と同じく失敗にする(別のサイズとして進めない)
pub fn number(v: Option<&J>) -> Result<i64, String> {
    let Some(v) = v.filter(|v| truthy(v)) else { return Ok(0) };
    py_int(&to_value(v)).ok_or_else(|| format!("invalid literal for int() with base 10: '{}'", py_str(v)))
}

fn four_json(v: &Four) -> J {
    v.iter().enumerate().map(|(i, t)| ((i + 1).to_string(), json!(t))).collect::<Map<_, _>>().into()
}

impl FormState {
    pub fn is_cb_mode(&self) -> bool {
        self.selected_cb != 0 || self.named_cb
    }
    pub fn is_ob_mode(&self) -> bool {
        self.selected_ob != 0
    }
    pub fn any_size_selected(&self) -> bool {
        self.is_ob_mode() || self.is_cb_mode()
    }
    pub fn take1_visible(&self) -> bool {
        self.is_cb_mode() || self.is_ob_mode() && take_of(self.selected_ob) == 1
    }
    pub fn take2_visible(&self) -> bool {
        self.is_cb_mode() || self.is_ob_mode() && take_of(self.selected_ob) == 2
    }
    /// 表示中の丈の梱包の番号
    pub fn visible_slots(&self) -> Vec<usize> {
        let mut out = vec![];
        if self.take1_visible() {
            out.extend([1, 2]);
        }
        if self.take2_visible() {
            out.extend([3, 4]);
        }
        out
    }
    /// 梱包 n(1〜4)の本数。前後の空白は除く
    pub fn coil(&self, n: usize) -> &str {
        strip(&self.coil_h[n - 1])
    }
    pub fn all_coil_empty(&self) -> bool {
        (1..=4).all(|n| self.coil(n).is_empty())
    }

    /// 画面から届いた入力(`current`)を、保存してある状態に重ねる。空なら何もしない
    pub fn merge(&mut self, cur: &J) {
        let Some(cur) = cur.as_object().filter(|c| !c.is_empty()) else { return };
        (self.selected_ob, self.selected_cb) = (int_or_zero(cur.get("selectedOb")), int_or_zero(cur.get("selectedCb")));
        self.named_cb = cur.get("namedCb").is_some_and(truthy);
        if cur.contains_key("tip") {
            let picked = or_empty(cur.get("tip"));
            // 手で選び直したら、外径から選んだときの案内は消す
            if picked != self.tip {
                self.tip_note.clear();
            }
            self.tip = picked;
        }
        self.kensa_no = filter_alnum_upper(&or_empty(cur.get("kensaNo")));
        self.weight1 = filter_numeric_text(&or_empty(cur.get("weight1")));
        self.weight2 = filter_numeric_text(&or_empty(cur.get("weight2")));
        for (i, coil) in self.coil_h.iter_mut().enumerate() {
            *coil = filter_coil_text(&or_empty(cur.get("coilH").and_then(|c| c.get((i + 1).to_string()))));
        }
    }

    pub fn to_json(&self) -> J {
        json!({
            "selectedOb": self.selected_ob, "selectedCb": self.selected_cb, "namedCb": self.named_cb, "tip": self.tip,
            "tipNote": self.tip_note, "lotNo": self.lot_no, "lotKensa": self.lot_kensa, "kensaNo": self.kensa_no,
            "weight1": self.weight1, "weight2": self.weight2, "coilH": four_json(&self.coil_h), "lblKensaNo": self.lbl_kensa_no,
            "lblSize1": self.lbl_size1, "lblWeight1": self.lbl_weight1, "lblSize2": self.lbl_size2, "lblWeight2": self.lbl_weight2,
            "nw": four_json(&self.nw), "gw": four_json(&self.gw), "ta": four_json(&self.ta),
            "take1Visible": self.take1_visible(), "take2Visible": self.take2_visible(),
        })
    }

    pub fn from_json(d: &J) -> Self {
        let Some(d) = d.as_object().filter(|d| !d.is_empty()) else { return Self::default() };
        let t = |k: &str| or_empty(d.get(k));
        let four = |k: &str| -> Four { std::array::from_fn(|i| or_empty(d.get(k).and_then(|v| v.get((i + 1).to_string())))) };
        Self {
            selected_ob: int_or_zero(d.get("selectedOb")), selected_cb: int_or_zero(d.get("selectedCb")),
            named_cb: d.get("namedCb").is_some_and(truthy),
            // 保存した値が空なら、選んでいないまま
            tip: if d.contains_key("tip") { t("tip") } else { "TIP1000".into() },
            tip_note: t("tipNote"), lot_no: t("lotNo"), lot_kensa: t("lotKensa"), kensa_no: t("kensaNo"), weight1: t("weight1"),
            weight2: t("weight2"), coil_h: four("coilH"), lbl_kensa_no: t("lblKensaNo"), lbl_size1: t("lblSize1"),
            lbl_weight1: t("lblWeight1"), lbl_size2: t("lblSize2"), lbl_weight2: t("lblWeight2"), nw: four("nw"), gw: four("gw"),
            ta: four("ta"),
        }
    }
}

// ------------------------------------------------------------------ 確かめ
pub fn normalize_kensa_no(raw: &str) -> String {
    to_narrow(&raw.to_uppercase())
}

/// 検査番号の確かめ。だめなら文(最初に当たったものだけ)。3文字目は英字でも数字でもよい
pub fn validate_kensa_no(ken: &str) -> Option<String> {
    let c: Vec<char> = ken.chars().collect();
    let digits = |from: usize, n: usize| {
        let part = c.get(from.min(c.len())..(from + n).min(c.len())).unwrap_or(&[]);
        !part.is_empty() && part.iter().all(char::is_ascii_digit)
    };
    let first = c.first().copied();
    let why = if !digits(1, 1) {
        "6桁目にアルファベットが入力されています"
    } else if !digits(6, 1) {
        "1桁目にアルファベットが入力されています"
    } else if !digits(3, 4) {
        "1～4桁目にアルファベットが入力されています"
    } else if first.is_some_and(|c| is_numeric(&Value::from(c.to_string().as_str()))) {
        "7桁目に数字が入力されています"
    } else if !c.get(2).is_some_and(|c| c.is_ascii_digit() || c.is_ascii_uppercase()) {
        "5桁目に英字・数字以外が入力されています"
    } else if !first.is_some_and(|c| c.is_ascii_uppercase()) {
        "7桁目にアルファベット以外が入力されています"
    } else if c.len() != 7 {
        return Some(format!("検査NOは7桁です({}桁入力されています)", c.len()));
    } else {
        return None;
    };
    Some(format!("検査NOが7桁入力されていない\nもしくは{why}"))
}

/// いま使う丈の (丈, 重量の欄)
fn used_weights(st: &FormState) -> Vec<(i64, &str)> {
    if st.is_cb_mode() {
        vec![(1, &st.weight1), (2, &st.weight2)]
    } else if st.is_ob_mode() {
        let take = take_of(st.selected_ob);
        vec![(take, if take == 1 { &st.weight1 } else { &st.weight2 })]
    } else {
        vec![]
    }
}

pub fn check_weight_inputs(st: &FormState) -> Option<String> {
    let take = if st.is_ob_mode() { take_of(st.selected_ob) } else { 0 };
    if take == 1 && st.weight1.is_empty() {
        return Some("重量入力がありません　丈1".into());
    }
    if take == 2 && st.weight2.is_empty() {
        return Some("重量入力がありません　丈2".into());
    }
    if st.is_cb_mode() && (st.weight1.is_empty() || st.weight2.is_empty()) {
        return Some("重量入力がありません　丈1　or　丈2".into());
    }
    used_weights(st).into_iter().find(|(_, v)| weight_number(v).is_none())
        .map(|(take, v)| format!("重量が数になっていません　丈{take}(「{v}」)。0 より大きい数で入れてください"))
}

/// 重量の欄・ラベルの重量を数に。0 以下・読めないなら None
pub fn weight_number(text: &str) -> Option<f64> {
    let s = to_narrow(text).replace("kg", "").replace(',', "");
    let s = strip(&s);
    py_float(s).filter(|n| !s.is_empty() && *n > 0.0)
}

/// チップボール → サイズ の順に確かめる
pub fn validate_settings(st: &FormState) -> Option<&'static str> {
    if tip_diameter(&st.tip).is_none() {
        return Some("チップボールチェックがありません");
    }
    (!st.any_size_selected()).then_some("コイルサイズが選択されていません")
}

// ------------------------------------------------------------------ 入力の制限
/// 英数字だけ残す。小文字は大文字に
pub fn filter_alnum_upper(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}
/// 数でなければ空(打ち始めの「-」は残す)
pub fn filter_numeric_text(raw: &str) -> String {
    if raw == "-" || is_numeric(&raw.into()) { raw.into() } else { String::new() }
}
/// 本数。整数の文字にそろえる。整数でなければ空
pub fn filter_coil_text(raw: &str) -> String {
    if !is_numeric(&raw.into()) {
        return String::new();
    }
    py_float(&to_narrow(raw).replace(',', "")).filter(|n| n.fract() == 0.0 && *n >= 0.0)
        .and_then(|n| int_str(n).ok()).unwrap_or_default()
}
