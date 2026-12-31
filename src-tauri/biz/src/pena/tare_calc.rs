//! 風袋(梱包資材)の重さの計算(元: `services/tare_calc.py`)。
//!
//! 式・分かれ道・丸めは Python(= VBA)と1対1。`TA` などを Single に落とす所も同じ。

use serde_json::{json, Map, Value as J};

use super::material_table::{self as M, MaterialTable};
use super::{size_master, text, tip_diameter};
use crate::pynum::{format_g, py_float, repr, strip, Num, Value};
use crate::vba_compat::{cdbl, cstr_double, cstr_single, fmt, single, val, ws_round, ws_roundup, PI};

/// チップボール1枚の厚み(mm)
pub const CHIP_THICKNESS_MM: f64 = 0.7;
/// チップボールの枚数 = 本数 + 1
pub const CHIP_EXTRA_SHEETS: f64 = 1.0;
/// 樹脂パレットの高さ(mm)。上下に1台ずつ
pub const PALLET_HEIGHT_MM: f64 = 150.0;
/// ハードボード1枚の厚み(mm)。上下に1枚ずつ
pub const HB_THICKNESS_MM: f64 = 2.35;
/// 胴巻きハードボードの巻き重ね(m)
const HB_MARGIN_M: f64 = 0.7;
/// 胴巻きハードボードの高さの補正(m)。0 = 補正しない(現場で切るため基準が無い)
const HB_BAND_CLEARANCE_M: f64 = 0.0;
const HB_MIN_HEIGHT_M: f64 = 0.05;
/// PET バンドの締め代(m)
const BAND_SLACK_M: f64 = 0.2;
const STRETCH_WRAPS: f64 = 5.0;
/// これを超えたらエサフォームは2周(m)
pub const ESA_DOUBLE_LIMIT_M: f64 = 0.82;
const PALLET_QTY: f64 = 2.0;
const PIN_COUNT: f64 = 4.0;
const HB_OCT_COUNT: f64 = 2.0;

fn n0(v: f64, pattern: &str) -> Num<String> {
    fmt(&Value::Float(v), pattern)
}

/// コイルの高さ(m)= 積高 + チップボール
pub fn get_coil_ta(coils: f64, col: f64) -> f64 {
    coils * col / 1000.0 + (coils + CHIP_EXTRA_SHEETS) * CHIP_THICKNESS_MM / 1000.0
}

/// 外周(m)
pub fn get_coil_gai(tip: &str) -> f64 {
    tip_diameter(tip).map_or(0.0, |(d, _)| d as f64 * PI / 1000.0)
}

fn get_hb_band_height(ta: f64) -> f64 {
    let h = ta - HB_BAND_CLEARANCE_M;
    if h < HB_MIN_HEIGHT_M { ta } else { h }
}

/// 1梱包ぶんの資材の重さ
#[derive(Clone, Debug, Default)]
pub struct MaterialWeights {
    pub col: f64,
    pub TA: f64,
    pub KTA: f64,
    pub TIPT: f64,
    pub PIN: f64,
    pub TIP: f64,
    pub SUT: f64,
    pub ESA: f64,
    pub HB: f64,
    pub POR: f64,
    pub PET: f64,
    pub PAR: f64,
    pub NW: f64,
    pub HU: f64,
    pub GW: f64,
    pub DRY: f64,
    pub HB_TA: f64,
    pub TempDiameter: String,
    pub HalfDiameter: String,
    pub GAI: f64,
    /// 計算式の文字(画面の「検算」)
    pub formulas: Map<String, J>,
    /// 単重・係数(数)
    pub units: Vec<(&'static str, (f64, f64))>,
    /// 単重・係数(マスタの文字のまま。計算式の欄に出す)
    pub units_raw: Vec<(&'static str, (String, String))>,
    /// マスタに無い・数でない資材
    pub missing: Vec<String>,
}

/// 単重・係数。無い・数でない資材は `missing` に足す(計算は 0 で続ける)
fn unit(table: &MaterialTable, name: &str, missing: &mut Vec<String>) -> ((f64, f64), (String, String)) {
    let (mass, coef) = table.unit_of(name);
    let number = |t: &str| py_float(strip(&t.replace(',', ""))).is_some();
    let label = if mass.is_empty() && coef.is_empty() {
        crate::log::warn("modules.packing_pena_label.app.services.tare_calc", &format!("資材マスタに存在しません: {name}"));
        Some(name.to_string())
    } else if !(number(mass) && number(coef)) {
        crate::log::warn("modules.packing_pena_label.app.services.tare_calc", &format!("資材マスタの単重・係数が数でありません: {name}"));
        Some(format!("{name}(単重「{mass}」・係数「{coef}」が数でない)"))
    } else {
        None
    };
    if let Some(l) = label.filter(|l| !missing.contains(l)) {
        missing.push(l);
    }
    ((val(&mass.into()), val(&coef.into())), (mass.into(), coef.into()))
}

impl MaterialWeights {
    fn take(&mut self, table: &MaterialTable, key: &'static str, name: &str) -> (f64, f64) {
        let (n, raw) = unit(table, name, &mut self.missing);
        self.units_raw.push((key, raw));
        self.units.push((key, n));
        n
    }

    fn put(&mut self, key: &str, text: String) {
        self.formulas.insert(key.into(), json!(text));
    }

    pub fn formula(&self, key: &str) -> &str {
        text(&self.formulas, key)
    }

    fn raw(&self, key: &str) -> (&str, &str) {
        self.units_raw.iter().find(|u| u.0 == key).map_or(("0", "0"), |u| (&u.1 .0, &u.1 .1))
    }

    /// Python の `vars(mat)` と同じ形(見本との比べに使う)
    pub fn to_json(&self) -> J {
        let units: Map<String, J> = self.units.iter().map(|(k, v)| (k.to_string(), json!([v.0, v.1]))).collect();
        let raw: Map<String, J> = self.units_raw.iter().map(|(k, v)| (k.to_string(), json!([v.0, v.1]))).collect();
        json!({
            "col": self.col, "TA": self.TA, "KTA": self.KTA, "TIPT": self.TIPT, "PIN": self.PIN, "TIP": self.TIP,
            "SUT": self.SUT, "ESA": self.ESA, "HB": self.HB, "POR": self.POR, "PET": self.PET, "PAR": self.PAR,
            "NW": self.NW, "HU": self.HU, "GW": self.GW, "DRY": self.DRY, "HB_TA": self.HB_TA,
            "TempDiameter": self.TempDiameter, "HalfDiameter": self.HalfDiameter, "GAI": self.GAI,
            "formulas": self.formulas, "units": units, "units_raw": raw, "missing": self.missing,
        })
    }
}

// ------------------------------------------------------------------ ハードボード
/// 名前で決まる固定物の本数(VBA の Select Case と同じ並び)
fn judge_hb_flag(n: f64, cb_key: &str, ob_idx: i64) -> bool {
    let by_name: &[f64] = match cb_key {
        "CheckBox1" => &[14.0],
        "CheckBox2" => &[15.0],
        "CheckBox3" => &[8.0, 7.0],
        "CheckBox4" => &[7.0, 6.0],
        "CheckBox5" | "ck_08_53" => &[11.0, 10.0],
        "CheckBox6" => &[9.0, 8.0],
        _ => &[],
    };
    by_name.contains(&n) || (matches!(ob_idx, 5 | 6 | 13 | 14) && (n == 11.0 || n == 10.0))
}

struct Hb {
    ta: f64,
    value: f64,
    formula: String,
    flag: bool,
}

fn calc_hb(table: &MaterialTable, n: f64, width: f64, tip: &str, cb_key: &str, ob_idx: i64, missing: &mut Vec<String>) -> Num<Hb> {
    let gai = get_coil_gai(tip);
    let ta = get_coil_ta(n, width);
    // 足りない資材は、ここの4つでまとめてから足す(Python と同じ順)
    let mut own = vec![];
    let hb590 = unit(table, M::MAT_HB590, &mut own).0;
    let hb530 = unit(table, M::MAT_HB530, &mut own).0;
    let hb = unit(table, M::MAT_HB, &mut own).0;
    let oct = unit(table, M::MAT_HB_OCT, &mut own).0;
    for name in own {
        if !missing.contains(&name) {
            missing.push(name);
        }
    }
    let flag = if size_master::is_extra_selection(cb_key, ob_idx) {
        // 足したサイズは名前で決められないので、巾で同じ決まりを当てる
        width == 53.5 && (n == 11.0 || n == 10.0)
    } else {
        judge_hb_flag(n, cb_key, ob_idx)
    };
    let oct_w = HB_OCT_COUNT * oct.0 * oct.1;
    let fixed = [(11.0, "HB590", hb590), (10.0, "HB530", hb530)].into_iter().find(|f| flag && width == 53.5 && n == f.0);
    let (value, formula) = if let Some((_, name, u)) = fixed {
        let v = 2.0 * u.0 * u.1 + oct_w;
        (v, format!("【ハードボード】{name}*2000 上下2枚 + 八角上下2枚\n胴巻き: 2 × {} + 八角: 2 × {} = {}",
                    n0(u.0, "0.000")?, n0(oct.0, "0.000")?, n0(v, "0.000")?))
    } else {
        let h = get_hb_band_height(ta);
        let v = (gai + HB_MARGIN_M) * h * hb.0 * hb.1 + oct_w;
        (v, format!("【ハードボード】八角上下2枚+(外周+{}mm)×コイル積高×HB単重\n2 × {} + ({} + {}) × {} × {} = {}",
                    n0(HB_MARGIN_M * 1000.0, "0")?, n0(oct.0, "0.000")?, n0(gai, "0.000")?, repr(HB_MARGIN_M),
                    n0(h, "0.000")?, n0(hb.0, "0.000")?, n0(v, "0.000")?))
    };
    Ok(Hb { ta, value, formula, flag })
}

// ------------------------------------------------------------------ NW
/// NW。小数1桁に丸めてから足す(VBA と同じ)。掛けた答えは一度 15 桁の文字にして読む
pub fn calc_nw(coils: f64, coil_no: i64, t1: f64, t2: f64, take1: bool, take2: bool) -> Num<f64> {
    let t = match coil_no {
        1 | 2 if take1 => t1,
        3 | 4 if take2 => t2,
        _ => return Ok(0.0),
    };
    Ok(val(&n0(val(&cstr_double(coils * t).into()), "0.0")?.into()))
}

/// 画面の「123.4kg」→ 数。読めなければ 0
pub fn parse_label_weight(label: &str) -> f64 {
    let s = label.replace("kg", "");
    if strip(&s).is_empty() { 0.0 } else { cdbl(&s.into()).unwrap_or(0.0) }
}

/// 何を計算するか
#[derive(Clone, Debug)]
pub struct Pack<'a> {
    pub coils: f64,
    /// 梱包の番号(1・2 = 丈1、3・4 = 丈2)
    pub coil_no: i64,
    pub width_mm: f64,
    pub tip: &'a str,
    pub cb_key: &'a str,
    pub ob_idx: i64,
    pub t1: f64,
    pub t2: f64,
    pub take1: bool,
    pub take2: bool,
}

impl Pack<'_> {
    fn t(&self) -> f64 {
        if matches!(self.coil_no, 1 | 2) { self.t1 } else { self.t2 }
    }
}

/// 1梱包ぶんの重さ一式。本数が全部空のときの扱い(NW などを消す)は呼ぶ側がする
pub fn calculate_materials(table: &MaterialTable, p: &Pack) -> Num<MaterialWeights> {
    let n = p.coils;
    let mut m = MaterialWeights { col: p.width_mm, ..Default::default() };
    m.TIPT = single((n + CHIP_EXTRA_SHEETS) * CHIP_THICKNESS_MM / 1000.0);
    m.TA = single(get_coil_ta(n, m.col));
    m.KTA = single((m.TA * 1000.0 + PALLET_HEIGHT_MM * 2.0) + HB_THICKNESS_MM * 2.0);
    let (diam, half) = tip_diameter(p.tip).unwrap_or((0, 0));
    if diam != 0 {
        (m.TempDiameter, m.HalfDiameter) = (diam.to_string(), half.to_string());
        m.GAI = get_coil_gai(p.tip);
    }
    let (diam, half_f) = (diam as f64, half as f64);
    let (ta, gai) = (m.TA, m.GAI);

    let u = m.take(table, "PIN", M::MAT_PIN);
    m.PIN = PIN_COUNT * u.0 * u.1;
    m.put("PIsiki", format!("【ピン】本数×単重\n4本 × {} = {}", n0(u.0, "0.000")?, n0(m.PIN, "0.000")?));

    let u = match M::tip_material(p.tip) {
        Some(name) => m.take(table, "TIP", name),
        None => {
            m.units.push(("TIP", (0.0, 0.0)));
            (0.0, 0.0)
        }
    };
    m.TIP = (n + CHIP_EXTRA_SHEETS) * u.0 * u.1;
    m.put("TIPsiki", format!("【チップボール】（積み本数＋1枚）×単重\n({} + 1) × {} = {}",
                             n0(n, "0")?, n0(u.0, "0.000")?, n0(m.TIP, "0.00")?));

    let u = m.take(table, "SUT", M::MAT_SUT);
    m.SUT = gai * STRETCH_WRAPS * u.0 * u.1;
    m.put("SUTsiki", format!("【ストレッチフィルム】外周5周分の長さ×単重\n{}m × 5周 × {} = {}",
                             n0(gai, "0.000")?, n0(u.0, "0.000")?, n0(m.SUT, "0.000")?));

    let u = m.take(table, "ESA", M::MAT_ESA);
    let twice = ta > ESA_DOUBLE_LIMIT_M;
    m.ESA = if twice { gai * 2.0 * u.0 * u.1 } else { gai * u.0 * u.1 };
    let wraps = if twice { 2 } else { 1 };
    m.put("ESAsiki", format!("【エサフォーム】外周の長さ×単重（{wraps}周）\n{}m × {wraps}周 × {} = {}",
                             n0(gai, "0.000")?, n0(u.0, "0.000")?, n0(m.ESA, "0.000")?));

    // 底面(mm²)だけを m² に直してから、側面(m²。高さの半分は包み代)を足す
    let u = m.take(table, "POR", M::MAT_POR);
    let side = (ta + ta / 2.0) * gai;
    let bottom = half_f * half_f * PI * 2.0 / 1_000_000.0;
    m.POR = (bottom + side) * u.0 * u.1;
    m.put("PORsiki", format!(
        "【ポリシート】表面積＝底面2枚(2×π×半径^2)＋側面(1.5×高さ×外周。高さの半分は包み代)\n\
         (底面:2×π×{half}^2mm²={}m² + 側面:1.5×{}m×{}m={}m²) × {} = {}",
        n0(bottom, "0.000")?, n0(ta, "0.000")?, n0(gai, "0.000")?, n0(side, "0.000")?, n0(u.0, "0.000")?, n0(m.POR, "0.000")?));

    let mut missing = std::mem::take(&mut m.missing);
    let hb = calc_hb(table, n, p.width_mm, p.tip, p.cb_key, p.ob_idx, &mut missing)?;
    m.missing = missing;
    m.HB = hb.value;
    m.put("HBsiki", hb.formula);

    let u = m.take(table, "PET", M::MAT_PET);
    let dou = (gai + BAND_SLACK_M) * 4.0;
    let tate = ((ta + BAND_SLACK_M) * 4.0) * 2.0 + ((diam * 4.0) * 2.0) / 1000.0;
    m.PET = (dou + tate) * u.0 * u.1;
    m.put("PETsiki", format!("【PETバンド】胴巻き4本分＋縦バンド4本分\n胴巻き:{}m + 縦バンド:{}m = {}",
                             n0(dou, "0.000")?, n0(tate, "0.000")?, n0(m.PET, "0.000")?));
    m.put("_PET_DOU", n0(dou, "0.000")?);
    m.put("_PET_TATE", n0(tate, "0.000")?);

    let u = m.take(table, "PAR", M::MAT_PAR);
    m.PAR = u.0 * u.1 * PALLET_QTY;
    m.put("PARsiki", format!("【樹脂パレット】2台\n{} × 2台 = {}", n0(u.0, "0.000")?, n0(m.PAR, "0.0")?));

    let u = m.take(table, "DRY", M::MAT_DRY);
    m.DRY = u.0 * u.1;
    m.put("DRYsiki", format!("【乾燥剤】1つ\n{} × 1つ = {}", n0(u.0, "0.000")?, n0(m.DRY, "0.000")?));

    m.NW = calc_nw(n, p.coil_no, p.t1, p.t2, p.take1, p.take2)?;
    m.HU = m.PIN + m.TIP + m.SUT + m.ESA + m.POR + m.HB + m.PET + m.PAR + m.DRY;
    m.GW = m.HU + m.NW;

    m.put("NWsiki", format!("{} × {} = {}", n0(p.t(), "0.0")?, n0(n, "0")?, n0(m.NW, "0.0")?));
    let hu: Vec<String> = [(m.PIN, "0.000"), (m.TIP, "0.000"), (m.SUT, "0.000"), (m.ESA, "0.000"), (m.POR, "0.000"),
                           (m.HB, "0.000"), (m.PAR, "0.0"), (m.PET, "0.000"), (m.DRY, "0.000")]
        .into_iter().map(|(v, f)| n0(v, f)).collect::<Num<_>>()?;
    m.put("HUsiki", hu.join("+"));
    m.put("GWsiki", format!("{}+{}", n0(m.HU, "0.000")?, n0(m.NW, "0.0")?));
    m.put("_KTA", n0(ws_roundup(m.KTA, -1)?, "0.0")?);
    m.put("_HBFlag", if hb.flag { "True" } else { "False" }.into());
    m.put("_HB_TA", n0(hb.ta, "0.000")?);
    m.HB_TA = get_hb_band_height(hb.ta);
    Ok(m)
}

/// 画面に出す数の文字
pub fn display_values(m: &MaterialWeights) -> Num<Map<String, J>> {
    let mut out = Map::new();
    for (key, v, f) in [("PI", m.PIN, "0.000"), ("TIP", m.TIP, "0.00"), ("SUT", m.SUT, "0.000"), ("ESA", m.ESA, "0.000"),
                        ("POR", m.POR, "0.000"), ("PAR", m.PAR, "0.0"), ("PET", m.PET, "0.000"), ("HB", m.HB, "0.000"),
                        ("NW", m.NW, "0.0"), ("DRY", m.DRY, "0.000"), ("HU", ws_round(m.HU, 0)?, "0.0"), ("GW", ws_round(m.GW, 0)?, "0.0")] {
        out.insert(key.into(), json!(n0(v, f)?));
    }
    Ok(out)
}

/// (NW, GW) の欄
pub fn form_values(m: &MaterialWeights) -> Num<(String, String)> {
    Ok((n0(m.NW, "0.0")?, n0(ws_round(m.GW, 0)?, "0.0")?))
}

/// 風袋計算の「計算式」の列。単重・係数はマスタの文字のまま
pub fn sheet_formulas(m: &MaterialWeights, p: &Pack) -> Num<Map<String, J>> {
    let (d, h) = (&m.TempDiameter, &m.HalfDiameter);
    let ta = cstr_single(&Value::Float(m.TA));
    let gai = cstr_double(m.GAI);
    let (esa_tag, esa_mul) = if m.TA > ESA_DOUBLE_LIMIT_M { ("[2周計算]", "*2") } else { ("[1周計算]", "") };
    let (pin, tip, sut, esa) = (m.raw("PIN"), m.raw("TIP"), m.raw("SUT"), m.raw("ESA"));
    let (por, par, pet, dry) = (m.raw("POR"), m.raw("PAR"), m.raw("PET"), m.raw("DRY"));
    let n = cstr_double(p.coils);
    let mut out = Map::new();
    let mut put = |k: &str, v: String| out.insert(k.into(), json!(v));
    put("PIN", format!("4*{}*{}", pin.0, pin.1));
    put("TIP", format!("({n}+1)*{}*{}", tip.0, tip.1));
    put("SUT", format!("{d}*{gai}/ 10 ^ 3)*5*{}*{}[約5周計算]", sut.0, sut.1));
    put("ESA", format!("{d}*{gai}/ 10 ^ 3){esa_mul}*{}*{}{esa_tag}", esa.0, esa.1));
    put("POR", format!("([({h}^2*π*2)/ 10 ^ 6]+[({ta}+{ta}/ 2)*{gai}])*{}*{}  包み分は高さの半分とする", por.0, por.1));
    put("HB", m.formula("HBsiki").into());
    put("PAR", format!("{}*2", par.0));
    put("PET", format!("[({d}*{gai}/ 10 ^ 3+0.2)*4)]+[(({ta}+0.2)*4)*2)+(({d}*4)*2) / 10 ^ 3]*{}*{}  締める時の余分を{}mmとした",
                       pet.0, pet.1, n0(BAND_SLACK_M * 1000.0, "0")?));
    put("DRY", format!("{}*1", dry.0));
    put("NW", format!("{}*{n}", cstr_double(p.t())));
    put("HU", m.formula("HUsiki").into());
    put("GW", m.formula("GWsiki").into());
    Ok(out)
}

/// 風袋計算の表の行の名前(元: `workflow.TARE_ITEMS`)と、計算式・表示値の鍵
const ROWS: [(&str, &str, &str); 12] = [
    ("ﾋﾟﾝ", "PIN", "PI"), ("ﾁｯﾌﾟﾎﾞｰﾙ", "TIP", "TIP"), ("ｽﾄﾚｯﾁﾌｨﾙﾑ", "SUT", "SUT"), ("ｴｻﾌｫｰﾑ", "ESA", "ESA"),
    ("ﾎﾟﾘｼｰﾄ", "POR", "POR"), ("ﾊｰﾄﾞﾎﾞｰﾄﾞ", "HB", "HB"), ("樹脂ﾊﾟﾚｯﾄ", "PAR", "PAR"), ("ﾍﾟｯﾄﾊﾞﾝﾄﾞ", "PET", "PET"),
    ("EX-DRY", "DRY", "DRY"), ("NW", "NW", "NW"), ("風袋", "HU", "HU"), ("GW", "GW", "GW"),
];

/// 梱包の番号 → (シートの行, 見出し)
pub fn block_of(coil_no: i64) -> (i64, &'static str) {
    match coil_no {
        1 => (1, "丈1_1梱包目:"),
        2 => (15, "丈1_2梱包目:"),
        3 => (29, "丈2_1梱包目:"),
        _ => (43, "丈2_2梱包目:"),
    }
}

/// 風袋計算の1ブロック(元: `Workflow._tare_payload`)
pub fn tare_payload(m: &MaterialWeights, p: &Pack) -> Num<J> {
    let disp = display_values(m)?;
    let formulas = sheet_formulas(m, p)?;
    let (start, title) = block_of(p.coil_no);
    let rows: Vec<J> = ROWS.iter().enumerate().map(|(i, (name, f, d))| {
        json!({"row": start + 1 + i as i64, "name": name, "value": disp[*d], "formula": formulas[*f]})
    }).collect();
    Ok(json!({
        "coilNo": p.coil_no, "startRow": start, "title": format!("{title}{}本", n0(p.coils, "0")?), "coilText": n0(p.coils, "0")?,
        "rows": rows, "display": disp, "breakdown": m.formulas,
        "huRaw": n0(m.HU, "0.000")?, "gwRaw": n0(m.GW, "0.000")?,
        "taDisplay": n0(ws_roundup(m.KTA, -1)?, "0.0")?, "coilHeightMm": n0(m.TA * 1000.0, "0.0")?, "gai": n0(m.GAI, "0.000")?,
        "tempDiameter": m.TempDiameter, "halfDiameter": m.HalfDiameter, "width": n0(m.col, "0.0")?,
        "hbFlag": m.formula("_HBFlag"), "hbTa": m.formula("_HB_TA"),
        "coilHeightHbMm": n0(m.HB_TA * 1000.0, "0.0")?, "coilHeightDiffMm": n0((m.TA - m.HB_TA) * 1000.0, "0.0")?,
        "missing": m.missing,
    }))
}

/// `%g`(6桁)
pub(crate) fn g(v: f64) -> String {
    format_g(v, 6)
}
