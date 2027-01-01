//! 資1 員数の計算: Python の答えと全件同じか・VBA の実績と同じか
#![allow(non_snake_case)]
mod common;

use coil_biz::material::models::*;
use coil_biz::material::{burr_split, calc_service, order, outer_condition, special_rules};
use coil_biz::pynum::{strip, Num};
use coil_biz::vba;
use common::*;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value as J};

/// Python の試験と同じ、凍らせたマスタと台帳(メモリの DB。実データ・手元DB には触らない)
fn master() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    let base = repo().join("modules/packing_material_calculation");
    conn.execute_batch(&std::fs::read_to_string(repo().join("src-tauri/biz/src/material/schema.sql")).unwrap()).unwrap();
    for name in ["tests/data/照合データ.sql", "tests/data/照合_包装仕様マスタ.sql",
                 "tests/data/照合データ_書き出しから.sql"] {
        conn.execute_batch(&std::fs::read_to_string(base.join(name)).unwrap()).unwrap();
    }
    conn
}

fn finish(state: &CalcState, r: &calc_service::CalcResult, fields: &[&str]) -> Vec<J> {
    let all = state.r.fields();
    let values: Vec<&str> = fields.iter().map(|n| all.iter().find(|(k, _)| k == n).unwrap().1).collect();
    vec![json!(r.ok), json!(r.reason), f(r.total_ripla), json!(r.shape.kind), json!(r.shape.bars),
         json!(values), json!(state.flags), json!(state.messages)]
}

#[test]
fn 計算が全件同じ() {
    let g = golden("資1_員数.json");
    let conn = master();
    let names = |key: &str| list(&g[key]).iter().map(s).collect::<Vec<_>>();
    let (fields, order_fields, spec_fields) = (names("result_fields"), names("order_fields"), names("spec_fields"));
    assert_eq!(fields.len(), Results::NAMES.len());
    let mut d = Diff::default();
    for case in list(&g["cases"]) {
        let (ins, outer, stack) = (s(&case[1]), s(&case[2]), s(&case[3]));
        conn.execute_batch("BEGIN").unwrap();
        if !case[5].is_null() {
            conn.execute(&format!("INSERT OR REPLACE INTO 包装仕様 ({}) VALUES ({})", spec_fields.join(","),
                                  vec!["?"; spec_fields.len()].join(",")),
                         params_from_iter(list(&case[5]).iter().map(s))).unwrap();
        }
        if !case[6].is_null() {
            conn.execute_batch(&format!("CREATE TABLE \"{}\" (id INTEGER PRIMARY KEY, 包装仕様No TEXT, 順番 INTEGER, \
                                         外径_以上 REAL, 外径_以下 REAL, パレット種類 TEXT)", outer_condition::TABLE)).unwrap();
            for row in list(&case[6]) {
                conn.execute(&format!("INSERT INTO \"{}\" (包装仕様No, 順番, 外径_以上, 外径_以下, パレット種類) \
                                       VALUES (?, ?, ?, ?, ?)", outer_condition::TABLE),
                             params_from_iter(list(row).iter().map(value))).unwrap();
            }
        }
        let fresh = || {
            let mut state = CalcState { LOT: "A123456".into(), 検入数: ins.into(), 外径: outer.into(), ..Default::default() };
            for (name, v) in order_fields.iter().zip(list(&case[0])) {
                assert!(state.order.set(name, s(v)));
            }
            state
        };
        let start = || -> Num<J> {
            let mut state = fresh();
            let r = calc_service::calculate(&conn, &mut state)?;
            Ok(json!(finish(&state, &r, &fields)))
        };
        let by_hand = || -> Num<J> {
            let mut state = fresh();
            state.r.積数 = stack.into();
            let r = calc_service::recalculate_from_stack(&conn, &mut state, None)?;
            Ok(json!(finish(&state, &r, &fields)))
        };
        let by_burr = || -> Num<J> {
            let mut state = fresh();
            let n = |i: usize| case[4][i].as_i64().unwrap();
            let r = burr_split::calculate(&conn, &state, n(0), n(1))?;
            let mut out = vec![json!(r.ok), json!(r.reason)];
            out.extend([r.上本数, r.下本数, r.残り検入数, r.積数, r.上台数, r.下台数, r.台数].map(f));
            if r.ok && r.積数 > 0.0 {
                burr_split::transfer(&mut state, &r)?;
                let c = calc_service::recalculate_from_stack(&conn, &mut state, Some(r.台数))?;
                out.extend(finish(&state, &c, &fields));
            }
            Ok(json!(out))
        };
        let what = |how: &str| format!("{how} {} 検入数={ins} 外径={outer} 積数={stack} バリ={} 仕様={}", case[0], case[4], case[5]);
        d.same(|| what("計算Start"), &case[7], &or_err(start(), |x| x));
        d.same(|| what("積数の手直し"), &case[8], &or_err(by_hand(), |x| x));
        d.same(|| what("バリ揃え"), &case[9], &or_err(by_burr(), |x| x));
        conn.execute_batch("ROLLBACK").unwrap();
    }
    for row in list(&g["notes"]) {
        let got = special_rules::program_rule_notes(s(&row[0]), s(&row[1]), row[2].as_bool().unwrap());
        d.same(|| format!("札 {row}"), &row[3], &json!(got));
    }
    for row in list(&g["outer_steps"]) {
        d.same(|| format!("外径の段 {row}"), &row[1], &f(special_rules::pallet_width_by_outer(float(&row[0]))));
    }
    d.end("資1 計算");
}

fn order_json(info: Option<OrderInfo>) -> J {
    info.map_or(J::Null, |i| J::Object(i.fields().into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect()))
}

#[test]
fn 受注の展開が全件同じ() {
    let g = golden("資1_受注.json");
    let conn = master();
    for row in list(&g["extra"]) {
        conn.execute("INSERT INTO 仕掛受注 (受注番号, 包装仕様NO, 製品単重, 受注板厚, 受注板幅, コイル外径_MAX, 梱包単位_枚数, \
                      材質_比重) VALUES (?, '1C0118XY', ?, ?, ?, ?, ?, ?)", params_from_iter(list(row).iter().map(value))).unwrap();
    }
    let mut d = Diff::default();
    for row in list(&g["rows"]) {
        d.same(|| format!("受注 {}", row[0]), &row[1], &or_err(order::expand_order(&conn, s(&row[0])), order_json));
    }
    d.end("資1 受注の展開");
}

// ------------------------------------------------------------------ VBA の実績
/// CSV(引用符・中の改行つき)
fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut it = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => cell.push(it.next().unwrap()),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// `docs/検証/VBA実績.csv`(現行 VBA の画面に出た値)と、値・色まで同じか。Python の `test_vba照合` と同じ決まり
#[test]
fn VBAの実績と同じ() {
    let sheet = repo().join("modules/packing_material_calculation/docs/検証/VBA実績.csv");
    let rows = csv(&std::fs::read_to_string(sheet).unwrap());
    let head = &rows[0];
    let columns = ["パレット種類", "パレット名称", "パレットサイズ", "積数", "台数", "Re_積数", "Re_台数", "総高さ", "コイル間",
                   "リプラサイズ", "最下部本数", "最下部長さ", "最下部長さ_短", "長い本数", "短い本数", "リプラ長さ", "本数",
                   "IMI中間長さ", "IMI中間本数", "緩衝材", "HB枚数", "TotalC"];
    let conn = master();
    let (mut compared, mut waiting) = (0, 0);
    for row in &rows[1..] {
        let get = |name: &str| strip(row.get(head.iter().position(|h| h == name).unwrap()).map_or("", |v| v)).to_string();
        let lot = get("LotNo");
        let refused = get("断られた");
        if refused.is_empty() && columns.iter().all(|c| get(c).is_empty()) {
            waiting += 1;
            continue;                                  // まだ VBA の値を書き写していない行
        }
        let (known, _) = { let k = get("既知の違い"); k.split_once('|').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((k, String::new())) };
        let known: Vec<&str> = known.split(',').map(strip).filter(|x| !x.is_empty()).collect();

        let info = order::expand_order(&conn, &get("受注番号")).unwrap().unwrap_or_else(|| panic!("{lot}: 受注がありません"));
        let mut state = CalcState { LOT: lot.clone(), 検入数: get("検入数"), ..Default::default() };
        state.外径 = if get("外径").is_empty() { info.コイル外径_MAX.clone() } else { get("外径") };
        state.order = info;
        let r = calc_service::calculate(&conn, &mut state).unwrap();
        compared += 1;
        if known.contains(&"断る") || !refused.is_empty() {
            assert!(!r.ok && !state.messages.is_empty(), "{lot}: 断るはずです({state:?})");
            continue;
        }
        assert!(r.ok, "{lot}: 計算できません({} {:?})", r.reason, state.messages);
        for (name, got) in state.r.fields() {
            if columns.contains(&name) && !known.contains(&name) {
                assert_eq!(strip(got), get(name), "{lot} の {name} が VBA と違います");
            }
        }
        let red = get("赤い欄");
        if !red.is_empty() {
            let pairs = [("重量", FLAG_WEIGHT), ("枚数", FLAG_COUNT), ("高さ", FLAG_HEIGHT), ("包装仕様", FLAG_SPEC)];
            for (name, flag) in pairs {
                assert_eq!(state.flags.contains(flag), red.split([',', '、']).any(|x| strip(x) == name), "{lot} の赤い欄 {name}");
            }
        }
        match get("枠の色").as_str() {
            "" => {}
            "水色" => assert!(state.flags.contains(FLAG_NO_SINGLE), "{lot} の枠"),
            "赤" => assert!(state.flags.contains(FLAG_SINGLE_SPLIT), "{lot} の枠"),
            other => panic!("{lot}: 枠の色 {other}"),
        }
    }
    println!("VBA の実績: {compared} 件を比べ、違い 0 件(まだ書き写していない行 {waiting})");
    assert!(compared >= 20, "比べた行が少なすぎます: {compared}");
    assert_eq!(vba::num_text(1160.5), "1160.5");
}
