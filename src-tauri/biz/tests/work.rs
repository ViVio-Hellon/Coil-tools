//! 明4 作業と明細表: 条数の配分(現場の写しから固めた期待値)・出力が全部書けるか1行も書かないか・2つの書き手
#![allow(non_snake_case)]
mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use chrono::NaiveDate;
use coil_biz::local_db::{open, Stop};
use coil_biz::strand::{distribute, keys_for_jou, Board};
use coil_biz::work::*;
use common::{repo, Temp};
use rusqlite::Connection;
use serde_json::Value;

/// 手元DB は本物の形(schema.sql)
fn local(t: &Temp) -> (PathBuf, Connection) {
    let path = t.0.join("local.db");
    let schema = std::fs::read_to_string(repo().join("modules/packing_details/meisai/schema.sql")).unwrap();
    Connection::open(&path).unwrap().execute_batch(&schema).unwrap();
    let conn = open(&path).unwrap();
    (path, conn)
}
fn session(lot: &str, key: &str) -> Session {
    let mut b = Board { lot_no: lot.into(), zen_kotei: 8, jou_su: 2, weights: vec![250, 260], ..Default::default() };
    b.build_strands();
    b.set_stack_max(1).unwrap();
    b.stack(key).unwrap();
    let mut s = Session::default();
    s.board = Some(b);
    s
}
fn who() -> Who {
    Who { pc: "pc".into(), login: "x".into(), version: "0".into(), test_mode: false }
}
fn count(path: &Path, table: &str) -> i64 {
    Connection::open(path).unwrap().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

#[test]
fn 条数の配分が現場の写しの期待値と同じ() {
    let text = std::fs::read_to_string(repo().join("modules/packing_details/tests/golden/lot_cases.json")).unwrap();
    let golden: Value = serde_json::from_str(&text).unwrap();
    let cases: Vec<&Value> = golden["cases"].as_array().unwrap().iter().filter(|c| c["jou_su"].as_i64() > Some(0)).collect();
    assert!(cases.len() >= 10);
    for c in cases {
        let strands = distribute(c["zen_kotei"].as_i64().unwrap(), c["jou_su"].as_i64().unwrap());
        assert_eq!(serde_json::json!(strands), c["strands"], "{}", c["lot_no"]);
        assert_eq!(serde_json::json!(keys_for_jou(1, strands[0])), c["keys_jou1"], "{}", c["lot_no"]);
    }
}

#[test]
fn 出力の途中で書けなければ_1行も残さず_連番も進めない() {
    let t = Temp::new("biz_work1");
    let (path, conn) = local(&t);
    conn.execute_batch("CREATE TRIGGER 落とす BEFORE INSERT ON 副番履歴 BEGIN SELECT RAISE(ABORT, '途中で切れた'); END").unwrap();
    assert!(matches!(session("L1", "1-1").output(&conn, &who(), true), Err(Stop::Write(_))));
    for table in ["明細出力", "副番履歴", "明細履歴", "明細履歴_副番"] {
        assert_eq!(count(&path, table), 0, "{table}");
    }
    assert_eq!(current_seq(&conn).unwrap(), 0);
    conn.execute_batch("DROP TRIGGER 落とす").unwrap();
    assert!(matches!(session("L1", "1-1").output(&conn, &who(), true), Ok(Written::Done { no: 1, .. })));
    // 同じコイルは、確かめてからでないと2枚目に載せない
    assert!(matches!(session("L1", "1-1").output(&conn, &who(), false), Ok(Written::Ask { kind: "duplicate", .. })));
    assert_eq!(count(&path, "明細出力"), 1);
}

#[test]
fn 二つの書き手が同時に出しても_番号が重ならない() {
    let t = Temp::new("biz_work2");
    let (path, conn) = local(&t);
    let start = Arc::new(Barrier::new(2));
    let hands: Vec<_> = ["1-1", "2-1"].map(|key| {
        let (path, start) = (path.clone(), start.clone());
        std::thread::spawn(move || {
            let conn = open(&path).unwrap();
            start.wait();
            match session("L1", key).output(&conn, &who(), true) {
                Ok(Written::Done { no, .. }) => no,
                other => panic!("{other:?}"),
            }
        })
    }).into_iter().map(|h| h.join().unwrap()).collect();
    let mut nos = hands;
    nos.sort_unstable();
    assert_eq!(nos, [1, 2]);
    assert_eq!((count(&path, "明細出力"), current_seq(&conn).unwrap()), (2, 2));
}

#[test]
fn 送る間に変わった紙と_まだ送れていない古い紙は消さない() {
    let t = Temp::new("biz_work3");
    let (path, conn) = local(&t);
    for (id, at, changed) in [("古い", "2020-01-01 00:00:00", 1), ("変わった", "2020-01-01 00:00:00", 2), ("新しい", "2026-12-01 00:00:00", 1)] {
        conn.execute("INSERT INTO 明細履歴 (送信ID, ロット番号, No, 出力日時, 要送信, 変更回数) VALUES (?1, 'L1', 1, ?2, 1, ?3)",
                     rusqlite::params![id, at, changed]).unwrap();
    }
    let (mut on, today) = (None, NaiveDate::from_ymd_opt(2026, 12, 31).unwrap());
    let sent: Vec<(String, i64)> = ["古い", "変わった", "新しい"].map(|i| (i.to_string(), 1)).into();
    mark_sent(&conn, &sent, today, &mut on).unwrap();
    let left: Vec<(String, i64)> = conn.prepare("SELECT 送信ID, 要送信 FROM 明細履歴 ORDER BY 要送信").unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(left, [("新しい".to_string(), 0), ("変わった".to_string(), 1)]);
    assert_eq!((on, count(&path, "明細履歴")), (Some(today), 2));
}
