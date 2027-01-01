//! 帳票の HTML(元: `reports.py`・`printing.py`)。紙面は Python のものと1文字まで同じ(見た目の決まりは `report/`)

use super::checklist::row_no;
use super::config::ROWS;
use super::order_sheet::Sheet;
use crate::pena::html_escape as esc;
use crate::sqlite_toolkit::Row;

/// 原紙の縮小率と、原紙の明細の行数
const PT: f64 = 0.8;
const BASE_ROWS: usize = 12;
/// 用紙(A4 横)
const PAPER: [&str; 2] = ["297", "210"];

fn page(title: &str, margin: u32, css: &str, sheets: &str, script: &str) -> String {
    let base = include_str!("report/base.css").replace("__W__", PAPER[0]).replace("__H__", PAPER[1]);
    format!("<!DOCTYPE html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\"><title>{}</title><style>@page {{ size: A4 landscape; margin: 0; }}\n\
             .sheet {{ padding: {margin}mm; box-decoration-break: clone; -webkit-box-decoration-break: clone; }}\n{base}\n\n{css}</style>\
             </head><body>{}{}{sheets}{script}</body></html>",
            esc(title), include_str!("report/print_bar.html"), include_str!("report/print_hint.html"))
}

pub fn checklist_title(line: &str) -> String {
    format!("{line}資材発注管理チェックリスト")
}

/// 見出しと列の幅
const CHECKLIST: [(&str, &str, &str); 14] = [
    ("サイズ\n確定", "4%", "サイズ確定"), ("依頼日", "6%", "依頼日"), ("LotNo", "9%", "LotNo"), ("用途名", "11%", "用途名"),
    ("パレット種類", "11%", "パレット種類"), ("台数", "5%", "台数"), ("営業納期", "7%", "営業納期"), ("ｺｲﾙ間", "7%", "コイル間"),
    ("ﾘﾌﾟﾗ長さ", "8%", "リプラ長さ"), ("ﾘﾌﾟﾗ本数", "8%", "リプラ本数"), ("ﾘﾌﾟﾗｻｲｽﾞ", "7%", "リプラサイズ"), ("緩衝材", "8%", "緩衝材"),
    ("依頼者", "6%", "依頼者"), ("入荷日", "6%", "入荷日"),
];

/// チェックリスト1枚。空でも15行ぶんの枠を出す(印刷してから手で書き足すため)
pub fn checklist(rows: &[Row], line: &str) -> String {
    let title = checklist_title(line);
    let mut html = format!("<h1 class=\"title\">{}</h1><table class=\"form\"><colgroup>", esc(&title));
    let cells = |tag: &str, of: &dyn Fn(usize) -> String| (0..CHECKLIST.len()).map(|i| format!("<{tag}>{}</{tag}>", esc(&of(i)))).collect::<String>();
    html.extend(CHECKLIST.iter().map(|(_, w, _)| format!("<col style=\"width:{w}\">")));
    html += &format!("</colgroup><thead><tr>{}</tr></thead><tbody>", cells("th", &|i| CHECKLIST[i].0.into()));
    for n in 1..=ROWS {
        let mine: Vec<&Row> = rows.iter().filter(|r| row_no(r) == n).collect();
        if mine.is_empty() {
            html += &format!("<tr>{}</tr>", cells("td", &|_| String::new()));
        }
        html.extend(mine.iter().map(|r| format!("<tr>{}</tr>", cells("td", &|i| r.get(CHECKLIST[i].2).py_str()))));
    }
    html += "</tbody></table>";
    // 紙の中の余白(6mm)と、プリンターが刷れない縁(4mm)を上下とも控えて縮める
    page(&title, 6, include_str!("report/checklist.css"), &format!("<div class=\"sheet sheet--fit\"><div class=\"fit\">{html}</div></div>"),
         &include_str!("report/fit.html").replace("__AVAIL__", "190"))
}

/// 紙には「9/25」と出る(先頭の 0 なし)
fn sheet_date(day: &str) -> String {
    let parts: Option<Vec<u32>> = day.split('/').map(|p| p.parse().ok()).collect();
    match parts.as_deref() {
        Some([m, d]) => format!("{m}/{d}"),
        _ => day.into(),
    }
}

/// 長い名前は、字を小さくして枠に収める
fn name_style(name: &str) -> String {
    let size = match name.chars().count() {
        0..=2 => return String::new(),
        3 => 14.0,
        4 => 11.0,
        n => (format!("{:.1}", 45.0 / n as f64).parse::<f64>().unwrap_or(9.0)).max(5.0),
    };
    format!(" style=\"font-size:{size:?}pt\"")
}

/// ロットを欠かさない: 入らない分だけ字を小さくし、読める下限まで来たら折り返す
fn lot_style(lots: &str) -> String {
    const FIT: usize = 28;
    let n = lots.chars().count();
    let size = 12.0 * PT * FIT as f64 / n as f64;
    match n {
        0..=FIT => String::new(),
        _ if size >= 6.0 => format!("font-size:{size:.1}pt;"),
        _ => "font-size:6.0pt;white-space:normal;line-height:1.05;word-break:break-all;".into(),
    }
}

/// 発注票。1票 = 1枚。左半分に収めて、右の縁に切り取り線
pub fn order_sheets(sheets: &[Sheet]) -> String {
    let attr = |css: String| if css.is_empty() { css } else { format!(" style=\"{css}\"") };
    let one = |s: &Sheet| {
        // 定尺が増えて原紙の行数を超えたら、行の高さと字を縮める
        let n = s.rows.len();
        let k = BASE_ROWS as f64 / n as f64;
        let (height, font) = if n > BASE_ROWS {
            (format!("height:{:.1}pt;", 39.0 * PT * k), format!("font-size:{:.1}pt;", 22f64.min(39.0 * k * 0.62) * PT))
        } else {
            Default::default()
        };
        let rows: String = s.rows.iter().map(|r| format!(
            "<tr class=\"item\"><td class=\"len\"{0}>{1}</td><td class=\"lot\"{2}>{3}</td><td class=\"qty\"{0}>{4}</td><td class=\"unit\"{5}>本</td></tr>",
            attr(format!("{height}{font}")), esc(&r.length), attr(format!("{height}{}", lot_style(&r.lots))), esc(&r.lots), esc(&r.count),
            attr(height.clone()))).collect();
        let cols: String = ["27.6%", "42.3%", "15.1%", "15.0%"].iter().map(|w| format!("<col style=\"width:{w}\">")).collect();
        // 票に刷るときだけ、種類を半角にする
        let kind = if s.kind == "リプラ" { "ﾘﾌﾟﾗ" } else { &s.kind };
        format!("<table class=\"form\"><colgroup>{cols}</colgroup><tbody><tr class=\"r1\"><td colspan=\"4\"></td></tr>\
                 <tr class=\"r2\"><td></td><td></td><th>提出日付</th><th>依頼者</th></tr>\
                 <tr class=\"r3\"><td></td><td class=\"title\">発注票</td><td class=\"date\">{}</td><td class=\"name\"{}>{}</td></tr>\
                 <tr class=\"kindrow\"><td class=\"kind\">{}</td><td class=\"size\" colspan=\"3\">{}</td></tr>{rows}</tbody></table>",
                esc(&sheet_date(&s.day)), name_style(&s.worker), esc(&s.worker), esc(kind), esc(&s.size))
    };
    let all: Vec<String> = sheets.iter().enumerate().map(|(i, s)| format!(
        "<p class=\"screen-only sheet-no\">{}枚目 / 全{}枚</p><div class=\"sheet sheet--half\"><div class=\"slip\">{}</div><div class=\"cut\"></div></div>",
        i + 1, sheets.len(), one(s))).collect();
    page("発注票", 8, include_str!("report/sheet.css"), &all.join("\n"), "")
}
