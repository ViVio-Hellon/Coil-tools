//! 手元に取り込んだ仕掛台帳の引き方(明4。元: `meisai/lot_repo.py`)。読むだけ。

use rusqlite::Connection;

use crate::local_db::{int, row};
use crate::log;
use crate::pynum::{strip, Value};
use crate::sqlite_toolkit::{fetch_all, Retry, Row};
use crate::vba;

const NAME: &str = "meisai.lot_repo";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lot {
    pub lot_no: String,
    pub yoto_code: String,
    pub yoto_name: String,
    pub zaishitsu: String,
    pub choshitsu: String,
    pub seizou_thickness: f64,
    pub seizou_width: f64,
    pub odr_thickness: f64,
    pub odr_width: f64,
    pub sekkei_course: String,
    pub jisseki_course: String,
    pub tate_wari: i64,
    pub yoko_wari: i64,
}

impl Lot {
    /// 前工程実績数 = 縦割数 × 横割数
    pub fn zen_kotei(&self) -> i64 {
        self.tate_wari * self.yoko_wari
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Order {
    pub order_no: String,
    pub spec_no: String,
    pub customer: String,
    pub deliver_to: String,
}

fn find_lot(conn: &Connection, lot_no: &str) -> Option<Lot> {
    let of = |table: &str, caller: &str| row(conn, &format!(
        "SELECT * FROM {table} WHERE ロット番号 = ? AND オーダー板丈 = 0 ORDER BY 管理番号 LIMIT 1"), &[lot_no.into()], caller);
    let found = of("仕掛ロット", "lot_repo.find_lot").or_else(|| {
        // 通り終えたコイルは仕掛ロットから外れる。実績の形式から取り込んだ控えを見る
        let found = of("仕掛ロット_実績", "lot_repo.find_lot(実績)")?;
        log::info(NAME, &format!("find_lot: 仕掛ロットに無いので実績の控えから引きました ロット番号={lot_no}"));
        Some(found)
    })?;
    // 当工程に無ければ (0, 0)。前工程実績数が0になり、利用者が手で入れる
    let (tate_wari, yoko_wari) = row(conn,
        "SELECT 当工程設計_縦割数, 当工程設計_横割数 FROM 仕掛当工程 WHERE ロット番号 = ? ORDER BY 管理番号 LIMIT 1",
        &[lot_no.into()], "lot_repo.find_warisu")
        .map_or((0, 0), |r| (int(r.get("当工程設計_縦割数")), int(r.get("当工程設計_横割数"))));
    let text = |k: &str| found.get(k).text_or_empty();
    let val = |k: &str| vba::val(found.get(k));
    Some(Lot {
        lot_no: lot_no.into(),
        yoto_code: text("用途コード"), yoto_name: text("用途名"), zaishitsu: text("製造材質"), choshitsu: text("製造調質"),
        seizou_thickness: val("製造板厚"), seizou_width: val("製造板幅"), odr_thickness: val("オーダー板厚"), odr_width: val("オーダー板幅"),
        sekkei_course: text("設計_設備コース"), jisseki_course: text("実績_設備コース"),
        tate_wari, yoko_wari,
    })
}

fn find_order(conn: &Connection, order_no: String) -> Order {
    let found = row(conn, "SELECT 包装仕様NO, 取引先名称, 納入先名称 FROM 仕掛受注 WHERE 受注番号 = ? ORDER BY 管理番号 LIMIT 1",
                    &[order_no.as_str().into()], "lot_repo.find_spec_no").unwrap_or_else(|| Row(vec![]));
    let text = |k: &str| found.get(k).text_or_empty();
    Order { spec_no: text("包装仕様NO"), customer: text("取引先名称"), deliver_to: text("納入先名称"), order_no }
}

/// ロット番号1本で全部引く。無ければ理由の文
pub fn search(conn: &Connection, lot_no: &str) -> Result<(Lot, Vec<Order>), String> {
    let lot_no = strip(lot_no).to_uppercase();
    if lot_no.is_empty() {
        return Err("ロット番号を入力してください。".into());
    }
    let lot = find_lot(conn, &lot_no).ok_or("該当するﾛｯﾄ情報が見つかりません。")?;
    // 初出順(取り込み順 = 元の物理順)
    let nos = fetch_all(conn, "SELECT 受注番号 FROM 仕掛引当 WHERE ロット番号 = ? AND 受注番号 <> '' GROUP BY 受注番号 ORDER BY MIN(管理番号)",
                        &[Value::Text(lot_no)], "lot_repo.find_order_nos", Retry::default()).unwrap_or_default();
    let orders = nos.iter().map(|r| find_order(conn, r.get("受注番号").py_str())).collect();
    Ok((lot, orders))
}
