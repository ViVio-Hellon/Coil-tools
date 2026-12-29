//! 受注番号から計算に要る値を出す(元: `lot_service.expand_order`)。
//!
//! VBA の実績との照合に要るので 資1 と一緒に移した。外径・検入数を実績から入れる所(`load_into`)は 資3。

use rusqlite::Connection;

use super::models::{text, OrderInfo, NO_DATA};
use crate::pynum::{repr, strip, Num, Value};
use crate::sqlite_toolkit::{fetch_one, Retry};
use crate::vba;

/// 包装仕様NO は先頭6文字だけを使う
const SPEC_NO_LENGTH: usize = 6;

/// 0 なら「データなし」。小数は落とさない
fn or_no_data(v: f64) -> String {
    if v == 0.0 { NO_DATA.into() } else { vba::num_text(v) }
}

/// 受注を引く。無ければ None
pub fn expand_order(conn: &Connection, order_no: &str) -> Num<Option<OrderInfo>> {
    let order_no = strip(order_no);
    if order_no.is_empty() {
        return Ok(None);
    }
    let sql = "SELECT * FROM 仕掛受注 WHERE 受注番号 = ?";
    let Some(row) = fetch_one(conn, sql, &[text(order_no)], "expand_order", Retry::default()) else {
        return Ok(None);
    };
    let get = |name: &str| row.0.iter().find(|(n, _)| n == name).map_or(Value::Text(String::new()), |(_, v)| v.clone());
    let s = |name: &str| get(name).py_str();
    let n = |name: &str| or_no_data(vba::val(row.get(name)));
    let ratio = vba::val(row.get("材質_比重"));
    let mut info = OrderInfo {
        受注番号: s("受注番号"),
        受注材質: s("受注材質"),
        受注調質: s("受注調質"),
        受注板厚: vba::fmt(row.get("受注板厚"), 3)?,
        受注板幅: vba::fmt(row.get("受注板幅"), 1)?,
        用途コード: s("用途コード"),
        用途名: s("用途名"),
        包装仕様NO: s("包装仕様NO").chars().take(SPEC_NO_LENGTH).collect(),
        納入先名称: s("納入先名称"),
        取引先名称: s("取引先名称"),
        製品単重: vba::fmt(row.get("製品単重"), 2)?,
        梱包単位_重量: n("梱包単位_重量"),
        梱包単位_枚数: n("梱包単位_枚数"),
        コイル外径_MAX: n("コイル外径_MAX"),
        コイル外径_目標: n("コイル外径_目標"),
        コイル外径_MIN: n("コイル外径_MIN"),
        コイル内径_目標: n("コイル内径_目標"),
        工場用コメント: s("工場用コメント"),
        営業納期: s("営業納期"),
        比重: if ratio == ratio.trunc() { vba::int_text(ratio)? } else { repr(ratio) },
        梱包コード: s("梱包コード"),
        出荷日: String::new(),
    };
    info.出荷日 = info.営業納期.clone();
    Ok(Some(info))
}
