//! 梱包明細表の紙面(明2・明4。元: `meisai/report.py` `printing.py`)。HTML の文字列を作るだけ。
//!
//! 見た目(CSS)と紙面の仕掛け(JS)は `report/` に置いた。紙の寸法から計算した値も、そこに入っている
//! (元の値と式は `report.py`。直すときは両方を直し、`tools/rust_routes.py` で同じことを確かめる)

use serde_json::json;

use crate::markdown::escape;
use crate::pyjson::dumps;
use crate::vba;

const SHEET_ROWS: usize = 15;
const CLOSE_BUTTON: &str = include_str!("report/close_button.html");

/// 出力済みの1枚
#[derive(Debug, Clone, Default)]
pub struct Slip {
    pub lot: String,
    pub no: i64,
    pub keys: Vec<String>,
    pub weights: Vec<f64>,
    pub hand_size: String,
    pub hand_lotno: String,
}

/// 条番号キー `丈-条`。読めなければ None
pub fn parse_key(key: &str) -> Option<(i64, i64)> {
    let (jou, suji) = key.split_once('-')?;
    let int = |t: &str| {
        let t = crate::pynum::strip(t);
        let plain: Option<String> = t.char_indices().map(|(i, c)| match crate::pynum::digit(c) {
            Some(d) => Some((b'0' + d) as char),
            None if i == 0 && (c == '-' || c == '+') => Some(c),
            None => None,
        }).collect();
        plain?.parse().ok()
    };
    Some((int(jou)?, int(suji)?))
}

impl Slip {
    /// VBA のシート名と同じ形
    pub fn name(&self) -> String {
        format!("{}-No{}", self.lot, self.no)
    }

    /// 紙に出る行(副番, 重量)。読めない副番は重量を空にして行を残す
    fn row(&self, i: usize) -> (&str, String) {
        let Some(key) = self.keys.get(i) else { return ("", String::new()) };
        let Some((jou, _)) = parse_key(key) else { return (key, String::new()) };
        let weight = usize::try_from(jou - 1).ok().and_then(|j| self.weights.get(j)).copied().unwrap_or(0.0);
        (key, format!("{}Kg", vba::fmt_f(weight, 1).unwrap_or_default()))
    }

    /// 明細1面(VBA `BuildOneSheet`・`WriteData`)
    /// `edit` は行の番号。渡すと「寸法」「検番」の行へ、紙面の上で書き足せる
    fn html(&self, qa: &str, edit: Option<i64>) -> String {
        let hand = |field: &str, value: &str, hint: &str| match edit {
            None => escape(value),
            Some(id) => format!("<span class=\"edit\" contenteditable=\"true\" spellcheck=\"false\" data-edit=\"{id}.{field}\" \
                                 data-placeholder=\"{hint}\">{}</span>", escape(value)),
        };
        let mut out = format!(
            "<table class=\"meisai\"><colgroup><col><col><col><col><col><col></colgroup><tbody>\
             <tr class=\"r-title\"><td colspan=\"4\">{}  梱包明細表</td>\
             <td colspan=\"2\" class=\"qa\"><span class=\"qa-text\">{}</span></td></tr>\
             <tr class=\"r-label\"><td class=\"cap\">種類質別\n寸法\n検番</td>\
             <td colspan=\"2\" class=\"hand\"><span class=\"hl\"></span><span class=\"hl\">{}</span><span class=\"hl\">{}</span></td>\
             <td class=\"paste\">小ラベル添付</td><td colspan=\"2\"></td></tr>\
             <tr class=\"r-head\"><td colspan=\"3\">コイル副番</td><td colspan=\"3\" class=\"w\">重量(Kg)</td></tr>",
            escape(&self.name()), escape(qa), hand("size", &self.hand_size, "サイズ"), hand("lotno", &self.hand_lotno, "LOTNO"));
        // 行数は必ず15行(VBA は空行も枠だけ引く)
        for i in 0..SHEET_ROWS {
            let (key, weight) = self.row(i);
            out += &format!("<tr class=\"r-data\"><td colspan=\"3\">{}</td><td colspan=\"3\">{weight}</td></tr>", escape(key));
        }
        out + "</tbody></table>"
    }
}

/// テストモードの札(画面だけ。紙には出ない)
pub fn test_mode_badge(on: bool) -> &'static str {
    if on { include_str!("report/test_mode.html") } else { "" }
}

fn sheet(slip: &Slip, qa: &str, edit: Option<i64>) -> String {
    format!("<div class=\"sheet\"><div class=\"page\"><div class=\"half\">{}</div><div class=\"half blank\"></div></div></div>", slip.html(qa, edit))
}

/// 紙面の1ページ(HTML)。`bar` は上に出す帯
fn document(title: &str, sheets: &[String], script: &str, notice: &str, badge: &str, bar: &str) -> String {
    let hidden = if notice.is_empty() { " hidden" } else { "" };
    format!(
        "<!DOCTYPE html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\"><title>{} 梱包明細表</title>\
         <style>@page {{ size: A4 landscape; margin: 0mm; }}\n{}\n{}\n{}</style></head><body>{badge}{}\
         <p class=\"screen-only notice\" id=\"reportNotice\"{hidden}>{}</p>\
         <p class=\"editbar\">{bar}</p>{}{script}</body></html>",
        escape(title), include_str!("report/base.css"), include_str!("report/edit.css"), include_str!("report/meisai.css"),
        include_str!("report/print_hint.html"), escape(notice), sheets.join("\n"))
}

/// 出力した明細の紙面(書き足せる)。`slips` は(行の番号, 紙, 身元)
pub fn output_page(slips: &[(i64, Slip, String)], qa: &str, notice: &str, badge: &str, edit_url: &str) -> String {
    let sheets: Vec<String> = slips.iter().map(|(id, s, _)| sheet(s, qa, Some(*id))).collect();
    let marks: Vec<&str> = slips.iter().map(|s| s.2.as_str()).filter(|m| !m.is_empty()).collect();
    let script = include_str!("report/edit.js.html").replace("__URL__", &dumps(&json!(edit_url)))
        + &include_str!("report/qa.js.html").replace("__SYNC__", "true").replace("__SLIPS__", &dumps(&json!(marks)));
    let bar = format!("{}<span class=\"saved\" id=\"editSaved\"></span>", include_str!("report/edit_hint.html"));
    document(&slips[0].1.name(), &sheets, &script, notice, badge, &bar)
}

/// 履歴から作り直した紙面。`qas` は紙ごとの右上の文字。明細1枚につき A4横1枚(左半分に刷り、右半分は空ける)
pub fn history_page(title: &str, slips: &[Slip], qas: &[String], notice: &str, badge: &str) -> String {
    let sheets: Vec<String> = slips.iter().zip(qas).map(|(s, qa)| sheet(s, qa, None)).collect();
    let script = include_str!("report/qa.js.html").replace("__SYNC__", "false").replace("__SLIPS__", "[]");
    let bar = format!("履歴から作り直した紙面です（書き足しはできません）。 \
                       <button type=\"button\" class=\"print\" onclick=\"window.print()\">印刷する</button>{CLOSE_BUTTON}");
    document(title, &sheets, &script, notice, badge, &bar)
}
