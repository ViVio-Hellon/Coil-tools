//! 風袋計算の図(元: `services/tare_figure.py`)。横から見た模式図と、重さの内訳の帯。計算はしない

use serde_json::{Map, Value as J};

use super::html_escape as esc;
use super::tare_calc::{self as TC, g};
use crate::pyjson::py_str;
use crate::pynum::{py_float, strip};

/// (表示値の鍵, 呼び名, 式の鍵, 色)
const ITEMS: [(&str, &str, &str, &str); 9] = [
    ("PAR", "樹脂パレット", "PARsiki", "#4f7cac"),
    ("TIP", "チップボール", "TIPsiki", "#c39a4e"),
    ("HB", "ハードボード", "HBsiki", "#8b5a2b"),
    ("PI", "ピン", "PIsiki", "#d1495b"),
    ("PET", "PETバンド", "PETsiki", "#2e9d6a"),
    ("SUT", "ストレッチフィルム", "SUTsiki", "#3fa7d6"),
    ("ESA", "エサフォーム", "ESAsiki", "#e0a526"),
    ("POR", "ポリシート", "PORsiki", "#8e6cc0"),
    ("DRY", "乾燥剤(EX-DRY)", "DRYsiki", "#7d8790"),
];
const COIL: &str = "#a7b1bc";
const COIL_ALT: &str = "#c3cbd4";
/// 薄い物の最低の太さ(px)
const MIN_PX: f64 = 2.2;
/// 胴巻きバンドの高さ(積高の下からの割合。包装仕様書 7C1175 の図に合わせる)
const BAND_LEVELS: [f64; 4] = [0.12, 0.26, 0.51, 0.64];
const TATE_OFFSET: f64 = 0.15;

fn color(key: &str) -> &'static str {
    ITEMS.iter().find(|i| i.0 == key).map_or("#888", |i| i.3)
}

/// Python の `str(p.get(key, 既定))`
fn shown(p: &J, key: &str) -> String {
    p.get(key).map_or(String::new(), py_str)
}

fn num(p: &J, key: &str, default: f64) -> f64 {
    p.get(key).and_then(|v| py_float(&py_str(v).replace(',', ""))).unwrap_or(default)
}

fn part<'a>(p: &'a J, key: &str, empty: &'a J) -> &'a J {
    p.get(key).filter(|v| v.as_object().is_some_and(|o| !o.is_empty())).unwrap_or(empty)
}

/// 「【名】説明\n式」→ (説明, 式)
fn lines(formula: &str) -> (&str, &str) {
    let (head, body) = formula.split_once('\n').unwrap_or((formula, ""));
    let head = head.strip_prefix('【').and_then(|h| h.split_once('】')).map_or(head, |h| h.1);
    (strip(head), strip(body))
}

/// 1% に満たないものも 0% とは出さない
fn pct(v: f64, whole: f64) -> String {
    let r = if whole != 0.0 { v / whole * 100.0 } else { 0.0 };
    if r >= 1.0 {
        format!("{r:.0}%")
    } else if r >= 0.1 {
        format!("{r:.1}%")
    } else {
        "0.1%未満".into()
    }
}

/// 丸める前の (風袋, GW)。無ければ表示値から足す
fn raw_totals(p: &J, disp: &J) -> (f64, f64) {
    let (mut hu, mut gw) = (num(p, "huRaw", -1.0), num(p, "gwRaw", -1.0));
    if hu < 0.0 {
        hu = ITEMS.iter().fold(0.0, |a, i| a + num(disp, i.0, 0.0));
    }
    if gw < 0.0 {
        gw = hu + num(disp, "NW", 0.0);
    }
    (hu, gw)
}

fn rect(out: &mut String, x: f64, y: f64, w: f64, h: f64, fill: &str, extra: &str) {
    out.push_str(&format!("<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{fill}\" {extra}/>", w.max(0.6), h.max(0.6)));
}

/// 梱包を横から見た模式図。左半分は外から見た所、右半分は断面
pub fn section_svg(p: &J) -> String {
    let empty = J::Object(Map::new());
    let disp = part(p, "display", &empty);
    let n = num(p, "coilText", 0.0).round_ties_even() as i64;
    let width = num(p, "width", 0.0);
    let ta = num(p, "coilHeightMm", 0.0);
    let diam = Some(num(p, "tempDiameter", 1000.0)).filter(|d| *d != 0.0).unwrap_or(1000.0);
    let (pallet, chip, hb_t) = (TC::PALLET_HEIGHT_MM, TC::CHIP_THICKNESS_MM, TC::HB_THICKNESS_MM);
    let kta_raw = ta + pallet * 2.0 + hb_t * 2.0;
    let kta = esc(&shown(p, "taDisplay"));
    let wraps = if ta / 1000.0 > TC::ESA_DOUBLE_LIMIT_M { 2 } else { 1 };

    let (w, h) = (640.0, 500.0);
    let (top, bottom) = (56.0, h - 62.0);
    let n_chip = (n + 1).max(0);
    // 薄い物は最低の太さで描く。そのぶんを除いた高さで縮尺を決める
    let thin = (n_chip + 2) as f64 * MIN_PX;
    let scale = ((bottom - top - thin) / (kta_raw - n_chip as f64 * chip - 2.0 * hb_t).max(1.0)).max(0.05);
    let body_w = (diam * scale).min(220.0);
    let cx = 190.0;
    let (x0, x1) = (cx - body_w / 2.0, cx + body_w / 2.0);
    let (sut_x, por_x, esa_x) = (1.0, 3.5, 6.0);
    let hb_x = esa_x + 3.0 * wraps as f64 + 1.0;
    let hb_w = 4.0;
    let side = hb_x + hb_w;
    let bar_w = 6.0;
    let bar_x = side + 1.0;
    let band_x = bar_x + bar_w;
    let pw = body_w + 2.0 * (band_x + 12.0);
    let px = cx - pw / 2.0;

    let mut out = format!("<svg class=\"tfig-sec\" viewBox=\"0 0 640 500\" role=\"img\" aria-label=\"梱包の断面図: {n}本・梱包高さ{kta}mm\">");
    let o = &mut out;
    // 高さ(下から積む)
    let ph = pallet * scale;
    let hpx = (hb_t * scale).max(MIN_PX);
    let cpx = (chip * scale).max(MIN_PX);
    let coil_px = width * scale;
    let deck_top = bottom - ph;
    let coil_bottom = deck_top - hpx;
    let coil_top = coil_bottom - (n as f64 * coil_px + n_chip as f64 * cpx);
    let top_pallet_bottom = coil_top - hpx;
    let top_pallet_top = top_pallet_bottom - ph;
    let band_h = coil_bottom - coil_top;

    // パレット(フォーク爪の差し込み口が2つ)・八角形緩衝材
    for y in [deck_top, top_pallet_top] {
        rect(o, px, y, pw, ph, color("PAR"), "rx=\"2\"");
        for f in [0.17, 0.61] {
            rect(o, px + pw * f, y + ph * 0.3, pw * 0.22, ph * 0.42, "currentColor", "class=\"tf-hole\" rx=\"1\"");
        }
    }
    for y in [deck_top - hpx, coil_top - hpx] {
        rect(o, px + 6.0, y, pw - 12.0, hpx, color("HB"), "");
    }

    // 右半分: 断面
    let hole = body_w * 0.16;
    let mut y = coil_bottom;
    let mut chips = n_chip;
    for i in 0..n {
        rect(o, cx, y - cpx, body_w / 2.0, cpx, color("TIP"), "");
        chips -= 1;
        y -= cpx;
        rect(o, cx + hole, y - coil_px, body_w / 2.0 - hole, coil_px, if i % 2 == 0 { COIL } else { COIL_ALT }, "stroke=\"#56616c\" stroke-width=\".6\"");
        y -= coil_px;
    }
    for _ in 0..chips {
        rect(o, cx, y - cpx, body_w / 2.0, cpx, color("TIP"), "");
        y -= cpx;
    }
    o.push_str(&format!("<line x1=\"{0:.1}\" y1=\"{coil_top:.1}\" x2=\"{0:.1}\" y2=\"{coil_bottom:.1}\" stroke=\"#56616c\" stroke-width=\".6\" stroke-dasharray=\"2 2\"/>", cx + hole));
    let dry_y = coil_bottom - band_h * 0.5;
    rect(o, cx + 2.0, dry_y - 6.0, hole - 4.0, 12.0, color("DRY"), "rx=\"2\"");
    // 外周を包む物(右の縁)。ポリシートは上下も包む
    o.push_str(&format!("<line x1=\"{0:.1}\" y1=\"{coil_top:.1}\" x2=\"{0:.1}\" y2=\"{coil_bottom:.1}\" stroke=\"{1}\" stroke-width=\"1.6\"/>", x1 + sut_x, color("SUT")));
    o.push_str(&format!("<polyline points=\"{cx:.1},{t:.1} {xp:.1},{t:.1} {xp:.1},{b:.1} {cx:.1},{b:.1}\" fill=\"none\" stroke=\"{c}\" stroke-width=\"1.4\" stroke-dasharray=\"4 2\"/>",
                        t = coil_top - 1.2, b = coil_bottom + 1.2, xp = x1 + por_x, c = color("POR")));
    for k in 0..wraps {
        o.push_str(&format!("<line x1=\"{0:.1}\" y1=\"{coil_top:.1}\" x2=\"{0:.1}\" y2=\"{coil_bottom:.1}\" stroke=\"{1}\" stroke-width=\"2.2\"/>",
                            x1 + esa_x + 3.0 * k as f64, color("ESA")));
    }
    rect(o, x1 + hb_x, coil_top, hb_w, band_h, color("HB"), "");
    // 丸棒は、下のパレットの穴から上のパレットの下まで
    let bar_bottom = deck_top + ph * 0.3;
    rect(o, x1 + bar_x, top_pallet_bottom, bar_w, bar_bottom - top_pallet_bottom, color("PI"), "rx=\"1.5\"");
    let bands = BAND_LEVELS.map(|f| coil_bottom - band_h * f);
    for by in bands {
        rect(o, x1 + band_x, by - 1.6, 3.0, 3.2, color("PET"), "");
    }

    // 左半分: 外から見た所
    rect(o, x0 - side, coil_top, cx - x0 + side, band_h, color("HB"), "opacity=\".72\"");
    rect(o, x0 - bar_x - bar_w, top_pallet_bottom, bar_w, bar_bottom - top_pallet_bottom, color("PI"), "rx=\"1.5\"");
    for by in bands {
        rect(o, x0 - band_x - 3.0, by - 1.6, cx - x0 + band_x + 3.0, 3.2, color("PET"), "");
    }
    let xt = cx - body_w * TATE_OFFSET;
    rect(o, xt - 1.6, top_pallet_top - 1.6, 3.2, bottom - top_pallet_top + 1.6, color("PET"), "");
    rect(o, xt, top_pallet_top - 1.6, cx - xt + body_w * TATE_OFFSET, 1.6, color("PET"), "");
    o.push_str(&format!("<line x1=\"{cx:.1}\" y1=\"{:.1}\" x2=\"{cx:.1}\" y2=\"{:.1}\" class=\"tf-center\"/>", top_pallet_top - 8.0, bottom + 4.0));
    for (x, word) in [((px + cx) / 2.0, "外から見た所"), ((cx + px + pw) / 2.0, "断面")] {
        o.push_str(&format!("<text x=\"{x:.1}\" y=\"{:.1}\" class=\"tf-sm\" text-anchor=\"middle\">{word}</text>", top_pallet_top - 6.0));
    }

    // 引き出し線と重さ
    let side_y = |f: f64| coil_bottom - band_h * f;
    leaders(o, disp, vec![
        (deck_top + ph * 0.5, "PAR", "樹脂パレット 上下2台".into(), px + pw),
        (coil_bottom - cpx * 0.5 - 0.1, "TIP", format!("チップボール {n_chip}枚"), x1 - 4.0),
        (side_y(0.92), "HB", "ハードボード(胴巻き+八角)".into(), x1 + hb_x + hb_w / 2.0),
        (side_y(0.84), "ESA", format!("エサフォーム {wraps}周"), x1 + esa_x),
        (side_y(0.76), "POR", "ポリシート".into(), x1 + por_x),
        (side_y(0.70), "SUT", "ストレッチフィルム 5周".into(), x1 + sut_x),
        (bands[2], "PET", "PETバンド 胴巻き4・縦4本".into(), x1 + band_x + 3.0),
        (side_y(0.38), "PI", "ピン(樹脂製丸棒) 4本".into(), x1 + bar_x + bar_w),
        (dry_y, "DRY", "乾燥剤(内径部)".into(), cx + hole - 2.0),
    ], px + pw + 8.0, w - 226.0, top + 4.0, bottom + 10.0);

    // 寸法
    for (x, y1, y2, value, label) in [(38, coil_top, coil_bottom, format!("{ta:.1}"), "コイル積高"), (14, top_pallet_top, bottom, kta.clone(), "梱包高さ")] {
        let (a, b) = (x - 4, x + 4);
        o.push_str(&format!("<g class=\"tf-dim\"><line x1=\"{x}\" y1=\"{y1:.1}\" x2=\"{x}\" y2=\"{y2:.1}\"/><line x1=\"{a}\" y1=\"{y1:.1}\" x2=\"{b}\" y2=\"{y1:.1}\"/>\
                             <line x1=\"{a}\" y1=\"{y2:.1}\" x2=\"{b}\" y2=\"{y2:.1}\"/><text transform=\"translate({},{:.1}) rotate(-90)\" \
                             text-anchor=\"middle\" class=\"tf-sm\">{label} {value}mm</text></g>", x - 3, (y1 + y2) / 2.0));
    }
    // 本数と NW の札(ラベルを貼る所。バンドの無い所)
    let (tx, ty) = ((x0 - side + xt) / 2.0, coil_bottom - band_h * 0.84);
    rect(o, tx - 44.0, ty - 13.0, 88.0, 32.0, "#fffdf6", "stroke=\"#56616c\" stroke-width=\".6\" rx=\"2\"");
    o.push_str(&format!("<text x=\"{tx:.1}\" y=\"{:.1}\" class=\"tf-in\" text-anchor=\"middle\">コイル {n}本</text>\
                         <text x=\"{tx:.1}\" y=\"{:.1}\" class=\"tf-in tf-sm\" text-anchor=\"middle\">NW {}kg</text>",
                        ty + 1.0, ty + 14.0, esc(&shown(disp, "NW"))));
    o.push_str(&format!("<line x1=\"{:.1}\" y1=\"438.5\" x2=\"{:.1}\" y2=\"438.5\" class=\"tf-floor\"/>\
                         <text x=\"{cx:.1}\" y=\"455\" class=\"tf-sm\" text-anchor=\"middle\">外径 Φ{}mm ・ 外周 {}m</text>",
                        px - 14.0, px + pw + 14.0, esc(&shown(p, "tempDiameter")), esc(&shown(p, "gai"))));
    o.push_str("<text x=\"320\" y=\"476\" class=\"tf-note\" text-anchor=\"middle\">模式図。左半分は外から見た所・右半分は断面。高さは寸法どおり(薄い物は太く描く)</text>\
                <text x=\"320\" y=\"490\" class=\"tf-note\" text-anchor=\"middle\">丸棒・バンドの位置は包装仕様書 7C1175 の図に合わせた目安(上の方はラベルの場所)</text>");
    o.push_str(&format!("<text x=\"8\" y=\"16\" class=\"tf-sm\">コイル積高 = {n}本 × {}mm + チップボール {n_chip}枚 × {}mm = {ta:.1}mm</text>\
                         <text x=\"8\" y=\"32\" class=\"tf-sm\">梱包高さ = 積高 + 樹脂パレット {}×2 + 八角HB {}×2 = {kta_raw:.1} → {kta}mm(10mm 単位で切り上げ)</text></svg>",
                        g(width), g(chip), g(pallet), g(hb_t)));
    out
}

/// 重さの札を右に縦に並べ、描いた物から線で結ぶ。札どうしは間を空ける
fn leaders(o: &mut String, disp: &J, mut items: Vec<(f64, &str, String, f64)>, x_out: f64, x_text: f64, lo: f64, hi: f64) {
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let gap = ((hi - lo) / (items.len() - 1).max(1) as f64).min(22.0);
    let mut slots: Vec<f64> = items.iter().map(|i| i.0.max(lo).min(hi)).collect();
    for i in 1..slots.len() {
        slots[i] = slots[i].max(slots[i - 1] + gap);
    }
    // 下へはみ出したら、下から押し上げる
    if let Some(last) = slots.last_mut().filter(|s| **s > hi) {
        *last = hi;
        for i in (0..slots.len() - 1).rev() {
            slots[i] = slots[i].min(slots[i + 1] - gap);
        }
    }
    for ((want, key, name, x), y) in items.into_iter().zip(slots) {
        let c = color(key);
        let value = shown(disp, key);
        let weight = if value.is_empty() { value } else { format!(" <tspan class=\"tf-v\">{}kg</tspan>", esc(&value)) };
        o.push_str(&format!("<circle cx=\"{x:.1}\" cy=\"{want:.1}\" r=\"1.8\" fill=\"{c}\" class=\"tf-pt\"/>\
                             <polyline points=\"{x:.1},{want:.1} {x_out:.1},{want:.1} {:.1},{y:.1} {:.1},{y:.1}\" fill=\"none\" stroke=\"{c}\" stroke-width=\"1.1\"/>\
                             <rect x=\"{:.1}\" y=\"{:.1}\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{c}\"/>\
                             <text x=\"{:.1}\" y=\"{:.1}\" class=\"tf-lab\">{}{weight}</text>",
                            x_text - 14.0, x_text - 6.0, x_text - 4.0, y - 6.0, x_text + 11.0, y + 3.5, esc(&name)));
    }
}

/// GW = NW + 風袋 の帯と、風袋 9 項目の帯
pub fn breakdown_svg(p: &J) -> String {
    let empty = J::Object(Map::new());
    let (disp, formulas) = (part(p, "display", &empty), part(p, "breakdown", &empty));
    let nw = num(disp, "NW", 0.0);
    let (hu, gw) = raw_totals(p, disp);
    let vals = ITEMS.map(|i| (i, num(disp, i.0, 0.0)));
    let s = |key: &str| esc(&shown(disp, key));
    let mut o = format!("<svg class=\"tfig-bar\" viewBox=\"0 0 600 496\" role=\"img\" aria-label=\"GW の内訳: NW {}kg + 風袋 {hu:.3}kg\">\
                         <text x=\"10\" y=\"22\" class=\"tf-h\">GW = NW + 風袋</text>\
                         <text x=\"10\" y=\"42\" class=\"tf-sm\">{nw:.1} + {hu:.3} = {gw:.3} → GW {}kg(小数第1位を四捨五入して整数に)</text>", s("NW"), s("GW"));
    let (bx, bw) = (10.0, 580.0);
    let total = gw.max(1e-9);
    let nw_w = bw * nw / total;
    o.push_str(&format!("<rect x=\"10.0\" y=\"54.0\" width=\"{nw_w:.1}\" height=\"30.0\" fill=\"{COIL}\" rx=\"3\"/>\
                         <text x=\"18.0\" y=\"74.0\" class=\"tf-in\">NW(コイル) {nw:.1}kg {:.0}%</text>\
                         <text x=\"10.0\" y=\"100.0\" class=\"tf-sm\">NW = 1条重量 × 本数: {}</text>", nw / total * 100.0, esc(&shown(formulas, "NWsiki"))));
    let mut x = bx + nw_w;
    for (item, v) in &vals {
        let w = bw * v / total;
        o.push_str(&format!("<rect x=\"{x:.1}\" y=\"54.0\" width=\"{:.2}\" height=\"30.0\" fill=\"{}\"/>", w.max(0.0), item.3));
        x += w;
    }
    o.push_str(&format!("<text x=\"{:.1}\" y=\"100.0\" class=\"tf-sm\" text-anchor=\"end\">風袋 {hu:.3}kg({:.0}%) → 表示 {}kg</text>\
                         <text x=\"10\" y=\"122.0\" class=\"tf-h\">風袋の内訳(9 項目)</text>", bx + bw, hu / total * 100.0, s("HU")));

    let biggest = vals.iter().fold(1e-9, |a: f64, v| a.max(v.1));
    for (i, ((key, name, formula, c), v)) in vals.iter().enumerate() {
        let y = 130.0 + i as f64 * 34.0;
        let f = shown(formulas, formula);
        let (head, body) = lines(&f);
        o.push_str(&format!("<rect x=\"10\" y=\"{:.1}\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{c}\"/><text x=\"26\" y=\"{:.1}\" class=\"tf-lab\">{}</text>\
                             <rect x=\"160.0\" y=\"{:.1}\" width=\"{:.1}\" height=\"12\" fill=\"{c}\" rx=\"2\"/>\
                             <text x=\"590\" y=\"{:.1}\" class=\"tf-v\" text-anchor=\"end\">{}kg ・ {}</text>\
                             <text x=\"26\" y=\"{:.1}\" class=\"tf-f\">{}</text>",
                            y + 3.0, y + 12.0, esc(name), y + 2.0, (300.0 * v / biggest).max(1.0), y + 12.0, s(key), pct(*v, hu), y + 27.0,
                            esc(&(if body.is_empty() { head } else { body }).replace("^2", "²"))));
    }
    let hb = shown(formulas, "HBsiki");
    let kind = ["HB590", "HB530"].into_iter().find(|k| hb.contains(k)).map_or("標準(外周+700mm × 積高)".into(), |k| format!("固定物 {k}"));
    let ta = num(p, "coilHeightMm", 0.0);
    let wraps = if ta > TC::ESA_DOUBLE_LIMIT_M * 1000.0 { "> 820mm なので 2 周" } else { "≦ 820mm なので 1 周" };
    o.push_str(&format!("<text x=\"10\" y=\"450.0\" class=\"tf-sm\">ハードボード: {} ・ エサフォーム: 積高 {ta:.1}mm {wraps}</text></svg>", esc(&kind)));
    o
}

/// 1梱包ぶんの図
pub fn figure_html(p: &J) -> String {
    format!("<details class=\"tfig no-print\" open><summary>図で見る(GW をどこから出しているか)</summary><div class=\"tfig-row\">\
             <figure>{}<figcaption>断面図(横から見た模式図)</figcaption></figure><figure>{}<figcaption>重さの内訳</figcaption></figure></div></details>",
            section_svg(p), breakdown_svg(p))
}
