//! 明2 共有の履歴に書く: 途中で切れる・同じ物を2回送る・2台が同時に書く・時計・鍵(使い捨てのフォルダだけ)
#![allow(non_snake_case)]
mod common;

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant, SystemTime};

use chrono::{Local, NaiveDate, TimeDelta};
use coil_biz::shared_lock::lock;
use coil_biz::slip_history::*;
use common::{repo, Temp};
use rusqlite::Connection;

const COLS: &str = "送信ID, ロット番号, No, 出力日時";

/// 1台の PC。手元DB は本物の形(schema.sql)
fn pc(root: &Path, name: &str) -> Place {
    let local = root.join(format!("{name}.db"));
    let schema = std::fs::read_to_string(repo().join("modules/packing_details/meisai/schema.sql")).unwrap();
    let c = Connection::open(&local).unwrap();
    c.execute_batch(&schema).unwrap();
    std::fs::create_dir_all(root.join("共有")).unwrap();
    Place { folder: root.join("共有"), name: "梱包明細履歴.sqlite3".into(), local, who: name.into() }
}
fn add(p: &Place, id: &str, at: &str) {
    let c = Connection::open(&p.local).unwrap();
    c.busy_timeout(Duration::from_secs(10)).unwrap();
    c.execute(&format!("INSERT INTO 明細履歴 ({COLS}) VALUES (?1, 'L1', 1, ?2)"), [id, at]).unwrap();
    c.execute("INSERT INTO 明細履歴_副番 (送信ID, 順, ロット番号, 副番) VALUES (?1, 1, 'L1', '1-1')", [id]).unwrap();
}
/// 手元DB の持ち主(Python の `mark_sent`)がすること
fn owner(p: &Place) -> impl Fn(&[(String, i64)]) -> Result<(), String> + '_ {
    move |rows| {
        let c = Connection::open(&p.local).unwrap();
        c.busy_timeout(Duration::from_secs(10)).unwrap();
        for (id, n) in rows {
            c.execute("UPDATE 明細履歴 SET 要送信 = 0 WHERE 送信ID = ?1 AND 変更回数 = ?2", rusqlite::params![id, n]).unwrap();
        }
        Ok(())
    }
}
fn ask(p: &Place, sql: &str) -> i64 {
    Connection::open(p.path()).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}
fn counts(p: &Place) -> (i64, i64) {
    (ask(p, "SELECT COUNT(*) FROM 明細履歴"), ask(p, "SELECT COUNT(*) FROM 明細履歴_副番"))
}

#[test]
fn 送れたのに印を付ける前に落ちても_送り直して増えない() {
    let t = Temp::new("biz_hist1");
    let p = pc(&t.0, "pc1");
    add(&p, "a", "2026-05-01 00:00:00");
    let first = History::default().send(&p, &|_| Err("落ちた".into()));
    assert_eq!((first.error.as_str(), first.pending), ("落ちた", 1));
    assert_eq!(counts(&p), (1, 1));
    // 開き直したあと(別の番人)。中身が変わっていれば、共有も変わる
    Connection::open(&p.local).unwrap().execute("UPDATE 明細履歴 SET 状態='作り直し', 変更回数=変更回数+1", []).unwrap();
    let h = History::default();
    let again = h.send(&p, &owner(&p));
    assert_eq!((again.sent, again.pending, again.error.as_str()), (1, 0, ""));
    assert_eq!(counts(&p), (1, 1));
    assert_eq!(ask(&p, "SELECT COUNT(*) FROM 明細履歴 WHERE 状態='作り直し'"), 1);
    assert_eq!(h.send(&p, &owner(&p)), Sent::default());
}

#[test]
fn 送っている間に変わった紙は_送れたことにしない() {
    let t = Temp::new("biz_hist2");
    let p = pc(&t.0, "pc1");
    add(&p, "a", "2026-05-01 00:00:00");
    let h = History::default();
    let r = h.send(&p, &|rows| {
        Connection::open(&p.local).unwrap().execute("UPDATE 明細履歴 SET 手入力サイズ='後', 変更回数=変更回数+1", []).unwrap();
        owner(&p)(rows)
    });
    assert_eq!((r.sent, r.pending), (1, 1));
    assert_eq!(h.send(&p, &owner(&p)).pending, 0);
    assert_eq!(ask(&p, "SELECT COUNT(*) FROM 明細履歴 WHERE 手入力サイズ='後'"), 1);
}

#[test]
fn 途中で切れたら全部戻り_つながったら送れる() {
    let t = Temp::new("biz_hist3");
    let p = pc(&t.0, "pc1");
    let h = History::default();
    assert_eq!(h.send(&p, &owner(&p)).error, "");
    for i in 0..5 {
        add(&p, &format!("a{i}"), "2026-05-01 00:00:00");
    }
    // 3枚目を書いた所で切れる(共有の側が失敗を返す)
    let c = Connection::open(p.path()).unwrap();
    c.execute_batch("CREATE TRIGGER 切れる BEFORE INSERT ON 明細履歴 WHEN NEW.送信ID='a2' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END").unwrap();
    let cut = h.send(&p, &owner(&p));
    assert_eq!((cut.error.as_str(), cut.pending), ("disk I/O error", 5));
    assert_eq!(counts(&p), (0, 0));
    assert!(!p.folder.join("梱包明細履歴.sqlite3.lock").exists(), "鍵を残さない");
    c.execute_batch("DROP TRIGGER 切れる").unwrap();
    drop(c);
    // フォルダごと見えない間は、新しい履歴を作らない
    let away = t.0.join("切れた共有");
    std::fs::rename(&p.folder, &away).unwrap();
    assert!(h.send(&p, &owner(&p)).error.starts_with("共有フォルダに届きません: "));
    assert!(!p.folder.exists());
    std::fs::rename(&away, &p.folder).unwrap();
    assert_eq!(h.send(&p, &owner(&p)).sent, 5);
    assert_eq!(counts(&p), (5, 5));
}

#[test]
fn 二台が同時に書いても_全部1回ずつ入る() {
    let t = Temp::new("biz_hist4");
    let pcs = [pc(&t.0, "pc1"), pc(&t.0, "pc2"), pc(&t.0, "pc3")];
    let gate = Arc::new(Barrier::new(pcs.len()));
    std::thread::scope(|s| {
        for (n, p) in pcs.iter().enumerate() {
            let gate = gate.clone();
            s.spawn(move || {
                let h = History::default();
                gate.wait();
                for i in 0..8 {
                    add(p, &format!("{n}-{i}"), "2026-05-01 00:00:00");
                    add(p, &format!("両方-{i}-{n}"), "2026-05-01 00:00:00");
                    h.send(p, &owner(p));
                }
                let end = Instant::now() + Duration::from_secs(40);
                while pending_count(p).unwrap() > 0 {
                    assert!(Instant::now() < end, "送り終わらない");
                    h.send(p, &owner(p));
                }
            });
        }
    });
    assert_eq!(counts(&pcs[0]), (48, 48));
    assert_eq!(ask(&pcs[0], "SELECT COUNT(*) FROM pragma_integrity_check WHERE integrity_check='ok'"), 1);
}

#[test]
fn 鍵は使っている間は待ち_古ければ外す() {
    let t = Temp::new("biz_lock");
    let held = lock(&t.0, "k.lock", "pc1").unwrap();
    let started = Instant::now();
    assert!(lock(&t.0, "k.lock", "pc2").unwrap_err().starts_with("ほかの端末が共有の設定を書き換えています"));
    assert!(started.elapsed() >= Duration::from_secs(5));
    drop(held);
    assert!(!t.0.join("k.lock").exists());
    let old = std::fs::File::create(t.0.join("k.lock")).unwrap();
    old.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
    drop(old);
    let started = Instant::now();
    drop(lock(&t.0, "k.lock", "pc2").unwrap());
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 0, "時計の確かめのファイルも残さない");
}

#[test]
fn 時計がずれた_多すぎる_なら整理しない() {
    let t = Temp::new("biz_purge");
    let p = pc(&t.0, "pc1");
    let h = Arc::new(History::default());
    h.ensure_shared(&p).unwrap();
    let c = Connection::open(p.path()).unwrap();
    let now = Local::now().naive_local();
    let fill = |n: usize, at: &str, head: &str| for i in 0..n {
        c.execute(&format!("INSERT INTO 明細履歴 ({COLS}) VALUES (?1, 'L', 1, ?2)"), [&format!("{head}{i}"), at]).unwrap();
    };
    fill(40, "2010-01-01 00:00:00", "古");
    fill(60, &now.format("%Y-%m-%d %H:%M:%S").to_string(), "新");
    let left = || c.query_row("SELECT COUNT(*) FROM 明細履歴", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(h.purge(&c, now + TimeDelta::days(400), Some(now)).unwrap(), 0);     // この PC の時計が進んでいる
    assert_eq!(h.purge(&c, now, None).unwrap(), 0);                                  // 確かめられない
    fill(20, "2010-01-01 00:00:00", "多");
    assert_eq!(h.purge(&c, now, Some(now)).unwrap(), 0);                             // 50枚と1割を超える
    let note = h.status(&p, "", Duration::from_secs(5)).unwrap()["purge_note"].as_str().unwrap().to_string();
    assert!(note.contains("60枚(全体 120枚の 50%)"), "{note}");
    assert_eq!(left(), 120);
    c.execute("DELETE FROM 明細履歴 WHERE 送信ID LIKE '多%'", []).unwrap();
    assert_eq!(h.purge(&c, now, Some(now)).unwrap(), 40);
    assert_eq!(left(), 60);
    fill(1, "2010-01-01 00:00:00", "後");
    assert_eq!(h.purge(&c, now, Some(now)).unwrap(), 0);                             // 1日1回
    assert_eq!(cutoff(NaiveDate::from_ymd_opt(2028, 2, 29).unwrap()), "2025-02-28 00:00:00");
}
