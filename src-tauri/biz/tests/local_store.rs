//! 土3 手元DB・記録ファイル: Python の答えと全件同じか・壊れたとき・書けないときの決まり
#![allow(non_snake_case)]
mod common;

use std::path::Path;

use chrono::NaiveDate;
use coil_biz::pynum::Value;
use coil_biz::record_file::{self as rec, Format};
use coil_biz::sqlite_toolkit::{self as kit, Retry, Row, Target};
use coil_biz::{db_recover, pyjson};
use common::*;
use rusqlite::Connection;
use serde_json::{json, Map, Value as J};

fn pairs(v: &J) -> Vec<(&str, Value)> {
    v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), value(v))).collect()
}
fn row_json(r: &Row) -> J {
    json!(r.0.iter().map(|(k, v)| json!([k, enc(v)])).collect::<Vec<_>>())
}

#[test]
fn 手元DBの読み書きが全件同じ() {
    let g = golden("土3_手元.json");
    let conn = Connection::open_in_memory().unwrap();
    for sql in list(&g["first"]) {
        conn.execute(s(sql), []).unwrap();
    }
    let no = Retry { max: 0, wait_sec: 0.0 };
    let mut d = Diff::default();
    for op in list(&g["ops"]) {
        let a = &op[0];
        let values = |v: &J| list(v).iter().map(value).collect::<Vec<_>>();
        let up = |r: kit::UpdateResult| json!([r.ok, r.rowcount, r.reason, r.error]);
        let ex = |r: kit::ExecResult| json!([r.ok, r.rowcount, r.error]);
        let got = match s(&a[0]) {
            "insert" => ex(kit::insert_record(&conn, "t", &pairs(&a[1]), no)),
            "key" => up(kit::update_record(&conn, "t", Target::Key(s(&a[1]), value(&a[2])), &pairs(&a[3]), no)),
            "where" => up(kit::update_record(&conn, "t", Target::Where(s(&a[1]), values(&a[2])), &pairs(&a[3]), no)),
            "exec" => ex(kit::execute_with_retry(&conn, s(&a[1]), &values(&a[2]), "SQL", no)),
            "all" => json!(kit::fetch_all(&conn, s(&a[1]), &values(&a[2]), "SELECT", no)
                .map(|r| r.iter().map(row_json).collect::<Vec<_>>())),
            _ => json!(kit::fetch_one(&conn, s(&a[1]), &values(&a[2]), "SELECT", no).as_ref().map(row_json)),
        };
        d.same(|| format!("{a}"), &op[1], &got);
    }
    for m in list(&g["locks"]) {
        d.same(|| format!("言い方 {m}"), &json!([m[1], m[2]]), &json!([kit::is_lock_error(s(&m[0])), db_recover::is_broken(s(&m[0]))]));
    }
    for m in list(&g["sanitize"]) {
        d.same(|| format!("空白 {m}"), &m[1], &json!(kit::sanitize_for_db(s(&m[0]))));
    }
    d.end("土3 手元DB の読み書き");
}

#[test]
fn JSONとCSVの書き方が全件同じ() {
    let g = golden("土3_手元.json");
    let mut d = Diff::default();
    for r in list(&g["json"]) {
        let got = json!([pyjson::dumps(&r[0]), pyjson::dumps_sorted(&r[0]), pyjson::dumps_indent(&r[0], 2)]);
        d.same(|| format!("JSON {}", r[0]), &json!([r[1], r[2], r[3]]), &got);
    }
    for r in list(&g["csv"]) {
        d.same(|| format!("CSV {}", r[0]), &r[1], &json!(rec::csv_rows(s(&r[0]))));
    }
    d.end("土3 JSON と CSV");
}

#[test]
fn 記録ファイルが1バイトも違わない() {
    let g = golden("土3_手元.json");
    let labels: Vec<(&str, &str)> = g["labels"].as_object().unwrap().iter().map(|(k, v)| (k.as_str(), s(v))).collect();
    let when = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap().and_hms_opt(4, 5, 6).unwrap();
    let mut d = Diff::default();
    for r in list(&g["formats"]) {
        let v = Format::from_setting(s(&r[0]));
        d.same(|| format!("形式 {r}"), &json!([r[1], r[2], r[3]]), &json!([v.value(), v.label(), rec::file_names("p", "2026-12", v)]));
    }
    for r in list(&g["lines"]) {
        let e = r[0].as_object().unwrap();
        let row = rec::csv_row(e, "ver", &labels);
        d.same(|| format!("行 {}", r[0]), &json!([r[1], r[2], r[3]]), &json!([rec::summary(e, &labels), row, rec::csv_line(&row)]));
    }
    for (n, m) in list(&g["months"]).iter().enumerate() {
        let dir = Temp::new("biz_rec");
        for (name, text) in m[2].as_object().unwrap() {
            std::fs::write(dir.0.join(name), s(text)).unwrap();
        }
        for e in list(&m[1]) {
            let said = rec::append(&dir.0, "p", e.as_object().unwrap(), Format::from_setting(s(&m[0])), "ver", &labels, when);
            assert_eq!(said.unwrap(), "");
        }
        let mut names: Vec<_> = std::fs::read_dir(&dir.0).unwrap().map(|x| x.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        let files: Map<String, J> = names.into_iter()
            .map(|x| { let t = std::fs::read_to_string(dir.0.join(&x)).unwrap(); (x, json!(t)) }).collect();
        d.same(|| format!("ファイル {n}"), &m[3], &J::Object(files));
        d.same(|| format!("読み戻し {n}"), &m[4], &json!(rec::read_month(&dir.0, "p", "2026-12").unwrap()));
    }
    d.end("土3 記録ファイル");
}

fn entry(no: i64) -> Map<String, J> {
    json!({"at": format!("2026-12-01 08:00:0{no}"), "kind": "印刷", "no": no}).as_object().unwrap().clone()
}
fn put(dir: &Path, no: i64) -> String {
    let when = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    rec::append(dir, "p", &entry(no), Format::Csv, "ver", &[], when).unwrap()
}
fn numbers(dir: &Path) -> Vec<i64> {
    rec::read_month(dir, "p", "2026-12").unwrap().iter().map(|x| x["no"].as_i64().unwrap()).collect()
}

/// 本体に書けない間(ここでは同じ名前のフォルダがある)は追記待ちへ。書けるようになったら1回だけ書き足す
#[test]
fn 書けない間は追記待ちに足し_書けたら1回だけ書き足す() {
    let dir = Temp::new("biz_wait");
    let main = dir.0.join("p_2026-12.csv");
    std::fs::create_dir(&main).unwrap();
    for no in [1, 2] {
        let said = put(&dir.0, no);
        assert!(said.contains("追記待ち に足しておき") && !said.contains("os error"), "{said}");
    }
    let waiting = std::fs::read_to_string(dir.0.join("p_2026-12.csv.追記待ち")).unwrap();
    assert_eq!(waiting.lines().count(), 2, "{waiting}");
    std::fs::remove_dir(&main).unwrap();
    assert_eq!(put(&dir.0, 3), "");
    assert_eq!(put(&dir.0, 4), "");
    assert_eq!(numbers(&dir.0), [1, 2, 3, 4]);
    let text = std::fs::read_to_string(&main).unwrap();
    assert!(text.starts_with("\u{feff}日時,種類,") && text.matches("日時,").count() == 1);
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "追記待ちも処理中も残らない");
}

/// 壊れた手元DB は消さずに横へ退けて作り直す。壊れている以外の失敗ではファイルに触らない
#[test]
fn 壊れたDBは退けて作り直す() {
    let dir = Temp::new("biz_broken");
    let path = dir.0.join("手元.db");
    std::fs::write(&path, vec![b'x'; 5000]).unwrap();
    std::fs::write(dir.0.join("手元.db-wal"), "wal").unwrap();
    let prepare = || {
        let c = db_recover::open_local(&path)?;
        c.execute_batch("CREATE TABLE IF NOT EXISTS t (a)")?;
        c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
    };
    let (mode, moved) = db_recover::open_or_rebuild(&path, "試験", prepare).unwrap();
    let moved = moved.expect("退けた先");
    assert_eq!(mode, "wal");
    assert!(moved.file_name().unwrap().to_string_lossy().starts_with("手元.壊れていた_"));
    assert_eq!(std::fs::read(&moved).unwrap(), vec![b'x'; 5000]);
    assert_eq!(db_recover::open_or_rebuild(&path, "試験", prepare).unwrap().1, None);

    let before = std::fs::read(&path).unwrap();
    let mut calls = 0;
    let failed = db_recover::open_or_rebuild(&path, "試験", || {
        calls += 1;
        Connection::open(&path)?.execute("SELECT * FROM 無い", [])
    });
    assert_eq!((failed.unwrap_err().as_str(), calls), ("no such table: 無い", 1));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn 他が使っているときだけ待ってやり直す() {
    let dir = Temp::new("biz_lock");
    let path = dir.0.join("a.db");
    let (a, b) = (Connection::open(&path).unwrap(), Connection::open(&path).unwrap());
    b.busy_timeout(std::time::Duration::ZERO).unwrap();
    a.execute_batch("CREATE TABLE t (x); BEGIN IMMEDIATE; INSERT INTO t VALUES (1)").unwrap();
    let r = kit::execute_with_retry(&b, "INSERT INTO t VALUES (2)", &[], "試験", Retry { max: 1, wait_sec: 0.0 });
    assert_eq!((r.ok, r.error.as_deref()), (false, Some("database is locked")));
    let free = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        a.execute_batch("COMMIT").unwrap();
    });
    let r = kit::execute_with_retry(&b, "INSERT INTO t VALUES (2)", &[], "試験", Retry { max: 5, wait_sec: 0.1 });
    free.join().unwrap();
    assert!(r.ok && r.rowcount == 1, "{r:?}");
    assert_eq!((Retry::default().max, Retry::default().wait_sec), (3, 1.0));
}
