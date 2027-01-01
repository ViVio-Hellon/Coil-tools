//! ロットから受注を引き、画面の作業へ入れる(元: `lot_service.py`・`coil_weight.py`)

use rusqlite::Connection;

use super::models::{blank, text, CalcState, OrderInfo, NO_DATA};
use super::order::expand_order;
use super::{coil_results, must};
use crate::log;
use crate::lot_lookup::Lookup;
use crate::pynum::{digit, strip, Num};
use crate::sqlite_toolkit::{fetch_all, select, Retry};
use crate::vba;

const LOG: &str = "coil_tool.lot_service";

/// Python の `str.isdigit()`(丸数字・上付きの数字も入る)
fn is_digit(c: char) -> bool {
    digit(c).is_some()
        || matches!(c, '²' | '³' | '¹' | '⁰' | '⁴'..='⁹' | '₀'..='₉' | '①'..='⑨' | '⑴'..='⑼' | '⒈'..='⒐' | '⓪' | '⓵'..='⓽' | '⓿'
                       | '❶'..='❾' | '➀'..='➈' | '➊'..='➒')
}

/// 英数字だけを通し、小文字は大文字にする
pub fn normalize_lot_no(lot: &str) -> String {
    lot.chars().filter(|c| is_digit(*c) || c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase()).collect()
}

/// 受注番号の候補。**仕掛引当と仕掛受注の両方にある番号だけ**
pub fn find_order_numbers(conn: &Connection, lot: &str) -> Vec<String> {
    if lot.is_empty() {
        return vec![];
    }
    let sql = "SELECT DISTINCT h.受注番号 AS no FROM 仕掛引当 h JOIN 仕掛受注 o ON o.受注番号 = h.受注番号 WHERE h.ロット番号 = ? ORDER BY h.受注番号";
    let rows = fetch_all(conn, sql, &[text(lot)], "find_order_numbers", Retry::default()).unwrap_or_default();
    rows.iter().map(|r| r.get("no").py_str()).collect()
}

/// コイル実績を取り込んだ日時
fn results_imported_at(conn: &Connection) -> String {
    let sql = "SELECT 取り込み日時 AS t FROM 取り込み履歴 WHERE テーブル名 = ?";
    let row = select(conn, sql, &[text(coil_results::TABLE)], &crate::sqlite_toolkit::utf8).unwrap_or_default().into_iter().next();
    row.map(|r| r.get("t").text_or_empty()).filter(|t| !t.is_empty()).unwrap_or_else(|| "まだ取り込んでいません".into())
}

/// 受注の値を画面の作業へ入れる。外径と検入数の既定値もここで入れる。受注が無ければ false。
///
/// 外径は計算する(内径 + 2 × 肉厚)。仕掛(LS4LOT)→ 実績 → 受注の外径 MAX の順
pub fn load_into(conn: &Connection, state: &mut CalcState, order_no: &str, results: bool, find: &dyn Fn(&str) -> Lookup) -> Num<bool> {
    let Some(info) = expand_order(conn, order_no)? else { return Ok(false) };
    let max = info.コイル外径_MAX.clone();
    state.order = info;
    let hit = find(&state.LOT);
    let outer = hit.outer.map(|v| (v, "仕掛(LS4LOT)の内径・肉厚"))
        .or_else(|| coil_results::outer_for(conn, &state.LOT).map(|v| (v, "実績")));
    if let Some((outer, from)) = outer {
        state.外径 = vba::fmt_f(outer, 2)?;
        state.note(format!("コイル外径は{from}から計算しました(内径 + 2 × 肉厚 = {}mm)。違うときは打ち直してください", state.外径));
    } else if max != NO_DATA {
        state.外径 = max;
        if hit.found {
            state.note("コイル外径を計算できないので受注の外径MAXを入れました(仕掛(LS4LOT)の行に内径・肉厚がありません)。違うときは打ち直してください");
        } else if results {
            // 黙って外径 MAX にしない。実績は写しなので、いつの写しかも添える
            state.note(format!("実績に無いので受注の外径MAXを入れました(実績の取り込み: {})。違うときは打ち直してください", results_imported_at(conn)));
        }
    } else if results {
        state.note(format!("実績に無く、受注の外径MAXも無いので、コイル外径を入れてください(実績の取り込み: {})", results_imported_at(conn)));
    }
    // 検入数も実績から。先に手で入れてあれば上書きしない
    if let Some(count) = coil_results::count_for(conn, &state.LOT).filter(|_| blank(&state.検入数)) {
        state.検入数 = count.to_string();
        state.note(format!("検入数は実績から入れました({count}本)。違うときは打ち直してください"));
    }
    Ok(true)
}

/// 選んだ受注を手元の仕掛受注から引き直す(計算の前)。**受注の参照値だけ**を新しくする。
/// 受注が無くなっていれば None、あれば変わった項目の説明(無ければ空)
pub fn refresh_order(conn: &Connection, state: &mut CalcState) -> Num<Option<String>> {
    let order_no = strip(&state.order.受注番号).to_string();
    if order_no.is_empty() {
        return Ok(Some(String::new()));
    }
    let Some(info) = expand_order(conn, &order_no)? else { return Ok(None) };
    let label = |name: &'static str| match name {
        "コイル外径_MAX" => "外径MAX",
        "コイル外径_目標" => "外径目標",
        "コイル外径_MIN" => "外径MIN",
        "コイル内径_目標" => "内径目標",
        other => other,
    };
    let shown = |t: &str| if t.is_empty() { "(空)".to_string() } else { t.into() };
    // 出荷日は営業納期の写しなので、同じことを2度言わない
    let changes: Vec<String> = state.order.fields().into_iter().zip(info.fields()).filter(|((name, old), (_, new))| old != new && *name != "出荷日")
        .map(|((name, old), (_, new))| format!("{}: {} → {}", label(name), shown(old), shown(new))).collect();
    if changes.is_empty() {
        return Ok(Some(String::new()));
    }
    state.order = info;
    log::info(LOG, &format!("受注 {order_no} が取り込み直しで変わりました: {}", changes.join(" / ")));
    Ok(Some(format!("受注の内容が取り込み直しで変わりました({})", changes.join("、"))))
}

/// 単重再計算: コイル1本の重さ(kg)。小数2桁で**切り捨て**。足りない項目があれば `Err(項目の名前)`
pub fn coil_weight(state: &CalcState) -> Result<String, Vec<&'static str>> {
    let OrderInfo { コイル内径_目標: inner, 受注板幅: width, 比重: gravity, .. } = &state.order;
    let all = [("内径", inner), ("外径", &state.外径), ("幅", width), ("比重", gravity)];
    let missing: Vec<_> = all.iter().filter(|(_, t)| !(vba::is_numeric_str(t) && vba::val_str(t) > 0.0)).map(|(n, _)| *n).collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    let [inner, outer, width, gravity] = all.map(|(_, t)| vba::val_str(t));
    let kg = std::f64::consts::PI / 4.0 * (outer.powi(2) - inner.powi(2)) * gravity * width / 1_000_000.0;
    Ok(must(vba::fmt_f((kg * 100.0).trunc() / 100.0, 2)))
}
