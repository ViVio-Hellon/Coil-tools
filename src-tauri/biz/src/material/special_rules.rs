//! 包装仕様No別の業務規則(元: `special_rules.py`)。増やすときはここに1件足す。並び・中身は VBA のまま

use super::models::{CalcState, FLAG_HEIGHT, FLAG_SPEC};
use crate::pynum::{strip, Num};
use crate::vba::{self, num_equal, num_in, num_text, val_str};

/// 1C1103 ｲｽﾞﾐﾒﾀﾙ。境目(780〜799)は先の条件が勝って「全面」。990 を超えたらマスタのまま
pub const IZUMI_SPEC_NO: &str = "1C1103";

pub fn pallet_type_override<'a>(spec_no: &str, outer: f64, current: &'a str) -> &'a str {
    if spec_no != IZUMI_SPEC_NO {
        current
    } else if outer < 800.0 {
        "全面"
    } else if outer <= 990.0 {
        "強度UP"
    } else {
        current
    }
}

/// 指定パレットフラグがこれなら、外径の段階表でＷを決める(1C1258)
pub const OUTER_DESIGNATION: &str = "外径指定";

/// 段と段の間(780.5 など)・700 未満・1330 超はどこにも当たらない(VBA のまま)
const OUTER_STEPS: [(f64, f64, f64); 7] = [
    (700.0, 780.0, 800.0),
    (781.0, 880.0, 900.0),
    (881.0, 980.0, 1000.0),
    (981.0, 1080.0, 1100.0),
    (1081.0, 1180.0, 1200.0),
    (1181.0, 1249.0, 1300.0),
    (1250.0, 1330.0, 1350.0),
];

/// 段階表のＷ。当たらなければ 0
pub fn pallet_width_by_outer(outer: f64) -> f64 {
    OUTER_STEPS.iter().find(|(lo, hi, _)| *lo <= outer && outer <= *hi).map_or(0.0, |s| s.2)
}

/// (総高さを出す先, いまの積数, 板厚, 板幅) → 新しい積数。変えないなら None
type Apply = fn(&mut CalcState, f64, f64, f64) -> Num<Option<f64>>;

/// (板厚, 板幅の候補, 積数)の表で決める
fn by_table(atu: f64, haba: f64, table: &[(f64, &[f64], f64)]) -> Num<Option<f64>> {
    for (a, widths, stack) in table {
        if num_equal(atu, *a)? && num_in(haba, widths)? {
            return Ok(Some(*stack));
        }
    }
    Ok(None)
}

fn shimano(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[(0.8, &[260.0], 2.0), (2.0, &[180.0], 3.0)])
}

fn sekisui(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[
        (0.25, &[43.7], 4.0), (0.3, &[49.9], 4.0),
        (0.35, &[62.3], 3.0), (0.45, &[77.3], 3.0), (0.5, &[97.2], 3.0), (0.75, &[125.0], 3.0),
        (0.95, &[156.0], 2.0), (1.2, &[194.0], 2.0),
    ])
}

/// 当たらなくても、いまの積数で総高さを出す
fn nishihara(state: &mut CalcState, stack: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    let new = by_table(atu, haba, &[(0.8, &[72.0], 4.0), (1.0, &[85.0], 3.0), (2.0, &[140.0], 3.0)])?;
    state.r.総高さ = format!("{}mm", num_text((80.0 + haba) * new.unwrap_or(stack) + 210.0));
    Ok(new)
}

fn teirado(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[(4.5, &[117.0, 130.0, 132.0, 170.0], 2.0), (4.5, &[180.0, 214.0, 260.0], 1.0)])
}

fn hitachi(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[
        (0.16, &[315.0], 1.0),
        (0.5, &[115.0], 2.0), (0.3, &[125.0], 2.0), (0.25, &[125.0], 2.0), (0.36, &[50.0], 2.0),
    ])
}

/// 幅だけで決まる
fn hatsudai(_: &mut CalcState, _: f64, _: f64, haba: f64) -> Num<Option<f64>> {
    Ok(Some(if haba <= 100.0 { 3.0 } else { 2.0 }))
}

fn logimate(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[
        (1.8, &[110.0, 108.0], 2.0), (1.8, &[107.8, 89.0, 86.0], 4.0), (1.5, &[82.0, 87.0], 5.0), (1.3, &[80.0], 5.0),
    ])
}

fn fdk(_: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    by_table(atu, haba, &[(0.3, &[34.0], 8.0), (0.25, &[50.0], 5.0), (0.5, &[65.0], 4.0)])
}

/// 上限の重量(+10%)を単重で割って切り捨てる。材質・調質は見ない
fn shimano_kanshou(state: &mut CalcState, _: f64, atu: f64, haba: f64) -> Num<Option<f64>> {
    let limit = by_table(atu, haba, &[(0.6, &[34.0], 300.0), (1.0, &[96.0, 130.0], 500.0)])?;
    let weight = val_str(&state.order.製品単重);
    match limit {
        Some(limit) if weight > 0.0 => Ok(Some(vba::round_down((limit + limit * 10.0 / 100.0) / weight)?)),
        _ => Ok(None),
    }
}

pub struct StackRule {
    pub spec_no: &'static str,
    pub customer: &'static str,
    apply: Apply,
}

pub const STACK_RULES: [StackRule; 9] = [
    StackRule { spec_no: "1C1188", customer: "ｼﾏﾉ", apply: shimano },
    StackRule { spec_no: "1C1178", customer: "積水化学工業", apply: sekisui },
    StackRule { spec_no: "1C1271", customer: "ﾆｼﾊﾗﾘｺｳ(ｶ", apply: nishihara },
    StackRule { spec_no: "1C1295", customer: "ｶ)ﾃｲﾗﾄﾞ", apply: teirado },
    StackRule { spec_no: "1C1244", customer: "ｶ)ﾋﾀﾁｷﾝｿﾞｸﾈｵﾏﾃﾘｱﾙ", apply: hitachi },
    StackRule { spec_no: "1C1277", customer: "ｶ)ﾊﾂﾀﾞｲｾｲｻｸｼﾖ", apply: hatsudai },
    StackRule { spec_no: "1C1250", customer: "ロジメイト送り梱包", apply: logimate },
    StackRule { spec_no: "1C1263", customer: "ＦＤＫ鳥取向け条割コイル", apply: fdk },
    StackRule { spec_no: "1C1254", customer: "シマノ金商", apply: shimano_kanshou },
];

fn stack_rule(spec_no: &str) -> Option<&'static StackRule> {
    STACK_RULES.iter().find(|r| r.spec_no == spec_no)
}

/// 積数の上書き。戻り値は(積数, 規則が動いたか)。**動いたら、積数が変わらなくても高さの判定は飛ばす**
pub fn apply_stack_rules(state: &mut CalcState, stack: f64, atu: f64, haba: f64) -> Num<(f64, bool)> {
    let Some(rule) = stack_rule(&state.order.包装仕様NO) else {
        return Ok((stack, false));
    };
    let new = (rule.apply)(state, stack, atu, haba)?;
    state.mark(FLAG_SPEC);
    Ok((new.unwrap_or(stack), true))
}

/// 1C1281 ﾐﾔﾏｾｲｺｳ。積数は変えず、総高さの確かめだけ出す
pub const MIYAMA_SPEC_NO: &str = "1C1281";

/// 規則か枚数指定が効いたときだけ通る、総高さの表示。角サイズはマスタの値を見る
pub fn apply_height_display_rules(state: &mut CalcState, stack: f64, haba: f64, ripla_size: &str) {
    if state.order.包装仕様NO == MIYAMA_SPEC_NO {
        state.r.総高さ = format!("{}mm", num_text((stack * val_str(ripla_size)) + (stack * haba) + 210.0));
        state.mark(FLAG_SPEC);
        state.mark(FLAG_HEIGHT);
    }
}

// ---- リプラ
pub const SHIMANO_SPEC_NO: &str = "1C1188";
/// 1C1282 ｱｲｴﾑｱｲｶﾊﾞｰ。リプラを3種類使い、チェックリストへ2行出す
pub const IMI_COVER_SPEC_NO: &str = "1C1282";
pub const IMI_COVER_FLAG: &str = "ｱｲｴﾑｱｲｶﾊﾞｰ";
pub const IMI_COIL_LENGTH: f64 = 800.0;
pub const IMI_BOTTOM_SHORT: f64 = 600.0;
pub const IMI_MIDDLE_LENGTH: f64 = 950.0;
/// 1C1297 ｺﾄﾌﾞｷｾｲﾐﾂ。最下部と間でリプラの種類が違う。2行出す
pub const KOTOBUKI_SPEC_NO: &str = "1C1297";
pub const KOTOBUKI_FLAG: &str = "ｺﾄﾌﾞｷｾｲﾐﾂ";
pub const TWO_ROW_FLAGS: [&str; 2] = [IMI_COVER_FLAG, KOTOBUKI_FLAG];

/// リプラの角サイズの上書き(1C1188)。変えないなら None
pub fn ripla_size_override(spec_no: &str, atu: f64, haba: f64) -> Num<Option<&'static str>> {
    if spec_no != SHIMANO_SPEC_NO {
        return Ok(None);
    }
    Ok(Some(if num_equal(atu, 0.8)? && num_equal(haba, 260.0)? { "40" } else { "30" }))
}

// ---- マスタ管理に出す札
pub const IZUMI_NOTE: &str = "ｲｽﾞﾐﾒﾀﾙ: パレット種類を外径の条件で決めます。\
「パレット種類_外径条件」の表は取り込みのときに自動で作ります(作れると、マスタが優先になります)";

/// その品番でプログラムが決めていること。無ければ空
pub fn program_rule_notes(spec_no: &str, size: &str, outer_table: bool) -> Vec<String> {
    let mut notes = Vec::new();
    if spec_no == IZUMI_SPEC_NO && !outer_table {
        notes.push(IZUMI_NOTE.to_string());
    }
    if let Some(rule) = stack_rule(spec_no) {
        notes.push(format!("{}: 積数を板厚・板幅で決めます", rule.customer));
    }
    let fixed = match spec_no {
        SHIMANO_SPEC_NO => "リプラの角サイズを板厚・板幅で決めます",
        MIYAMA_SPEC_NO => "ﾐﾔﾏｾｲｺｳ: 総高さの確認をプログラムで出します",
        IMI_COVER_SPEC_NO => "ｱｲｴﾑｱｲｶﾊﾞｰ: リプラを3種類使い、チェックリストを2行に分けます",
        KOTOBUKI_SPEC_NO => "ｺﾄﾌﾞｷｾｲﾐﾂ: 最下部と間でリプラ種類を分け、チェックリストを2行に分けます",
        _ => "",
    };
    if !fixed.is_empty() {
        notes.push(fixed.to_string());
    }
    if strip(size) == OUTER_DESIGNATION {
        notes.push("「外径指定」のパレットのＷは、プログラムの段階表で決めます".to_string());
    }
    notes
}
pub fn rule_tag(notes: &str) -> String {
    format!("この品番はプログラムの規則が優先されます({notes})")
}
