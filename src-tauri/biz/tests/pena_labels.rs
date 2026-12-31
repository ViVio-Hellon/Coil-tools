//! ペ2 風袋計算の中身・バーコード・ラベルの割り付け: Python の答えと全件同じか
mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use coil_biz::pena::label_align::{self, Calibration};
use coil_biz::pena::label_sheet_master::LabelSheetMaster;
use coil_biz::pena::label_layout::{self, CellMap, CoilInfo};
use coil_biz::pena::material_table::MaterialTable;
use coil_biz::pena::size_extra::{ExtraSize, SizeExtra};
use coil_biz::pena::size_master::{self, Overlay, SizeMaster};
use coil_biz::pena::tare_calc::{self, Pack};
use coil_biz::pena::{barcode39, label_sheet, list_calc, tare_figure};
use coil_biz::pyjson::dumps_sorted;
use common::*;
use serde_json::{json, Value as J};
use sha2::{Digest, Sha256};

const GOLDEN: &str = "ペ2_ラベル.json";

fn digest(text: &str) -> J {
    json!(hex(&Sha256::digest(text.as_bytes())[..6]))
}

/// 小数を見本の書き方に
fn enc_all(v: &J) -> J {
    match v {
        J::Number(n) if n.is_f64() => f(n.as_f64().unwrap()),
        J::Array(a) => J::Array(a.iter().map(enc_all).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), enc_all(x))).collect()),
        other => other.clone(),
    }
}

/// 見本の書き方 → JSON の値
fn dec_all(v: &J) -> J {
    match v {
        J::Object(o) if o.len() == 1 && o.contains_key("f") => json!(float(v)),
        J::Array(a) => J::Array(a.iter().map(dec_all).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), dec_all(x))).collect()),
        other => other.clone(),
    }
}

fn tables(g: &J) -> Vec<MaterialTable> {
    list(&g["tables"]).iter().map(|t| {
        let fields = list(&t[0]).iter().map(|x| s(x).to_string()).collect();
        MaterialTable::new(fields, list(&t[1]).iter().map(|r| list(r).iter().map(value).collect()).collect(), "x")
    }).collect()
}

#[test]
fn 風袋計算と図() {
    let g = golden(GOLDEN);
    let tables = tables(&g);
    let mut d = Diff::default();
    for (i, t) in tables.iter().enumerate() {
        d.same(|| format!("指紋 {i}"), &g["hashes"][i], &json!(t.content_hash()));
        d.same(|| format!("一覧 {i}"), &g["rows"][i], &json!(t.as_rows()));
    }
    for row in list(&g["packs"]) {
        let p = &row[1];
        let pack = Pack {
            coils: float(&p["coils"]), coil_no: p["coil_no"].as_i64().unwrap(), width_mm: float(&p["width"]), tip: s(&p["tip"]),
            cb_key: s(&p["cb"]), ob_idx: p["ob"].as_i64().unwrap(), t1: float(&p["t1"]), t2: float(&p["t2"]),
            take1: p["take1"].as_bool().unwrap(), take2: p["take2"].as_bool().unwrap(),
        };
        let m = tare_calc::calculate_materials(&tables[row[0].as_u64().unwrap() as usize], &pack).unwrap();
        d.same(|| format!("計算 {p} → {}", m.to_json()), &row[2], &digest(&dumps_sorted(&m.to_json())));
        let payload = tare_calc::tare_payload(&m, &pack).unwrap();
        let got = if row[3].is_string() { digest(&dumps_sorted(&payload)) } else { payload.clone() };
        d.same(|| format!("表 {p}"), &row[3], &got);
        d.same(|| format!("NW・GW {p}"), &row[4], &json!(tare_calc::form_values(&m).unwrap()));
        d.same(|| format!("図 {p}"), &row[5], &digest(&tare_figure::figure_html(&payload)));
    }
    for row in list(&g["odd_figures"]) {
        d.same(|| format!("断面図 {}", row[0]), &row[1], &json!(tare_figure::section_svg(&row[0])));
        d.same(|| format!("内訳 {}", row[0]), &row[2], &json!(tare_figure::breakdown_svg(&row[0])));
    }
    for row in list(&g["lists"]) {
        let a = &row[1];
        let pack = Pack {
            coils: 0.0, coil_no: 0, width_mm: float(&a[0]), tip: s(&a[1]), t1: float(&a[2]), t2: float(&a[3]),
            take1: a[4].as_bool().unwrap(), take2: a[5].as_bool().unwrap(), cb_key: s(&a[6]), ob_idx: a[7].as_i64().unwrap(),
        };
        let got = list_calc::build_list(&tables[row[0].as_u64().unwrap() as usize], &pack).unwrap();
        d.same(|| format!("羅列 {a}"), &row[2], &digest(&dumps_sorted(&got)));
    }
    for row in list(&g["heights"]) {
        d.same(|| format!("積み高さ {}", row[0]), &row[1], &list_calc::quick_height(float(&row[0][0]), float(&row[0][1])).unwrap());
    }
    d.end("ペ2 風袋計算と図");
}

/// ペナラベルの見本(4200通り。VBA と照らした計算が変わっていないかを Python の側でも見ているもの)
#[test]
fn 風袋計算の全部の組み合わせ() {
    let want: J = serde_json::from_str(&std::fs::read_to_string(
        repo().join("modules/packing_pena_label/tests/golden/tare_golden.json")).unwrap()).unwrap();
    let table = &tables(&golden(GOLDEN))[0];
    let master = SizeMaster::new(None);
    let mut d = Diff::default();
    for (key, prints) in want.as_object().unwrap() {
        let part: Vec<&str> = key.split('|').collect();
        let cfgs: Vec<_> = master.all().filter(|c| c.base_name == part[0]).collect();
        let (cb, ob, coil_no, take1, take2) = match part[1] {
            "丈1" => ("", cfgs[0].ob_idx, 1, true, false),
            "丈2" => ("", cfgs[1].ob_idx, 3, false, true),
            "同時" => (cfgs[0].cb_key.as_str(), 0, 1, true, true),
            _ => (cfgs[0].cb_key.as_str(), 0, 3, true, true),
        };
        for (i, print) in list(prints).iter().enumerate() {
            let pack = Pack { coils: i as f64 + 1.0, coil_no, width_mm: cfgs[0].width_mm, tip: part[2], cb_key: cb, ob_idx: ob, t1: 101.35, t2: 99.8, take1, take2 };
            let m = tare_calc::calculate_materials(table, &pack).unwrap();
            let all = json!({"mat": m.to_json(), "payload": tare_calc::tare_payload(&m, &pack).unwrap()});
            d.same(|| format!("{key} {}本", i + 1), print, &digest(&dumps_sorted(&all)));
        }
    }
    d.end("ペ2 風袋計算の全部の組み合わせ");
}

/// 作り物のフォントを置く
fn fonts(g: &J, dir: &Path) {
    for (name, body) in g["fonts"].as_object().unwrap() {
        std::fs::write(dir.join(name), unhex(s(body))).unwrap();
    }
}

#[test]
fn バーコード() {
    let g = golden(GOLDEN);
    let tmp = Temp::new("pena_fonts");
    fonts(&g, &tmp.0);
    let mut d = Diff::default();
    let found = barcode39::list_fonts(&tmp.0);
    d.same(|| "フォントの一覧".into(), &g["found"], &json!(found));
    for r in list(&g["codes"]) {
        let (t, w, h, size) = (s(&r[0]), float(&r[1][0]), float(&r[1][1]), float(&r[1][2]));
        d.same(|| format!("添える文字 {t:?}"), &r[2], &json!(barcode39::caption(t)));
        d.same(|| format!("幅 {t:?}"), &r[3], &barcode39::modules(t).map_or(json!({"err": true}), f));
        let svg = barcode39::svg(t, w, h, size).map_or(json!({"err": true}), |x| if s_or(&r[4]).starts_with("<svg") { json!(x) } else { digest(&x) });
        d.same(|| format!("SVG {t:?}"), &r[4], &svg);
        d.same(|| format!("フォント {t:?} {}", r[5]), &r[7], &json!(barcode39::font_html(t, w, h, s(&r[6]), size, Some(&tmp.0.join(s(&r[5]))))));
    }
    for r in list(&g["widths"]) {
        let got = barcode39::text_width_em(&tmp.0.join(s(&r[0])), s(&r[1])).map_or(J::Null, f);
        d.same(|| format!("文字の幅 {r}"), &r[2], &got);
    }
    for r in list(&g["picks"]) {
        d.same(|| format!("フォント選び {r}"), &r[1], &json!(barcode39::pick_font_file(&found, s(&r[0]))));
    }
    for r in list(&g["css"]) {
        d.same(|| format!("CSS {r}"), &json!([r[1], r[2]]), &json!([barcode39::css_family_name(s(&r[0])), barcode39::css_url_path(s(&r[0]))]));
    }
    d.end("ペ2 バーコード");
}

fn s_or(v: &J) -> &str {
    v.as_str().unwrap_or("")
}

fn cells(m: &CellMap) -> J {
    json!(m.iter().map(|((r, c), v)| json!([r, c, v])).collect::<Vec<_>>())
}

#[test]
fn 台紙へ書く値と印刷の割り付け() {
    let g = golden(GOLDEN);
    let tmp = Temp::new("pena_sheet");
    fonts(&g, &tmp.0);
    let mut d = Diff::default();
    for r in list(&g["weights"]) {
        d.same(|| format!("重さ {r}"), &r[1], &or_err(label_layout::weight_text(s(&r[0])), |t| json!(t)));
    }
    for r in list(&g["layout"]) {
        let (ken, wt, kata, take) = (s(&r[0]), s(&r[1]), s(&r[2]), r[3].as_i64().unwrap());
        d.same(|| format!("セル {ken}"), &r[4], &cells(&label_layout::build_label_cells(ken, wt, kata, take)));
        d.same(|| format!("ラベル {ken}"), &r[5], &json!(label_layout::build_label_rows(ken, wt, kata, take).unwrap()));
    }
    let info = |h: &str, ta: &str, nw: &str, gw: &str| CoilInfo { coil_h: h.into(), ta: ta.into(), nw: nw.into(), gw: gw.into() };
    let (a, b) = (info("11", "900.0", "1.1", "3.0"), info("10", "850.0", "2.2", "4.0"));
    for r in list(&g["info"]) {
        let (data, extra) = (r[0].as_i64().unwrap(), r[1].as_i64().unwrap());
        d.same(|| format!("本数の欄 {data}"), &r[2], &cells(&label_layout::build_coil_info_cells(data, extra, [&a, &b])));
        d.same(|| format!("消す欄 {data}"), &r[3], &json!(label_layout::clear_coil_info_cells(data, extra)));
    }
    for r in list(&g["fits"]) {
        d.same(|| format!("字の大きさ {r}"), &r[2], &f(label_sheet::fit_font_mm(s(&r[0]), float(&r[1][0]), float(&r[1][1]))));
    }
    let path = tmp.0.join("stock.json");
    let blocks = |count: usize| {
        let labels = list(&g["labels"])[..count].iter().map(|l| l.as_object().unwrap().clone()).collect();
        [label_sheet::Block { header: g["head"].as_object().unwrap().clone(), labels }]
    };
    for r in list(&g["sheets"]) {
        std::fs::write(&path, s(&g["stocks"][s(&r[0])])).unwrap();
        let stock = label_sheet::get_stock(&path, s(&r[1]));
        let cal = Calibration { offset_x: float(&r[3][0]), offset_y: float(&r[3][1]), scale_pct: float(&r[3][2]) };
        let font: Option<(String, PathBuf)> = r[5].as_array().map(|a| (s(&a[0]).into(), tmp.0.join(s(&a[1]))));
        let style = label_sheet::Style { cal, guides: r[4].as_bool().unwrap(), font: font.as_ref().map(|x| (x.0.as_str(), Some(x.1.as_path()))) };
        let name = || format!("{} {} {}枚 {}", r[0], r[1], r[2], r[3]);
        d.same(|| format!("紙面 {}", name()), &r[6], &or_err(label_sheet::render_blocks(&stock, &blocks(r[2].as_u64().unwrap() as usize), &style), |h| digest(&h)));
        d.same(|| format!("試し刷り {}", name()), &r[7], &digest(&label_sheet::render_ruler_page(&stock, cal)));
    }
    let stock = label_sheet::get_stock(&repo().join("modules/packing_pena_label/data/label_stock.json"), "");
    d.same(|| "1枚の紙面".into(), &g["page"], &json!(label_sheet::render_blocks(&stock, &blocks(1), &Default::default()).unwrap()));
    d.end("ペ2 台紙へ書く値と印刷の割り付け");
}

#[test]
fn 位置合わせ() {
    let g = golden(GOLDEN);
    let mut d = Diff::default();
    let cal = |v: &J| Calibration { offset_x: float(&v[0]), offset_y: float(&v[1]), scale_pct: float(&v[2]) };
    let show = |r: Result<label_align::AlignResult, String>| r.map_or_else(|e| json!(e), |a| {
        let mut v = enc_all(&a.to_json());
        // 「nan」と打たれたとき。JSON には書けないので、値のほうを比べる
        (v["offsetXMm"], v["offsetYMm"], v["scalePct"]) = (f(a.cal.offset_x), f(a.cal.offset_y), f(a.cal.scale_pct));
        v
    });
    for r in list(&g["plans"]) {
        let a = dec_all(&r[1]);
        d.same(|| format!("測った値から {} {a}", r[0]), &r[2], &show(label_align::plan(cal(&r[0]), &a[0], &a[1], &a[2], &a[3])));
    }
    for r in list(&g["nudges"]) {
        let a = dec_all(&r[1]);
        d.same(|| format!("少し動かす {} {a}", r[0]), &r[2], &show(label_align::nudge(cal(&r[0]), &a[0], &a[1], &a[2])));
    }
    for r in list(&g["words"]) {
        d.same(|| format!("言葉 {}", r[0]), &json!([r[1], r[2]]), &json!([label_align::describe(cal(&r[0]), false), label_align::describe(cal(&r[0]), true)]));
    }
    d.end("ペ2 位置合わせ");
}

fn state(m: &SizeMaster) -> J {
    let all: Vec<J> = m.all().map(|c| {
        let mut v = c.to_json();
        v["clears"] = json!(c.clears_coil_on_select());
        v["extra"] = json!(m.is_extra(c.ob_idx));
        v["note"] = json!(m.note_of(&c.base_name));
        v["byName"] = json!(m.width_from_sheet_name(c.ob_idx));
        v
    }).collect();
    let pairs: Vec<_> = [0, 1, 6, 7, 108, 112, 116].into_iter().map(|i| m.cb_to_pair(i)).collect();
    let none = json!([m.display_name(77), m.sheet_name(77), coil_biz::pynum::repr(m.width_of(77))]);
    digest(&dumps_sorted(&enc_all(&json!({"all": all, "pairs": pairs, "none": none}))))
}

#[test]
fn サイズ構成() {
    let g = golden(GOLDEN);
    let mut d = Diff::default();
    for first in list(&g["masters"]) {
        let tmp = Temp::new("pena_size");
        let name = first[0].as_str();
        let (path, other) = (tmp.0.join("size.json"), tmp.0.join("other.json"));
        if let Some(n) = name {
            std::fs::write(&path, s(&g["jsons"][n])).unwrap();
        }
        let mut watched = path.clone();
        let mut m = SizeMaster::new(name.map(|_| path.as_path()));
        for (i, st) in list(&first[1]).iter().enumerate() {
            let arg = dec_all(&st[1]);
            let got = match s(&st[0]) {
                "足す" => json!(m.apply_extra(list(&arg).iter().map(|r| ExtraSize {
                    ob_idx: r["obIdx"].as_i64().unwrap(), base_name: s(&r["baseName"]).into(), width_mm: r["widthMm"].as_f64().unwrap(),
                    kataban: s(&r["kataban"]).into(), symbol: s(&r["symbol"]).into(), note: s(&r["note"]).into(),
                }).collect())),
                "重ねる" => json!(m.apply_label_overlay(list(&arg).iter()
                    .map(|r| (r[0].as_i64().unwrap(), (s(&r[1]).to_string(), s(&r[2]).to_string()))).collect::<Overlay>())),
                "消す" => {
                    let _ = std::fs::remove_file(&watched);
                    json!(m.refresh_if_changed())
                }
                "読み直す" => {
                    if let Some(n) = arg.as_str() {
                        std::fs::write(&other, s(&g["jsons"][n])).unwrap();
                        watched = other.clone();
                    }
                    json!(m.reload(arg.as_str().map(|_| other.as_path())))
                }
                _ => J::Null,
            };
            d.same(|| format!("{name:?} {i} {} の答え", st[0]), &st[2], &got);
            d.same(|| format!("{name:?} {i} {} のあと", st[0]), &st[3], &state(&m));
        }
    }
    for r in list(&g["sizes"]) {
        d.same(|| format!("サイズ名 {r}"), &r[1], &json!(size_master::normalize_size_name(s(&r[0]))));
    }
    for r in list(&g["select"]) {
        d.same(|| format!("足したサイズか {r}"), &r[2], &json!(size_master::is_extra_selection(s(&r[0]), r[1].as_i64().unwrap())));
    }
    d.end("ペ2 サイズ構成");
}

#[test]
fn 共有マスタの足したサイズとラベル台紙一覧() {
    let g = golden(GOLDEN);
    let tmp = Temp::new("pena_shared");
    let db = tmp.0.join("master.sqlite3");
    let (mut extra, mut sheet) = (SizeExtra::new(Duration::ZERO), LabelSheetMaster::new(Duration::ZERO));
    let mut d = Diff::default();
    for (i, r) in list(&g["shared"]).iter().enumerate() {
        let what = s(&r[0]);
        match what {
            "表あり" | "表なし" => {
                let _ = std::fs::remove_file(&db);
                make_db(&db, &if what == "表あり" { g["good"].clone() } else { json!([["CREATE TABLE x (a)"]]) });
            }
            "壊れた" => std::fs::write(&db, b"not a database".repeat(100)).unwrap(),
            "消えた" => std::fs::remove_file(&db).unwrap(),
            _ => {}
        }
        let path = if what == "空の道" { PathBuf::new() } else { db.clone() };
        let rows: Vec<J> = extra.load(&path, false).iter().map(|x| json!({
            "obIdx": x.ob_idx, "baseName": x.base_name, "widthMm": x.width_mm, "kataban": x.kataban, "symbol": x.symbol, "note": x.note,
        })).collect();
        let over: Vec<J> = sheet.load(&path, false).iter().map(|(k, v)| json!([k, v.0, v.1])).collect();
        d.same(|| format!("{i} {what}"), r, &enc_all(&json!([what, rows, extra.ok, !extra.last_error.is_empty(), over, sheet.serving_stale, !sheet.last_error.is_empty()])));
    }
    d.end("ペ2 共有マスタの足したサイズとラベル台紙一覧");
}
