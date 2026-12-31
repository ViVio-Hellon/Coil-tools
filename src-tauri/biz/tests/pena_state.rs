//! ペ3・ペ4 入力の状態・状態DB・設定・配布設定・手本: Python の答えと全件同じか
mod common;

use std::path::Path;

use coil_biz::pena::config::{Config, Place};
use coil_biz::pena::form::{self, FormState};
use coil_biz::pena::store::{is_network_path, Store};
use coil_biz::pena::{csv_sample, distribution, settings};
use common::*;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Map, Value as J};

fn dec(v: &J) -> J {
    match v {
        J::Object(o) if o.len() == 1 && o.contains_key("f") => json!(float(v)),
        J::Array(a) => a.iter().map(dec).collect(),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), dec(x))).collect()),
        other => other.clone(),
    }
}

#[test]
fn 入力の状態と確かめ() {
    let g = golden("ペ3_状態.json");
    let mut d = Diff::default();
    for row in list(&g["forms"]) {
        let st = FormState::from_json(&dec(&row[0]));
        // Python が思わず止まる形(数にならない番号など)は、画面からは来ない
        if row[1].get("err").is_none() {
            let got = json!([st.to_json(), st.all_coil_empty(), form::check_weight_inputs(&st), form::validate_settings(&st)]);
            d.same(|| format!("状態 {}", row[0]), &row[1], &got);
        }
    }
    let lot = Regex::new(form::LOT_PATTERN).unwrap();
    for row in list(&g["texts"]) {
        let t = s(&row[0]);
        let ken = form::normalize_kensa_no(t);
        let got = json!([lot.is_match(t), ken, form::validate_kensa_no(t), form::validate_kensa_no(&ken), form::weight_number(t).map(f),
                         form::filter_alnum_upper(t), form::filter_numeric_text(t), form::filter_coil_text(t)]);
        d.same(|| format!("文字 {t:?}"), &row[1], &got);
    }
    for row in list(&g["nets"]) {
        d.same(|| format!("共有か {row}"), &row[1], &json!(is_network_path(s(&row[0]))));
    }
    d.end("ペ3 入力の状態");
}

fn act(st: &Store, a: &J) -> Result<J, String> {
    let (n, t) = (|i: usize| a[i].as_i64().unwrap(), |i: usize| s(&a[i]));
    let done = |r: Result<(), String>| r.map(|()| J::Null);
    match s(&a[0]) {
        "header" => Ok(st.header(n(1))?.to_json()),
        "set_header" => done(st.set_header(n(1), t(2), t(3), t(4))),
        "put" => done(st.put_cells(n(1), &list(&a[2]).iter().map(|c| ((c[0].as_i64().unwrap(), c[1].as_i64().unwrap()), s(&c[2]).to_string())).collect())),
        "clear" => done(st.clear_cells(n(1), &list(&a[2]).iter().map(|c| (c[0].as_i64().unwrap(), c[1].as_i64().unwrap())).collect::<Vec<_>>())),
        "cell" => Ok(json!(st.cell(n(1), n(2), n(3))?)),
        "cells" => Ok(st.cells(n(1))?.iter().map(|((r, c), v)| json!([r, c, v])).collect()),
        "tare" => done(st.set_tare(n(1), &dec(&a[2]))),
        "all_tare" => Ok(st.all_tare()?.into_iter().map(|(k, v)| json!([k, v])).collect()),
        "clear_tare" => done(st.clear_tare()),
        "set_kv" => done(st.set_kv(t(1), &dec(&a[2]))),
        "kv" => st.kv(t(1)),
        "del_kv" => done(st.del_kv(t(1))),
        "add_log" => done(st.add_log(t(1), t(2), &dec(&a[3]))),
        "log" => Ok(st.recent_log(n(1))?.into()),
        _ => {
            st.close();
            Ok(J::Null)
        }
    }
}

#[test]
fn 状態のdb() {
    let g = golden("ペ3_状態.json");
    let (mut d, tmp) = (Diff::default(), Temp::new("pena_store"));
    let path = tmp.0.join("state.sqlite3");
    let st = Store::open(&path, 120, 15000).unwrap();
    for (i, step) in list(&g["steps"]).iter().enumerate() {
        d.same(|| format!("{i} {}", step[0]), &step[1], &placed(&marked(&act(&st, &step[0]).unwrap()), &tmp.0));
    }
    st.close();
    let conn = Connection::open(&path).unwrap();
    let mut q = conn.prepare("SELECT name, sql FROM sqlite_master ORDER BY name").unwrap();
    let made: J = q.query_map([], |r| Ok(json!([r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?]))).unwrap().map(Result::unwrap).collect();
    d.same(|| "表の作り".into(), &g["dump"], &made);
    let mut rows = Map::new();
    for name in ["sheet_state", "sheet_cell", "tare_result", "kv_store", "work_log"] {
        let mut q = conn.prepare(&format!("SELECT * FROM {name} ORDER BY 1, 2, 3")).unwrap();
        let n = q.column_count();
        let got = q.query_map([], |r| (0..n).map(|i| Ok(match r.get_ref(i)? {
            rusqlite::types::ValueRef::Integer(i) => json!(i),
            other => json!(other.as_str().unwrap()),
        })).collect::<rusqlite::Result<J>>()).unwrap().map(Result::unwrap).collect::<J>();
        rows.insert(name.into(), got);
    }
    d.same(|| "中身".into(), &g["rows"], &placed(&rows.into(), &tmp.0));
    d.end("ペ3 状態DB");
}

fn described(cfg: &Config) -> J {
    settings::describe(cfg).into_iter().map(|i| {
        let p = i.spec;
        let mut v = json!({
            "key": p.key, "label": p.label, "kind": p.kind, "group": p.group, "help": p.help, "placeholder": p.placeholder, "defaultHint": p.default_hint,
            "restart": p.restart, "required": p.required, "value": i.value, "layer": i.layer, "layerLabel": i.layer_label(), "overridden": i.overridden,
            "choices": p.choices.iter().map(|c| json!([c.0, c.1])).collect::<J>(),
        });
        if let Some((c, at)) = &i.check {
            v["check"] = json!({"ok": c.ok, "level": c.level, "message": c.message});
            v["resolved"] = json!(at);
        }
        v
    }).collect()
}

#[test]
fn 設定と配布設定() {
    let g = golden("ペ4_設定.json");
    let mut d = Diff::default();
    for (n, run) in list(&g["runs"]).iter().enumerate() {
        let tmp = Temp::new("pena_settings");
        let w = tmp.0.canonicalize().map(|p| p.display().to_string().trim_start_matches(r"\\?\").to_string()).unwrap();
        let w = Path::new(&w);
        let once = w.display().to_string().replace('\\', "\\\\");
        let here = |v: &J| -> J { serde_json::from_str(&v.to_string().replace("<W>", &once)).unwrap() };
        for (name, text) in g["first"].as_object().unwrap() {
            let path = w.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, s(text).replace("<W>", &once)).unwrap();
        }
        std::fs::create_dir_all(w.join("app")).unwrap();
        let place = Place {
            root: w.join("pena"), app_root: w.join("app"), local: w.join("local/PackingPenaLabel"), node: "PC-A".into(), default_out: "<既定>".into(),
            distribution: w.join("app").join("配布設定").join("packing_pena_label"), distribution_shown: "配布設定\\packing_pena_label".into(),
            ..Place::default()
        };
        let mut before = J::Null;
        for (i, step) in list(run).iter().enumerate() {
            let (cfg, op) = (Config::load(&place, &|_| None), dec(&here(&step[0])));
            let list_of = |v: &J| distribution::keys_of(Some(v));
            let none = Map::new();
            let vals = op[1].as_object().unwrap_or(&none);
            let got = match s(&op[0]) {
                "put" => {
                    let path = w.join(s(&op[1]));
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, s(&step[0][2]).replace("<W>", &once)).unwrap();
                    Ok(J::Null)
                }
                "config" => {
                    let (mut all, mut layers) = (Map::new(), Map::new());
                    for k in step[1][0].as_object().unwrap().keys() {
                        all.insert(k.clone(), cfg.get(k).clone());
                        if cfg.layer(k) != "default" {
                            layers.insert(k.clone(), json!(cfg.layer(k)));
                        }
                    }
                    Ok(json!([all, layers, cfg.accdb_path(), cfg.export_dir().display().to_string(), cfg.size_master_path().display().to_string()]))
                }
                "save" => settings::save(vals, &cfg),
                "check" => Ok(settings::check_input(&cfg, s(&op[1]), &op[2])),
                "describe" => Ok(described(&cfg)),
                "changed" => Ok(settings::changed_path_keys(vals, &cfg).iter().map(|p| json!(p.key)).collect()),
                "reset" => settings::reset(&cfg),
                "summary" => Ok(distribution::summary(&cfg)),
                "export" => Ok(distribution::export(&cfg, true, &list_of(&op[1])).to_json()),
                "remove" => Ok(distribution::remove(&cfg, true).to_json()),
                "start" => Ok(distribution::apply_on_start(&cfg).to_json()),
                "reapply" => Ok(distribution::reapply(&cfg, true).to_json()),
                _ => Ok(csv_sample::write_sample(&cfg, s(&op[1]), Some(&op[2]))),
            };
            let got = got.unwrap_or_else(|why| json!({"err": why}));
            d.same(|| format!("{n}-{i} {}", step[0]), &step[1], &placed(&marked(&got), w));
            let first = g["first"].as_object().unwrap();
            let files: J = tree(w).into_iter().filter(|(k, v)| first.get(k).is_none_or(|f| f == "x" && v != "x")).collect::<Map<_, _>>().into();
            let files = placed(&files, w);
            let same = files == before || before.is_null() && files.as_object().unwrap().is_empty();
            d.same(|| format!("{n}-{i} {} のファイル", step[0]), &step[2], if same { &J::Null } else { &files });
            before = files;
        }
    }
    d.end("ペ4 設定");
}
