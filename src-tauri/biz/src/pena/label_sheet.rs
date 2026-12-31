//! ラベル台紙の印刷の割り付け(元: `services/label_sheet.py`)。寸法は `data/label_stock.json`、描き方は mm の絶対配置

use std::path::Path;

use serde_json::{json, Map, Value as J};

use super::label_align::{self as LA, Calibration};
use super::wide_table::is_wide;
use super::{barcode39 as BC, html_escape as esc, py_float_of, text};
use crate::pyjson::py_str;
use crate::pynum::{strip, Num, NumError};

const LOG: &str = "modules.packing_pena_label.app.services.label_sheet";
/// 1文字の幅の見積もり(em)。書体で測った値に余裕を足したもの
const ADVANCE_EM: f64 = 0.65;
const MIN_FONT_MM: f64 = 1.2;
const ROWLAB_H: f64 = 3.8;
const TICK_BAND: f64 = 7.0;

type Dict = Map<String, J>;

/// 1種類のシール台紙の寸法(mm)
#[derive(Clone, Debug)]
pub struct LabelStock {
    pub id: String,
    pub name: String,
    pub note: String,
    pub page_w: f64,
    pub page_h: f64,
    pub cols: i64,
    pub rows: i64,
    pub origin_x: f64,
    pub origin_y: f64,
    pub pitch_x: f64,
    pub pitch_y: f64,
    pub label_w: f64,
    pub label_h: f64,
    fields: Vec<J>,
    header_fields: Vec<J>,
    /// 見出しの帯の段数と、ラベルの段数
    pub header_rows: i64,
    pub label_rows: i64,
    padding: f64,
    header_padding: f64,
    rules: Vec<J>,
    header_rules: Vec<J>,
    rule_mm: f64,
    cell_pad: f64,
    /// 紙の端からこれより内側にだけ刷る
    pub safe_margin: f64,
    /// Excel の台紙を採寸した値
    pub measured: J,
}

impl LabelStock {
    /// 1枚の紙に載るラベルの数
    pub fn per_page(&self) -> i64 {
        let rows = if self.label_rows != 0 { self.label_rows } else { self.rows - self.header_rows };
        self.cols * rows.max(0)
    }

    fn label_origin_y(&self) -> f64 {
        self.origin_y + self.pitch_y * self.header_rows as f64
    }

    fn read(e: &J) -> Option<Self> {
        let empty = json!({});
        let (page, grid) = (e.get("page").unwrap_or(&empty), e.get("grid").unwrap_or(&empty));
        let f = |m: &J, k: &str, d: f64| m.get(k).map_or(Some(d), py_float_of);
        let i = |k: &str, d: i64| match grid.get(k) {
            None => Some(d),
            Some(J::String(s)) => strip(s).parse().ok(),
            Some(v) => py_float_of(v).map(|v| v.trunc() as i64),
        };
        let truthy = |v: &J| !(v.is_null() || *v == json!(false) || v == "" || v.as_f64() == Some(0.0));
        let s = |k: &str| e.get(k).filter(|v| truthy(v)).map(py_str);
        let list = |k: &str| e.get(k).and_then(J::as_array).cloned().unwrap_or_default();
        Some(Self {
            id: s("id").unwrap_or("stock".into()),
            name: s("name").or(s("id")).unwrap_or("台紙".into()),
            note: s("note").unwrap_or_default(),
            page_w: f(page, "widthMm", 210.0)?, page_h: f(page, "heightMm", 297.0)?,
            cols: i("cols", 2)?, rows: i("rows", 8)?,
            origin_x: f(grid, "originXMm", 0.0)?, origin_y: f(grid, "originYMm", 0.0)?,
            pitch_x: f(grid, "pitchXMm", 0.0)?, pitch_y: f(grid, "pitchYMm", 0.0)?,
            label_w: f(grid, "labelWidthMm", 0.0)?, label_h: f(grid, "labelHeightMm", 0.0)?,
            fields: list("fields"), header_fields: list("headerFields"),
            header_rows: i("headerRows", 0)?, label_rows: i("labelRows", 0)?,
            padding: f(grid, "paddingMm", 2.0)?, header_padding: f(grid, "headerPaddingMm", 3.0)?,
            rules: list("rules"), header_rules: list("headerRules"),
            rule_mm: f(grid, "ruleMm", 0.2)?, cell_pad: f(grid, "cellPadMm", 0.6)?, safe_margin: f(grid, "safeMarginMm", 5.0)?,
            measured: e.get("measured").cloned().unwrap_or_default(),
        })
    }
}

/// 台紙の定義を読む。読めなければ内蔵の1件
pub fn load_stocks(path: &Path) -> Vec<LabelStock> {
    let builtin = || json!({
        "id": "fallback", "name": "内蔵既定", "page": {"widthMm": 210.0, "heightMm": 297.0},
        "grid": {"cols": 2, "rows": 8, "originXMm": 2.08, "originYMm": 25.7,
                 "pitchXMm": 108.11, "pitchYMm": 28.90, "labelWidthMm": 97.97, "labelHeightMm": 24.49},
    });
    let mut raw = J::Null;
    if path.exists() {
        match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
            Ok(v) => raw = v,
            Err(why) => crate::log::warn(LOG, &format!("ラベル台紙定義を読めません（内蔵既定を使用）: {why}")),
        }
    }
    let entries = raw.get("stocks").and_then(J::as_array).filter(|a| !a.is_empty()).cloned().unwrap_or_else(|| vec![builtin()]);
    let mut out: Vec<LabelStock> = entries.iter().filter_map(|e| {
        let got = LabelStock::read(e);
        if got.is_none() {
            crate::log::warn(LOG, "ラベル台紙定義を解釈できません（読み飛ばし）");
        }
        got
    }).collect();
    if out.is_empty() {
        out.extend(LabelStock::read(&builtin()));
    }
    out
}

/// 名前の台紙。無ければ最初の台紙
pub fn get_stock(path: &Path, id: &str) -> LabelStock {
    let mut all = load_stocks(path);
    let i = all.iter().position(|s| !id.is_empty() && s.id == id).unwrap_or(0);
    all.swap_remove(i)
}

// ------------------------------------------------------------------ 描く
fn num(spec: &J, key: &str, default: f64) -> Num<f64> {
    spec.get(key).map_or(Ok(default), |v| py_float_of(v).ok_or(NumError("ラベル台紙定義の数を読めません")))
}

/// 枠に収まる文字の大きさ。入りきらなければ縮めて全部見せる(切れた検番のラベルは使えない)
pub fn fit_font_mm(text: &str, size: f64, box_w: f64) -> f64 {
    if text.is_empty() || box_w <= 0.0 || size <= 0.0 {
        return size;
    }
    let mut em = 0.0;
    for c in text.chars() {
        em += if is_wide(c) { 1.0 } else { ADVANCE_EM };
    }
    if em * size <= box_w { size } else { (box_w / em).max(MIN_FONT_MM) }
}

fn rules_html(rules: &[J], line: f64) -> Num<String> {
    let mut out = String::new();
    if line <= 0.0 {
        return Ok(out);
    }
    for r in rules {
        let read = || -> Num<[f64; 4]> {
            let (x1, y1) = (num(r, "x1", 0.0)?, num(r, "y1", 0.0)?);
            Ok([x1, y1, num(r, "x2", x1)?, num(r, "y2", y1)?])
        };
        let Ok([x1, y1, x2, y2]) = read() else { continue };
        let w = num(r, "w", line)?;
        let (x, y, dx, dy) = (x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
        if w <= 0.0 || (dx <= 0.0 && dy <= 0.0) {
            continue;
        }
        // 線が真ん中に来るように、太さの半分ずらす
        let (left, top, width, height) = if dy <= 0.0 {
            (x, y - w / 2.0, dx, w)
        } else if dx <= 0.0 {
            (x - w / 2.0, y, w, dy)
        } else {
            crate::log::warn(LOG, &format!("斜めの罫線は引けません: {r}"));
            continue;
        };
        out.push_str(&format!("<div class=\"rl\" style=\"left:{left:.3}mm;top:{top:.3}mm;width:{width:.3}mm;height:{height:.3}mm;\"></div>"));
    }
    Ok(out)
}

/// 印刷の出し方
#[derive(Clone, Copy, Debug, Default)]
pub struct Style<'a> {
    pub cal: Calibration,
    pub guides: bool,
    /// バーコードをフォントで出すときの (フォント名, ファイル)。None なら SVG
    pub font: Option<(&'a str, Option<&'a Path>)>,
}

fn field_html(spec: &J, data: &Dict, font: Option<(&str, Option<&Path>)>, cell_pad: f64) -> Num<String> {
    let (x, y, w, h) = (num(spec, "x", 0.0)?, num(spec, "y", 0.0)?, num(spec, "w", 0.0)?, num(spec, "h", 0.0)?);
    let mut style = format!("left:{x:.3}mm;top:{y:.3}mm;width:{w:.3}mm;height:{h:.3}mm;");
    let word = |k: &str| spec.get(k).and_then(J::as_str).unwrap_or("");
    let kind = word("type");
    let value = |v: Option<&J>| v.map_or(String::new(), |v| if v.is_null() { String::new() } else { py_str(v) });
    if kind == "barcode" {
        let code = value(data.get(word("source")));
        if code.is_empty() {
            return Ok(String::new());
        }
        let text_mm = num(spec, "textSize", BC::TEXT_MM).unwrap_or(BC::TEXT_MM);
        let inner = match font {
            Some((family, path)) => BC::font_html(&code, w, h, family, text_mm, path),
            None => BC::svg(&code, w, h, text_mm).unwrap_or_else(|e| {
                crate::log::warn(LOG, &format!("バーコードを描けません: {}", e.0));
                format!("<span class=\"bcerr\">{}</span>", esc(&code))
            }),
        };
        return Ok(if inner.is_empty() { inner } else { format!("<div class=\"lf bc\" style=\"{style}\">{inner}</div>") });
    }
    let shown = value(if kind == "static" { spec.get("text") } else { data.get(word("source")) });
    let pad = num(spec, "pad", cell_pad)?;
    if pad > 0.0 {
        style.push_str(&format!("padding:0 {pad:.3}mm;"));
    }
    style.push_str(&format!("font-size:{:.2}mm;", fit_font_mm(&shown, num(spec, "size", 2.2)?, (w - pad * 2.0).max(0.1))));
    if spec.get("bold").is_some_and(|b| *b == json!(true) || b.as_f64().is_some_and(|n| n != 0.0)) {
        style.push_str("font-weight:700;");
    }
    let align = spec.get("align").and_then(J::as_str).unwrap_or("left");
    if align != "left" {
        style.push_str(&format!("justify-content:{};", if align == "right" { "flex-end" } else { "center" }));
    }
    Ok(format!("<div class=\"lf\" style=\"{style}\">{}</div>", esc(&shown)))
}

/// 枠1つ(見出しの帯・ラベル1枚)
#[allow(clippy::too_many_arguments)]
fn block_html(class: &str, at: [f64; 4], pad: f64, rules: &[J], fields: &[J], data: &Dict, stock: &LabelStock, guides: bool,
              font: Option<(&str, Option<&Path>)>) -> Num<String> {
    let mut inner = rules_html(rules, stock.rule_mm)?;
    for f in fields {
        inner.push_str(&field_html(f, data, font, stock.cell_pad)?);
    }
    let [x, y, w, h] = at;
    Ok(format!("<div class=\"{class}{}\" style=\"left:{x:.3}mm;top:{y:.3}mm;width:{w:.3}mm;height:{h:.3}mm;\">\
                <div class=\"lpad\" style=\"inset:{pad:.3}mm;\">{inner}</div></div>", if guides { " guide" } else { "" }))
}

fn header_html(stock: &LabelStock, head: &Dict, guides: bool) -> Num<String> {
    if stock.header_rows == 0 || stock.header_fields.is_empty() {
        return Ok(String::new());
    }
    let at = [stock.origin_x, stock.origin_y, stock.pitch_x * stock.cols as f64, stock.pitch_y * stock.header_rows as f64];
    block_html("header", at, stock.header_padding, &stock.header_rules, &stock.header_fields, head, stock, guides, None)
}

fn transform(cal: Calibration) -> String {
    if cal == Calibration::default() {
        return String::new();
    }
    format!("transform:translate({:.3}mm,{:.3}mm) scale({:.5});transform-origin:0 0;", cal.offset_x, cal.offset_y, cal.scale_pct / 100.0)
}

/// 台紙1枚ぶん(見出しとラベル)
#[derive(Clone, Debug, Default)]
pub struct Block {
    pub header: Dict,
    pub labels: Vec<Dict>,
}

/// 印刷のページ。1枚に収まらなければ紙を足し、見出しの帯は紙ごとに繰り返す
pub fn render_blocks(stock: &LabelStock, blocks: &[Block], style: &Style) -> Num<String> {
    let per = if stock.per_page() != 0 { stock.per_page().max(1) } else { 1 } as usize;
    let mut out = String::new();
    for b in blocks {
        for chunk in b.labels.chunks(per) {
            let mut body = header_html(stock, &b.header, style.guides)?;
            for (i, lab) in chunk.iter().enumerate() {
                let (row, col) = (i as i64 / stock.cols, i as i64 % stock.cols);
                let at = [stock.origin_x + stock.pitch_x * col as f64, stock.label_origin_y() + stock.pitch_y * row as f64, stock.label_w, stock.label_h];
                body.push_str(&block_html("label", at, stock.padding, &stock.rules, &stock.fields, lab, stock, style.guides, style.font)?);
            }
            out.push_str(&format!("<section class=\"sheet\" style=\"width:{:.3}mm;height:{:.3}mm;\"><div class=\"sheet-inner\" style=\"{}\">{body}</div></section>",
                                  stock.page_w, stock.page_h, transform(style.cal)));
        }
    }
    Ok(if out.is_empty() { "<div class=\"empty\">印刷するラベルがありません。</div>".into() } else { out })
}

/// 位置合わせの試し刷り。目盛り・測定線・基準十字・段の線・ラベルの枠。補正を掛けた状態で刷る
pub fn render_ruler_page(stock: &LabelStock, cal: Calibration) -> String {
    let mut m = String::new();
    let mut put = |s: String| m.push_str(&s);
    let safe = stock.safe_margin;
    // 10mm ごとの目盛り。紙の端は刷れないので、内側だけ
    for (size, class, side) in [(stock.page_w, "h", "left"), (stock.page_h, "v", "top")] {
        let mut v = 0i64;
        while v as f64 <= size {
            let at = v as f64;
            if !(at < safe || at > size - safe) {
                let big = v % 50 == 0;
                put(format!("<div class=\"tick {class}{}\" style=\"{side}:{at:.3}mm;\"></div>", if big { " big" } else { "" }));
                if big {
                    put(if class == "h" {
                        format!("<div class=\"tlab\" style=\"left:{:.3}mm;top:6mm;\">{v}</div>", at + 0.6)
                    } else {
                        format!("<div class=\"tlab\" style=\"left:6mm;top:{:.3}mm;\">{v}</div>", at + 0.6)
                    });
                }
            }
            v += 10;
        }
    }

    // 測定線(100mm)。段の線と見間違えない所に
    let (x0, y0, span) = (LA::CROSS_MM, LA::CROSS_MM, LA::SPAN_MM);
    let hx = ((stock.page_w - span) / 2.0).max(6.0);
    let mut hy = stock.page_h * 0.565;
    if stock.pitch_y > 6.0 {
        hy = stock.origin_y + stock.pitch_y * (((hy - stock.origin_y) / stock.pitch_y).trunc() + 0.5);
    }
    let vx = (stock.page_w - 45.0).min(stock.page_w - 12.0);
    let vy = ((stock.page_h - span) / 2.0).max(6.0);
    put(format!("<div class=\"mline h\" style=\"left:{hx:.3}mm;top:{hy:.3}mm;width:{span:.3}mm;\"></div>"));
    for xx in [hx, hx + span] {
        put(format!("<div class=\"mend v\" style=\"left:{xx:.3}mm;top:{:.3}mm;\"></div>", hy - 3.0));
    }
    put(format!("<div class=\"mlab\" style=\"left:{:.3}mm;top:{:.3}mm;\">横の青い線｜この 2 本の間が {span:.1}mm</div>", hx + 1.0, hy - 8.0));
    put(format!("<div class=\"mline v\" style=\"left:{vx:.3}mm;top:{vy:.3}mm;height:{span:.3}mm;\"></div>"));
    for yy in [vy, vy + span] {
        put(format!("<div class=\"mend h\" style=\"left:{:.3}mm;top:{yy:.3}mm;\"></div>", vx - 3.0));
    }
    put(format!("<div class=\"mlab\" style=\"left:{:.3}mm;top:{:.3}mm;\">縦の青い線｜この 2 本の間が {span:.1}mm</div>",
                (vx - 50.0).max(4.0), vy + span / 2.0 - 6.0));

    // 基準十字
    put(format!("<div class=\"cross\" style=\"left:{x0:.3}mm;top:{y0:.3}mm;\"><div class=\"cv\"></div><div class=\"ch\"></div></div>"));
    put(format!("<div class=\"crosslab\" style=\"left:{:.3}mm;top:{:.3}mm;\">赤い十字｜紙の左端から {x0:.1}mm ／ 上端から {y0:.1}mm</div>", x0 + 7.0, y0 + 2.0));
    put(format!("<div class=\"edgemark h\" style=\"left:0;top:{y0:.3}mm;width:{x0:.3}mm;\"></div>"));
    put(format!("<div class=\"edgemark v\" style=\"left:{x0:.3}mm;top:0;height:{y0:.3}mm;\"></div>"));

    // 段の境目(用紙の全段)
    for r in 0..=stock.rows {
        let ry = stock.origin_y + stock.pitch_y * r as f64;
        if ry > stock.page_h + 0.01 {
            break;
        }
        put(format!("<div class=\"rowline\" style=\"top:{ry:.3}mm;\"></div>"));
        put(if r < stock.rows {
            format!("<div class=\"rowlab\" style=\"top:{:.3}mm;\">{}段目の上端 = {ry:.1}mm</div>", (ry + 0.4).max(safe + TICK_BAND + 0.5), r + 1)
        } else {
            format!("<div class=\"rowlab\" style=\"top:{:.3}mm;\">{}段ぶん = {ry:.1}mm</div>", (ry - 4.2).min(stock.page_h - safe - ROWLAB_H), stock.rows)
        });
    }

    // ラベルの枠
    for i in 0..stock.per_page() {
        let (fx, fy) = (stock.origin_x + stock.pitch_x * (i % stock.cols) as f64, stock.label_origin_y() + stock.pitch_y * (i / stock.cols) as f64);
        put(format!("<div class=\"label guide\" style=\"left:{fx:.3}mm;top:{fy:.3}mm;width:{:.3}mm;height:{:.3}mm;\">\
                     <div class=\"gno\">{}</div><div class=\"gxy\">x={fx:.1} y={fy:.1}</div></div>", stock.label_w, stock.label_h, i + 1));
    }
    if stock.header_rows != 0 {
        put(format!("<div class=\"label guide hdr\" style=\"left:{:.3}mm;top:{:.3}mm;width:{:.3}mm;height:{:.3}mm;\"><div class=\"gno\">ヘッダー帯</div></div>",
                    stock.origin_x, stock.origin_y, stock.pitch_x * stock.cols as f64, stock.pitch_y * stock.header_rows as f64));
    }

    let info = format!(
        "<div class=\"calinfo\"><b>見かた</b>: この紙を台紙に重ねて明るい所で透かし、<b>点線の枠</b>がラベルの切れ目から<b>どっちへ何 mm</b> ずれているかを測って、\
         画面の「ずれを直す」へ入れてください。<br><b>下の段ほどずれが大きくなる</b>ときは大きさのずれです。\
         青い線（{span:.0}mm のはず）と赤い十字（紙の端から {x0:.0}mm のはず）を測って、画面の「大きさそのものが合わないとき」へ入れてください。<br>\
         <b>段ピッチの確認</b>: 台紙の<b>一番下の段</b>の切れ目と赤い線が合っているか見てください（{} 段ぶんで {:.1}mm）。<br>\
         {}（この紙もその状態で刷っています）<br>台紙 {}</div>",
        stock.rows, stock.pitch_y * stock.rows as f64, LA::describe(cal, false), esc(&stock.name));
    format!("<section class=\"sheet ruler\" style=\"width:{:.3}mm;height:{:.3}mm;\"><div class=\"sheet-inner\" style=\"{}\">{m}</div>{info}</section>",
            stock.page_w, stock.page_h, transform(cal))
}

/// 見出し・ラベルの欄(文字)
pub fn dict<'a>(items: impl IntoIterator<Item = (&'a str, String)>) -> Dict {
    items.into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect()
}

/// 欄の文字(無ければ空)
pub fn field<'a>(d: &'a Dict, key: &str) -> &'a str {
    text(d, key)
}
