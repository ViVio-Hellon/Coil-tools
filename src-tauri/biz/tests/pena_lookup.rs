//! ペ3 ロットの引き当て・コイル外径・全サイズ: Python の答えと全件同じか
mod common;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use coil_biz::data_sync::Sources;
use coil_biz::lot_lookup;
use coil_biz::pena::all_size::{blocks_in_area, AllSize, Order};
use coil_biz::pena::coil_outer::{self, Results};
use coil_biz::pena::store::Store;
use coil_biz::source_db::{set_locator, Locator};
use common::*;
use serde_json::{json, Value as J};

fn put(path: &Path, what: &J, bom: &str) {
    if !path.parent().unwrap().exists() {
        return;
    }
    let _ = std::fs::remove_file(path);
    match what {
        J::String(t) => std::fs::write(path, format!("{bom}{t}")).unwrap(),
        statements => make_db(path, statements),
    }
}

#[test]
fn ロットの引き当てと近いチップボール() {
    let mut quick = Locator::default();
    (quick.wait, quick.remember) = (Duration::ZERO, Duration::ZERO);
    set_locator(quick);
    let g = golden("ペ3_引き当て.json");
    let mut d = Diff::default();
    for (n, run) in list(&g["runs"]).iter().enumerate() {
        let dir = Temp::new("cpt_lookup");
        let w = dir.0.canonicalize().unwrap_or(dir.0.clone());
        for name in ["台帳", "梱包課", "第2", "アプリ"] {
            std::fs::create_dir_all(w.join(name)).unwrap();
        }
        let p = |t: &str, n: &str| (t.to_string(), n.to_string());
        let seconds: HashMap<String, String> = run["second"][1].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_string())).collect();
        let src = Sources {
            app_dir: w.join("アプリ"), lot_dir: w.join("台帳"),
            lot: vec![p("仕掛ロット", "SIKALOT.sqlite3"), p("仕掛引当", "SIKAHIKI.sqlite3"), p("仕掛受注", "SIKAODR.sqlite3")],
            konpo_dir: w.join("梱包課"), konpo: vec![p("仕掛当工程", s(&run["ls4"]))],
            second_dir: run["second"][0].as_bool().unwrap().then(|| w.join("第2")), second: seconds,
        };
        let of = |v: &J| (w.join(s(&v[0])), s(&v[1]).to_string());
        let results = Results { first: of(&run["results"][0]), second: run["results"].get(1).filter(|v| !v.is_null()).map(of), keep: Duration::ZERO };
        for (i, step) in list(&run["steps"]).iter().enumerate() {
            let op = list(&step[0]);
            let got = match s(&op[0]) {
                "file" => { put(&w.join(s(&op[1])), &op[2], ""); J::Null }
                "rm" => { let _ = std::fs::remove_file(w.join(s(&op[1]))); J::Null }
                "gone" => { let _ = std::fs::rename(w.join(s(&op[1])), w.join(format!("{}_無い", s(&op[1])))); J::Null }
                "back" => {
                    for name in ["台帳", "梱包課", "第2"] {
                        let _ = std::fs::rename(w.join(format!("{name}_無い")), w.join(name));
                    }
                    J::Null
                }
                "lookup" => marked(&lot_lookup::lookup(&src, s(&op[1]), op[2] == true).to_json()),
                "copies" => json!(lot_lookup::refresh_copies(&src)),
                _ => json!(coil_outer::choose(&src, &results, s(&op[1]), s(&op[2]))),
            };
            d.same(|| format!("{n}-{i} {}", step[0].to_string().chars().take(80).collect::<String>()), &step[1], &placed(&got, &w));
        }
    }
    for row in list(&g["tips"]) {
        d.same(|| format!("外径 {}", row[0]), &row[1], &json!(coil_outer::nearest_tip(float(&row[0]))));
    }
    d.end("ペ3 引き当て");
}

#[test]
fn 全サイズ() {
    let g = golden("ペ3_全サイズ.json");
    let mut d = Diff::default();
    for (n, run) in list(&g["runs"]).iter().enumerate() {
        let dir = Temp::new("cpt_allsize");
        let w = dir.0.canonicalize().unwrap_or(dir.0.clone());
        let store = Store::open(&w.join("state.sqlite3"), 0, 15000).unwrap();
        let (csv, db) = (w.join("k.csv").display().to_string(), if run["db"] == true { w.join("m.sqlite3").display().to_string() } else { String::new() });
        let mut svc = None;
        for (i, step) in list(&run["steps"]).iter().enumerate() {
            let op = list(&step[0]);
            let a = |k: usize| s(&op[k]);
            let now = || svc.as_ref().unwrap() as &AllSize;
            let got = match a(0) {
                "csv" => { put(&w.join("k.csv"), &op[1], "\u{feff}"); J::Null }
                "db" => { put(&w.join("m.sqlite3"), &op[1], ""); J::Null }
                "rm" => { let _ = std::fs::remove_file(w.join("m.sqlite3")); J::Null }
                "open" => { svc = Some(AllSize::new(&csv, &db)); J::Null }
                "rows" => {
                    let m = now().master();
                    let rows: Vec<J> = m.rows.iter().map(|r| json!({"name": r.name, "symbol": r.symbol, "kataban": r.kataban, "note": r.note})).collect();
                    json!([rows, m.source, m.kind])
                }
                "submit" => {
                    let w = |k: usize| s(&op[4][k]).to_string();
                    now().submit(&store, &Order { combo: a(1).into(), kensa_no: a(2).into(), three: op[3].as_bool(), w: [w(0), w(1), w(2), w(3)] }).unwrap()
                }
                "prepare" => now().prepare(&store, a(1)).unwrap(),
                "targets" => now().print_targets(&store, a(1)).unwrap(),
                "drift" => json!(now().kataban_drift(&store, a(1)).unwrap()),
                "sheet" => now().sheet(&store, a(1)).unwrap(),
                "state" => now().state(&store).unwrap().into(),
                "refresh" => json!(now().refresh()),
                other => panic!("{other}"),
            };
            d.same(|| format!("{n}-{i} {}", step[0].to_string().chars().take(200).collect::<String>()), &step[1], &placed(&got, &w));
        }
    }
    for row in list(&g["areas"]) {
        d.same(|| format!("範囲 {}", row[0]), &row[1], &json!(blocks_in_area(s(&row[0]))));
    }
    d.end("ペ3 全サイズ");
}
