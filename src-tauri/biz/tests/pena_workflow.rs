//! ペ3 サイズを選ぶ → 重量反映 → 計算 → 印刷・記録 の流れ: Python の答え・状態DB・記録のファイルが全件同じか
mod common;

use std::path::Path;
use std::time::Duration;

use coil_biz::data_sync::Sources;
use coil_biz::pena::access_bridge::AccessBridge;
use coil_biz::pena::all_size::Order;
use coil_biz::pena::coil_outer::Results;
use coil_biz::pena::config::{Config, Place};
use coil_biz::pena::form::FormState;
use coil_biz::pena::material_repo::MaterialRepo;
use coil_biz::pena::size_master::SizeMaster;
use coil_biz::pena::store::Store;
use coil_biz::pena::workflow::{Stale, Workflow};
use coil_biz::source_db::{set_locator, Locator};
use common::*;
use rusqlite::Connection;
use serde_json::{json, Map, Value as J};
use sha2::{Digest, Sha256};

/// 見本と同じ指紋(鍵の順にそろえる)
fn digest(v: &J) -> String {
    let sum = Sha256::digest(coil_biz::pyjson::dumps_sorted(v).as_bytes());
    sum[..6].iter().map(|b| format!("{b:02x}")).collect()
}

const TABLES: [&str; 5] = ["sheet_state", "sheet_cell", "tare_result", "kv_store", "work_log"];

fn dump(w: &Path) -> Vec<J> {
    let conn = Connection::open(w.join("state.sqlite3")).unwrap();
    TABLES.iter().map(|t| {
        let mut st = conn.prepare(&format!("SELECT * FROM {t} ORDER BY 1, 2, 3")).unwrap();
        let n = st.column_count();
        let rows: Vec<J> = st.query_map([], |r| (0..n).map(|i| Ok(match r.get::<_, rusqlite::types::Value>(i)? {
            rusqlite::types::Value::Integer(i) => json!(i),
            rusqlite::types::Value::Real(x) => f(x),
            rusqlite::types::Value::Text(t) => json!(t),
            _ => J::Null,
        })).collect::<rusqlite::Result<J>>()).unwrap().map(Result::unwrap).collect();
        placed(&json!(rows), w)
    }).collect()
}

fn records(w: &Path, dir: &str, out: &mut Map<String, J>) {
    let base = w.join(dir);
    let mut todo = vec![base.clone()];
    while let Some(at) = todo.pop() {
        for e in std::fs::read_dir(&at).into_iter().flatten().flatten() {
            let path = e.path();
            let name = path.strip_prefix(&base).unwrap().display().to_string().replace('\\', "/");
            if path.is_dir() {
                todo.push(path);
            } else if name.contains("ペナラベル記録") {
                let name = regex::Regex::new(r"_20\d\d-\d\d").unwrap().replace(&name, "").into_owned();
                let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
                out.insert(format!("{dir}/{name}"), json!(text));
            }
        }
    }
}

fn stale(s: Result<Stale, String>) -> J {
    let s = s.unwrap();
    json!({"stale": s.stale, "input": s.input, "material": s.material})
}

#[test]
fn 流れ() {
    let mut quick = Locator::default();
    (quick.wait, quick.remember) = (Duration::ZERO, Duration::ZERO);
    set_locator(quick);
    let g = golden("ペ3_流れ.json");
    let mut d = Diff::default();
    for (n, run) in list(&g["runs"]).iter().enumerate() {
        let dir = Temp::new("cpt_flow");
        let w = dir.0.canonicalize().unwrap_or(dir.0.clone());
        let p = |rel: &str| w.join(rel).display().to_string();
        for name in ["台帳", "梱包課", "アプリ", "local/PackingPenaLabel/config"] {
            std::fs::create_dir_all(w.join(name)).unwrap();
        }
        make_db(&w.join("梱包課/LS4LOT.sqlite3"), &g["slips"]);
        make_db(&w.join("m.sqlite3"), &g["base"]);
        std::fs::write(w.join("m.csv"), s(&g["csv"])).unwrap();
        let source = s(&run["config"][0]);
        let local = json!({
            "material_db_file": if source == "csv" { String::new() } else { p("m.sqlite3") }, "material_csv_file": if source == "db" { String::new() } else { p("m.csv") },
            "kataban_csv_file": p("k.csv"), "line_name": " L1 ", "test_mode": run["config"][1], "record_dir": p("記録"), "record_format": run["config"][2],
            "quick_height_width_override": {"73.0": 80}, "material_refresh_sec": 0, "prefer_access": false,
        });
        std::fs::write(w.join("local/PackingPenaLabel/config/local.json"), local.to_string()).unwrap();
        let place = Place {
            root: repo().join("modules/packing_pena_label"), local: w.join("local").join("PackingPenaLabel"), version: "P".into(), app_version: "A".into(), code_stamp: "S".into(),
            pc: "PC-A".into(), user: "U".into(), ..Place::default()
        };
        let cfg = Config::load(&place, &|_| None);
        let src = Sources {
            app_dir: w.join("アプリ"), lot_dir: w.join("台帳"),
            lot: [("仕掛ロット", "SIKALOT.sqlite3"), ("仕掛引当", "SIKAHIKI.sqlite3"), ("仕掛受注", "SIKAODR.sqlite3")].map(|(a, b)| (a.to_string(), b.to_string())).into(),
            konpo_dir: w.join("梱包課"), konpo: vec![("仕掛当工程".into(), "LS4LOT.sqlite3".into())], ..Sources::default()
        };
        let results = Results { first: (w.join("梱包課"), "LS4LOT".into()), ..Results::default() };
        let store = Store::open(&w.join("state.sqlite3"), 0, 15000).unwrap();
        let repo = MaterialRepo::new(cfg.places(), AccessBridge::new(&w, Duration::from_secs(5)), Duration::ZERO);
        let master = SizeMaster::new(Some(&cfg.size_master_path()));
        let wf = Workflow::new(store.clone(), master, repo, cfg, Box::new(move || Ok((src.clone(), results.clone()))));
        let st = |cur: &J| -> FormState {
            let mut st = wf.load_state().unwrap();
            st.merge(cur);
            st
        };
        let mut before = vec![J::Null; TABLES.len()];
        let mut logs = 0;
        for (i, step) in list(&run["steps"]).iter().enumerate() {
            let op = list(&step[0]);
            let (here, away) = (w.join("m.sqlite3"), w.join("m.away"));
            let int = |k: usize| op[k].as_i64().unwrap();
            let got = match s(&op[0]) {
                "edit" => {
                    if here.exists() {
                        let _ = Connection::open(&here).unwrap().execute(s(&op[1][0]), []);
                    }
                    Ok(J::Null)
                }
                "gone" | "back" => {
                    let (from, to) = if op[0] == "gone" { (&here, &away) } else { (&away, &here) };
                    if from.exists() {
                        std::fs::rename(from, to).unwrap();
                    }
                    Ok(J::Null)
                }
                "state" => Ok(wf.load_state().unwrap().to_json()),
                "put" => {
                    let mut now = wf.load_state().unwrap().to_json();
                    now.as_object_mut().unwrap().extend(op[1].as_object().unwrap().clone());
                    store.set_kv("form_state", &now).map(|_| J::Null)
                }
                "size" => wf.select_size(&mut st(&op[2]), int(1)),
                "check" => wf.select_checkbox(&mut st(&op[3]), int(1), op[2] == true),
                "weight" => wf.apply_weight(&mut st(&op[1])),
                "tare" => wf.calc_tare(&mut st(&op[1])),
                "list" => wf.calc_list(&st(&op[1])),
                "clear" => wf.clear_all(&mut st(&op[1])),
                "targets" => wf.print_targets(&st(&op[1])),
                "quick" => wf.quick_height(&st(&op[1]), float(&op[2])),
                "lot" => wf.lookup_lot(&mut st(&op[1]), s(&op[2])),
                "view" => wf.label_view(int(1)),
                "stale" => Ok(json!([stale(wf.calc_stale(None)), stale(wf.tare_stale(None)), stale(wf.list_stale())])),
                "refresh" => Ok(json!(wf.refresh_label_sheets(true))),
                "all" => {
                    let t = |k: usize| s(&op[4][k]).to_string();
                    let order = Order { combo: s(&op[1]).into(), kensa_no: s(&op[2]).into(), three: op[3].as_bool(), w: [t(0), t(1), t(2), t(3)] };
                    wf.all_size.submit(&store, &order).map(|v| v["message"].clone())
                }
                "print" => {
                    let args: Vec<_> = list(&op[2]).iter().map(|a| (s(&a[0]).to_string(), s(&a[1]).to_string())).collect();
                    wf.record_print(s(&op[1]), &args, op[3] == true, s(&op[4]))
                }
                other => panic!("{other}"),
            };
            let mut got = placed(&got.map_or(json!({"err": true}), |v| marked(&v)), &w);
            if step[1].get("digest").is_some() {
                got = json!({"digest": digest(&got)});
            }
            let what = || format!("{n}-{i} {}", step[0].to_string().chars().take(260).collect::<String>());
            d.same(what, &step[1], &got);
            let now = dump(&w);
            let changed: Map<String, J> = TABLES.iter().zip(&now).zip(&before).filter(|((_, v), old)| v != old).map(|((t, v), _)| (t.to_string(), json!(digest(v)))).collect();
            d.same(|| format!("{} の状態DB", what()), &step[2], &changed.into());
            let rows: Vec<J> = list(&now[4])[logs..].iter().map(|r| json!([r[1], r[2], r[3]])).collect();
            d.same(|| format!("{} の記録", what()), &step[3], &json!(rows));
            logs = list(&now[4]).len();
            before = now;
        }
        let mut files = Map::new();
        records(&w, "local", &mut files);
        records(&w, "記録", &mut files);
        d.same(|| format!("{n} 記録のファイル"), &run["files"], &placed(&files.into(), &w));
    }
    d.end("ペ3 流れ");
}
