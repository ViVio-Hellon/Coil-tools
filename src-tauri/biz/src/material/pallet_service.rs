//! パレット種類とパレット(元: `pallet_service.py`)

use rusqlite::Connection;

use super::models::{blank, text, CalcState, PackagingSpec, PalletRow};
use super::{outer_condition, special_rules};
use crate::pynum::Num;
use crate::sqlite_toolkit::{fetch_all, fetch_one, Retry};
use crate::vba;

pub const REASON_SPEC_NOT_FOUND: &str = "spec_not_found";
pub const REASON_NO_PALLET: &str = "no_pallet_fits";

/// 収まるパレットが無ければ計算を断る種類(現場の決定。ﾎｲｰﾙだけ)
pub const REFUSE_WITHOUT_PALLET: [&str; 1] = ["ﾎｲｰﾙ"];
/// 巾と丈の両方を見る種類
const TYPES_WIDTH_AND_LENGTH: [&str; 2] = ["スカシ", "全面"];
/// 巾だけを見る種類(2024.3.4 の暫定仕様)
const TYPE_STRENGTH_UP: &str = "強度UP";

pub fn get_spec(conn: &Connection, spec_no: &str) -> Option<PackagingSpec> {
    if spec_no.is_empty() {
        return None;
    }
    let sql = "SELECT * FROM 包装仕様 WHERE 包装仕様NO = ?";
    fetch_one(conn, sql, &[text(spec_no)], "get_spec", Retry::default()).map(|r| PackagingSpec::from_row(&r))
}

/// パレット種類を決める。指定パレットフラグ・特殊フラグも立てる
pub fn pallet_type(conn: &Connection, state: &mut CalcState) {
    let spec_no = state.order.包装仕様NO.clone();
    if spec_no.is_empty() {
        return;
    }
    let Some(spec) = get_spec(conn, &spec_no) else {
        state.note(format!("包装仕様No {spec_no} がマスタに登録されていません"));
        return;
    };
    if !spec.サイズ.is_empty() {
        state.r.PFlag = spec.サイズ;
    }
    if !spec.種類.is_empty() {
        state.r.特殊Flag = spec.種類;
    }
    // 外径の条件は最後に効かせる(先に入れるとマスタの値で元に戻る)
    state.r.パレット種類 = outer_condition::decide(conn, &spec_no, state.外径値(), &spec.パレット);
}

fn load_pallets(conn: &Connection, kind: &str) -> Vec<PalletRow> {
    let sql = "SELECT * FROM パレット WHERE 種類 = ?";
    let rows = fetch_all(conn, sql, &[text(kind)], "load_pallets", Retry::default()).unwrap_or_default();
    rows.iter().map(PalletRow::from_row).collect()
}

fn fits(row: &PalletRow, kind: &str, outer: f64) -> bool {
    let width = row.巾下限 <= outer && outer <= row.巾上限;
    if TYPES_WIDTH_AND_LENGTH.contains(&kind) {
        width && row.丈下限 <= outer && outer <= row.丈上限
    } else if kind == TYPE_STRENGTH_UP {
        width
    } else {
        row.W >= outer                                 // 上下限の設定が無いのでＷだけ
    }
}

/// パレット(新記号)を決める。使える行のうちＷがいちばん小さいもの
pub fn pallet_size(conn: &Connection, state: &mut CalcState) -> Num<()> {
    let kind = state.r.パレット種類.clone();
    if kind.is_empty() {
        return Ok(());
    }
    let outer = state.外径値();
    let rows = load_pallets(conn, &kind);
    let smallest = rows.iter().filter(|r| fits(r, &kind, outer)).map(|r| r.W).reduce(f64::min);
    let Some(smallest) = smallest else {
        state.note(format!("外径 {} が収まる「{kind}」のパレットがマスタにありません", vba::fmt_f(outer, 2)?));
        return Ok(());
    };
    // 同じＷの行が複数あれば最後の行(VBA は全行を走って最後に当たったものを採る)
    choose(state, &rows, smallest)?;
    apply_designated_pallet(state, &rows, outer)
}

fn choose(state: &mut CalcState, rows: &[PalletRow], width: f64) -> Num<()> {
    if let Some(row) = rows.iter().rev().find(|r| r.W == width) {
        state.r.パレット名称 = row.新記号.clone();
        state.r.パレットサイズ = vba::int_text(row.W)?;
    }
    Ok(())
}

/// 指定パレットフラグによる上書き。数ならそのＷ、「外径指定」なら段階表。最小の選び方より強い
fn apply_designated_pallet(state: &mut CalcState, rows: &[PalletRow], outer: f64) -> Num<()> {
    let flag = state.r.PFlag.clone();
    if flag.is_empty() {
        return Ok(());
    }
    let target = if vba::is_numeric_str(&flag) {
        vba::val_str(&flag)
    } else if flag == special_rules::OUTER_DESIGNATION {
        let width = special_rules::pallet_width_by_outer(outer);
        if width <= 0.0 {
            crate::log::info("coil_tool.pallet_service",
                             &format!("外径指定の段に当たりませんでした: 外径={}", crate::pynum::repr(outer)));
            return Ok(());
        }
        width
    } else {
        return Ok(());                                 // 決まりの無い指定
    };
    choose(state, rows, target)
}

/// 収まるパレットが無く、計算を断るべきか
pub fn refuse_without_pallet(state: &CalcState) -> bool {
    REFUSE_WITHOUT_PALLET.contains(&state.r.パレット種類.as_str()) && blank(&state.r.パレット名称)
}
