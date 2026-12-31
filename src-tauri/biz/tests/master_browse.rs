//! 明1 マスタを見る: 時間・行数の上限(応答の中身は tools/rust_routes.py が Python と並べて比べる)
#![allow(non_snake_case)]
mod common;

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use coil_biz::master_browse::*;
use common::Temp;

fn db(folder: &Path) -> std::path::PathBuf {
    let path = folder.join("梱包資材マスタ.sqlite3");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch("CREATE TABLE 品 (n INTEGER); WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i<300) \
                     INSERT INTO 品 SELECT i FROM c;").unwrap();
    path
}

#[test]
fn 共有が応えなければ待たせ続けない_重ねない() {
    let t = Temp::new("biz_browse");
    let path = db(&t.0);
    let b = Browser::default();
    let (open, wait) = mpsc::channel::<()>();
    let (slow, short) = (path.clone(), Duration::from_millis(200));
    let started = Instant::now();
    let first = b.browse(source_of("master"), &t.0, Ask::default(), short, move || {
        let _ = wait.recv();
        Ok(slow)
    });
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(first["error"].as_str().unwrap().contains("0.2秒以内に応えません"), "{first}");
    assert_eq!(first["rows"].as_array().unwrap().len(), 0);
    let quick = path.clone();
    let second = b.browse(source_of("master"), &t.0, Ask::default(), short, move || Ok(quick));
    assert!(second["error"].as_str().unwrap().contains("前の読み込み"), "{second}");
    open.send(()).unwrap();
    // 裏の読み込みが終われば、また読める
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let again = path.clone();
        let got = b.browse(source_of("master"), &t.0, Ask::default(), READ_WAIT, move || Ok(again));
        if got["error"] == "" {
            assert_eq!(got["total"], 300);
            break;
        }
        assert!(Instant::now() < end, "{got}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn Excelの行数を超える分は書かずに数で言う() {
    let t = Temp::new("biz_csv");
    let path = db(&t.0);
    let ask = Ask { table: "品".into(), ..Ask::default() };
    let done = export_csv(source_of("master"), &path, &ask, &t.0, 100).unwrap();
    assert_eq!(done["rows"], 100);
    assert!(done["note"].as_str().unwrap().contains("ほか 200行"));
    let text = std::fs::read_to_string(t.0.join(done["file"].as_str().unwrap())).unwrap();
    assert_eq!(text.lines().count(), 101);
    // 書けない所なら、書きかけを残さず理由を言う
    let why = export_csv(source_of("master"), &path, &ask, &t.0.join("無い"), 100).unwrap_err();
    assert!(why.message.starts_with("CSV を書けません: [Errno 2] No such file or directory: '"), "{}", why.message);
}
