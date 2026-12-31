//! 明3 台帳の取り込み: 届かない・読めない・ほかが使っているときは、手元を前の中身のまま残す(使い捨てのフォルダだけ)。
//! 文字と件数の全部は `tools/rust_routes.py` が Python と並べて比べる
#![allow(non_snake_case)]
mod common;

use std::path::Path;
use std::time::Duration;

use coil_biz::data_sync::*;
use coil_biz::import_specs::{key, spec, Conv};
use coil_biz::pynum::Value;
use common::{repo, Temp};
use rusqlite::Connection;

fn local(root: &Path) -> Connection {
    let c = Connection::open(root.join("local.db")).unwrap();
    c.execute_batch(&std::fs::read_to_string(repo().join("modules/packing_details/meisai/schema.sql")).unwrap()).unwrap();
    c.busy_timeout(Duration::from_millis(50)).unwrap();
    c
}
fn source(path: &Path, table: &str, ids: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let c = Connection::open(path).unwrap();
    let cols: Vec<String> = spec(table).iter().map(|s| format!("\"{}\" TEXT", s.1)).collect();
    c.execute_batch(&format!("CREATE TABLE 仕掛 ({})", cols.join(","))).unwrap();
    let key = spec(table).iter().find(|s| s.0 == key(table)).unwrap().1;
    for id in ids {
        c.execute(&format!("INSERT INTO 仕掛 (\"{key}\") VALUES (?1)"), [id]).unwrap();
    }
}
fn sources(root: &Path) -> Sources {
    let p = |t: &str, n: &str| (t.to_string(), n.to_string());
    Sources {
        app_dir: root.join("アプリ"),
        lot_dir: root.join("台帳"),
        lot: vec![p("仕掛ロット", "SIKALOT.sqlite3"), p("仕掛引当", "SIKAHIKI.sqlite3"), p("仕掛受注", "SIKAODR.sqlite3")],
        konpo_dir: root.join("梱包課"),
        konpo: vec![p("仕掛当工程", "LS4LOT.sqlite3")],
        ..Sources::default()
    }
}
fn lots(c: &Connection) -> Vec<String> {
    let mut s = c.prepare("SELECT ロット番号 FROM 仕掛ロット ORDER BY 1").unwrap();
    let got = s.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    got
}
fn take(c: &Connection, s: &Sources, force: bool) -> Outcome {
    import_all(c, s, force, Some(&["仕掛ロット".to_string()]), &|_, _| {}).unwrap()
}

#[test]
fn 第1パスに届かない間は_写しや第2パスで入れ替えない() {
    let t = Temp::new("biz_sync1");
    let (c, mut s) = (local(&t.0), sources(&t.0));
    source(&s.lot_dir.join("SIKALOT.sqlite3"), "仕掛ロット", &["A", "B"]);
    source(&s.app_dir.join("SIKALOT.sqlite3"), "仕掛ロット", &["古い写し"]);
    source(&t.0.join("第2/SIKALOT.sqlite3"), "仕掛ロット", &["第2"]);
    assert_eq!(take(&c, &s, false).imported, [("仕掛ロット".to_string(), 2)]);
    std::fs::rename(&s.lot_dir, t.0.join("切れた")).unwrap();
    for second in [None, Some(t.0.join("第2"))] {
        s.second_dir = second;
        let got = take(&c, &s, true);
        assert!(got.errors[0].contains("に届かないので、手元は前の中身のままにしました"), "{:?}", got.errors);
        assert_eq!(lots(&c), ["A", "B"]);
    }
    // フォルダには届いてファイルだけ無いなら、第2パスへ移る
    std::fs::create_dir(&s.lot_dir).unwrap();
    assert_eq!(take(&c, &s, true).errors, Vec::<String>::new());
    assert_eq!(lots(&c), ["第2"]);
    // 前から代わりを使っている端末は、届かないままでも新しくできる
    std::fs::remove_dir(&s.lot_dir).unwrap();
    source(&t.0.join("第2/SIKALOT.sqlite3"), "仕掛ロット", &["第2", "第2の新"]);
    assert_eq!(take(&c, &s, true).imported, [("仕掛ロット".to_string(), 2)]);
}

#[test]
fn ほかが手元を使っているときは_前の中身のまま_あとで取り込める() {
    let t = Temp::new("biz_sync2");
    let (c, s) = (local(&t.0), sources(&t.0));
    source(&s.lot_dir.join("SIKALOT.sqlite3"), "仕掛ロット", &["A"]);
    take(&c, &s, false);
    source(&s.lot_dir.join("SIKALOT.sqlite3"), "仕掛ロット", &["B", "C"]);
    let other = Connection::open(t.0.join("local.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(take(&c, &s, false).errors, ["仕掛ロット: database is locked"]);
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(lots(&c), ["A"]);
    let newer = newer_sources(&c, &source_marks(&s)).unwrap();
    assert_eq!(newer, ["仕掛ロット"], "取り込めたことにしない");
    assert!(take(&c, &s, false).ok());
    assert_eq!(lots(&c), ["B", "C"]);
}

#[test]
fn 数の読み方() {
    let read = |c: Conv, t: &str| c.read(&Value::Text(t.into()));
    for (text, want) in [("0.8mm", 0.8), ("1,234", 1.0), ("１２", 0.0), ("1E-05", 1e-5), (" 1 2.5", 12.5), ("1d2", 100.0), ("abc", 0.0), ("-.5", -0.5)] {
        assert_eq!(read(Conv::Real, text), Value::Float(want), "{text}");
    }
    for (text, whole, int) in [("2", 2, 2), ("2.0", 2, 2), ("2.7", 0, 2), ("-3", -3, -3), ("2本", 2, 0), ("", 0, 0), ("nan", 0, 0), ("1_0", 1, 10)] {
        assert_eq!((read(Conv::Whole, text), read(Conv::Int, text)), (Value::Int(whole), Value::Int(int)), "{text}");
    }
}
