//! 土1 丸め・文字: Python の答えと全件同じか
mod common;

use coil_biz::pynum::{Num, Value};
use coil_biz::{vba, vba_compat as vc};
use common::*;
use serde_json::{json, Value as J};

fn text(r: Num<String>) -> J {
    or_err(r, |t| json!(t))
}
fn num(r: Num<f64>) -> J {
    or_err(r, f)
}

#[test]
fn 値の読み方と書式() {
    let g = golden("土1_丸め.json");
    let names: Vec<&str> = list(&g["values"]["names"]).iter().map(s).collect();
    let mut d = Diff::default();
    for row in list(&g["values"]["rows"]) {
        let v = value(&row[0]);
        for (i, name) in names.iter().enumerate() {
            let got = match *name {
                "vba.val" => f(vba::val(&v)),
                "vba.is_numeric" => json!(vba::is_numeric(&v)),
                "vba.fmt0" => text(vba::fmt(&v, 0)),
                "vba.fmt1" => text(vba::fmt(&v, 1)),
                "vba.fmt2" => text(vba::fmt(&v, 2)),
                "vba.fmt3" => text(vba::fmt(&v, 3)),
                "compat.val" => f(vc::val(&v)),
                "compat.is_numeric" => json!(vc::is_numeric(&v)),
                "compat.cdbl" => num(vc::cdbl(&v)),
                "compat.fmt00" => text(vc::fmt(&v, "00")),
                "compat.fmt0" => text(vc::fmt(&v, "0")),
                "compat.fmt1" => text(vc::fmt(&v, "0.0")),
                "compat.fmt2" => text(vc::fmt(&v, "0.00")),
                "compat.fmt3" => text(vc::fmt(&v, "0.000")),
                "compat.cstr" => json!(vc::cstr(&v, 15)),
                "compat.cstr_single" => json!(vc::cstr_single(&v)),
                "str" => json!(v.py_str()),
                other => panic!("知らない関数: {other}"),
            };
            d.same(|| format!("{name}({v:?})"), &row[i + 1], &got);
        }
    }
    for row in list(&g["to_narrow"]) {
        d.same(|| format!("to_narrow({})", row[0]), &row[1], &json!(vc::to_narrow(s(&row[0]))));
    }
    d.end("土1 値の読み方と書式");
}

#[test]
fn 数の丸め() {
    let g = golden("土1_丸め.json");
    let names: Vec<&str> = list(&g["numbers"]["names"]).iter().map(s).collect();
    let mut d = Diff::default();
    for row in list(&g["numbers"]["rows"]) {
        let v = float(&row[0]);
        for (i, name) in names.iter().enumerate() {
            let got = match *name {
                "vba.round_half_even" => num(vba::round_half_even(v)),
                "vba.round_up" => num(vba::round_up(v)),
                "vba.round_down" => num(vba::round_down(v)),
                "vba.to_single" => num(vba::to_single(v)),
                "vba.num_text" => json!(vba::num_text(v)),
                "vba.int_text" => text(vba::int_text(v)),
                "compat.single" => f(vc::single(v)),
                "compat.round_half_up-1" => num(vc::round_half_up(v, -1)),
                "compat.round_half_up0" => num(vc::round_half_up(v, 0)),
                "compat.round_half_up1" => num(vc::round_half_up(v, 1)),
                "compat.round_half_up2" => num(vc::round_half_up(v, 2)),
                "compat.ws_roundup-1" => num(vc::ws_roundup(v, -1)),
                "compat.ws_roundup0" => num(vc::ws_roundup(v, 0)),
                "compat.ws_roundup1" => num(vc::ws_roundup(v, 1)),
                other => panic!("知らない関数: {other}"),
            };
            d.same(|| format!("{name}({v:?})"), &row[i + 1], &got);
        }
    }
    for row in list(&g["num_equal"]) {
        let (a, b) = (float(&row[0]), float(&row[1]));
        d.same(|| format!("num_equal({a}, {b})"), &row[2], &or_err(vba::num_equal(a, b), |x| json!(x)));
    }
    d.end("土1 数の丸め");
}

/// 現場で確かめた境目の値(docs/数の丸め点検.md)
#[test]
fn 現場で確かめた値() {
    assert_eq!(vba::fmt_f(106.475, 2).unwrap(), "106.48");
    assert_eq!(vba::round_down(1760.0 / 70.4).unwrap(), 25.0);
    assert_eq!(vba::round_up(1640.0 / 65.6).unwrap(), 25.0);
    assert_eq!(vba::round_down(3.5).unwrap(), 3.0);
    assert_eq!(vba::num_text(3.0 * 152.3 + 210.0), "666.9");
    assert_eq!(vc::fmt(&Value::Float(8.444999999999999), "0.00").unwrap(), "8.45");
    assert_eq!(vc::ws_roundup(1234.0, -1).unwrap(), 1240.0);
}
