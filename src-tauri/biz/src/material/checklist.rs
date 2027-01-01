//! 資材発注管理チェックリスト(元: `checklist_service.py`)。計算の結果を15行の表へ積む

use rusqlite::Connection;
use serde_json::{Map, Value as J};

use super::config::ROWS;
use super::models::{blank, text, CalcState, ChecklistRow};
use super::ripla_service::ripla_size_label;
use super::special_rules::{IMI_COVER_FLAG, KOTOBUKI_FLAG};
use crate::log;
use crate::master_browse::cell;
use crate::pynum::{Num, Value};
use crate::sqlite_toolkit::{error_text, fetch_all, now_db_string, run, Retry, Row};
use crate::vba::{int_text, val_str};

/// 依頼日・提出日付
pub fn today_label() -> String {
    chrono::Local::now().format("%m/%d").to_string()
}

/// どの種類でも同じ欄
fn base_row(state: &CalcState, worker: &str) -> Num<ChecklistRow> {
    let r = &state.r;
    Ok(ChecklistRow {
        依頼日: today_label(),
        LotNo: state.LOT.clone(),
        用途名: state.order.用途名.clone(),
        // スカシとｸｰﾗｰﾌｨﾝだけ、名称を挟んで2行にする
        パレット種類: if ["スカシ", "ｸｰﾗｰﾌｨﾝ"].contains(&r.パレット種類.as_str()) {
            format!("{}{}\n{}", r.パレット種類, r.パレット名称, r.パレットサイズ)
        } else {
            format!("{}{}", r.パレット種類, r.パレットサイズ)
        },
        // 1本積みができずに分けた分も足す
        台数: int_text(state.台数値() + if blank(&r.Re_台数) { 0.0 } else { state.Re_台数値() })?,
        営業納期: state.order.営業納期.clone(),
        コイル間: r.コイル間.clone(),
        リプラサイズ: ripla_size_label(&r.リプラサイズ)?.into(),
        緩衝材: format!("{}\n{}枚", r.緩衝材, r.HB枚数),
        依頼者: worker.into(),
        ..ChecklistRow::default()
    })
}

/// 計算の結果から1行か2行を組む。2行になるのは 1C1282(リプラが3種類)と 1C1297(最下部と間で種類が違う)
pub fn build_rows(state: &mut CalcState, worker: &str) -> Num<Vec<ChecklistRow>> {
    // 最下部にリプラを敷かない品は、長さも本数も空にする(VBA と同じく、作業のほうを書き換える)
    if !blank(&state.r.長い本数) && val_str(&state.r.長い本数) == 0.0 {
        state.r.最下部長さ.clear();
        state.r.長い本数.clear();
    }
    let mut first = base_row(state, worker)?;
    let r = &state.r;
    let second = ChecklistRow { LotNo: state.LOT.clone(), リプラサイズ: first.リプラサイズ.clone(), ..ChecklistRow::default() };
    Ok(if r.特殊Flag == IMI_COVER_FLAG {
        first.リプラ長さ = format!("{}\n{}", r.最下部長さ, r.リプラ長さ);
        // ここは短い本数を足さない
        first.リプラ本数 = format!("{}\n{}", r.長い本数, int_text(val_str(&r.本数))?);
        let second = ChecklistRow {
            コイル間: r.コイル間.clone(),
            リプラ長さ: format!("{}\n{}", r.最下部長さ_短, r.IMI中間長さ),
            リプラ本数: format!("{}\n{}", r.短い本数, r.IMI中間本数),
            ..second
        };
        vec![first, second]
    } else if r.特殊Flag == KOTOBUKI_FLAG {
        first.コイル間 = r.間リプラ種類.clone();
        first.リプラ長さ = r.リプラ長さ.clone();
        first.リプラ本数 = int_text(val_str(&r.本数))?;
        let second = ChecklistRow {
            コイル間: r.最下部リプラ種類.clone(), リプラ長さ: r.最下部長さ.clone(), リプラ本数: r.長い本数.clone(), ..second
        };
        vec![first, second]
    } else {
        first.リプラ長さ = format!("{}\n{}", r.最下部長さ, r.リプラ長さ);
        // 改行より足し算が先(VBA と同じ)
        first.リプラ本数 = format!("{}\n{}", r.長い本数, int_text(val_str(&r.本数) + val_str(&r.短い本数))?);
        vec![first]
    })
}

/// 書き込みを1つのまとまりにする
pub(super) fn all_or_nothing(conn: &Connection, work: impl FnOnce() -> rusqlite::Result<()>) -> Result<(), String> {
    let done = conn.unchecked_transaction().and_then(|tx| {
        work()?;
        tx.commit()
    });
    done.map_err(|e| error_text(&e))
}

/// 指定の行へ書く(その行は入れ替え)。2行になる品は枝番 0・1
pub fn save_rows(conn: &Connection, row_no: i64, rows: &[ChecklistRow], fixed: bool) -> Result<(), String> {
    all_or_nothing(conn, || {
        run(conn, "DELETE FROM 発注チェックリスト WHERE 行番号 = ?", &[row_no.into()])?;
        for (branch, row) in rows.iter().enumerate() {
            let mut names = vec!["行番号", "枝番", "サイズ確定", "更新日時"];
            let mut values = vec![row_no.into(), (branch as i64).into(), text(if fixed { "〆" } else { "" }), now_db_string().into()];
            for (name, value) in row.fields() {
                names.push(name);
                values.push(text(value));
            }
            let marks = vec!["?"; names.len()].join(", ");
            run(conn, &format!("INSERT INTO 発注チェックリスト (\"{}\") VALUES ({marks})", names.join("\", \"")), &values)?;
        }
        Ok(())
    })?;
    log::info("coil_tool.checklist_service", &format!("チェックリスト {row_no} 行目に {} 件書きました", rows.len()));
    Ok(())
}

/// 積んである行(空の行は入らない)
pub fn load_all(conn: &Connection) -> Vec<Row> {
    fetch_all(conn, "SELECT * FROM 発注チェックリスト ORDER BY 行番号, 枝番", &[], "checklist_load", Retry::default()).unwrap_or_default()
}
/// 表の行を、画面に渡す形にする
pub fn row_json(row: &Row) -> J {
    row.0.iter().map(|(k, v)| (k.clone(), cell(v))).collect::<Map<_, _>>().into()
}
pub fn row_no(row: &Row) -> i64 {
    match row.get("行番号") {
        Value::Int(n) => *n,
        _ => 0,
    }
}

/// 行を消す。`None` なら全部
pub fn clear(conn: &Connection, row_no: Option<i64>) -> Result<(), String> {
    all_or_nothing(conn, || match row_no {
        Some(n) => run(conn, "DELETE FROM 発注チェックリスト WHERE 行番号 = ?", &[n.into()]).map(|_| ()),
        None => run(conn, "DELETE FROM 発注チェックリスト", &[]).map(|_| ()),
    })
}

/// 空いている最初の行
pub fn next_free(rows: &[Row]) -> Option<i64> {
    (1..=ROWS).find(|n| !rows.iter().any(|r| row_no(r) == *n))
}
