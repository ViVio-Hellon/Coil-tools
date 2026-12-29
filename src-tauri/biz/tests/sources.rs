#![allow(non_snake_case, clippy::field_reassign_with_default)]
//! 土2 取り込み元の読み方: Python の答えと全件同じか・写し方と探し方の決まり
mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use coil_biz::ls4_source as ls4;
use coil_biz::pynum::Value;
use coil_biz::source_copy::Copier;
use coil_biz::source_db::{self as db, Encoding, Locator, SourceConnection};
use coil_biz::sqlite_toolkit::Row;
use common::*;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value as J};

fn make_db(path: &Path, statements: &J) {
    let conn = Connection::open(path).unwrap();
    for st in list(statements) {
        conn.execute(s(&st[0]), params_from_iter(list(st)[1..].iter().map(value))).unwrap();
    }
}

fn row_json(r: &Row) -> J {
    json!(r.0.iter().map(|(k, v)| json!([k, enc(v)])).collect::<Vec<_>>())
}

#[test]
fn 文字の読み方が全件同じ() {
    let g = golden("土2_取り込み元.json");
    let mut d = Diff::default();
    for row in list(&g["decode"]) {
        let raw = unhex(s(&row[0]["b"]));
        for (i, e) in [Encoding::Utf8, Encoding::Cp932].into_iter().enumerate() {
            d.same(|| format!("{e:?} {}", row[0]), &row[i + 1], &json!(db::decode_text(&raw, e)));
        }
    }
    for row in list(&g["cp932"]) {
        let lead = row[0].as_u64().unwrap() as u8;
        let got: String = (0..=255u8).map(|t| {
            let text = db::decode_cp932(&[lead, t], false).unwrap_or_default();
            let mut c = text.chars();
            match (c.next(), c.next()) {
                (Some(x), None) => x,
                _ => '!',
            }
        }).collect();
        d.same(|| format!("CP932 {lead:02x}"), &row[1], &json!(got));
    }
    d.end("土2 文字の読み方");
}

#[test]
fn 取り込み元の中身が全件同じ() {
    let g = golden("土2_取り込み元.json");
    let dir = Temp::new("biz_src");
    let mut d = Diff::default();
    for f in list(&g["files"]) {
        let name = s(&f[0]);
        let path = dir.0.join(format!("{name}.sqlite3"));
        make_db(&path, &f[1]);
        let before = std::fs::read(&path).unwrap();
        let reader = db::open_read_only(&path).unwrap();
        d.same(|| format!("{name} 文字の入れ方"), &f[2], &json!(reader.encoding.name()));
        assert!(reader.query("CREATE TABLE 書けない (x)", &[]).is_err(), "読むときに書けてしまう");
        let tables = db::table_names(&path).unwrap();
        d.same(|| format!("{name} 表"), &f[3], &json!(tables));
        let cols: Vec<_> = tables.iter().map(|t| db::table_columns(&path, t).unwrap()).collect();
        d.same(|| format!("{name} 列"), &f[4], &json!(cols));
        for (i, t) in tables.iter().enumerate() {
            let rows: Vec<J> = db::read_table(&path, t).unwrap().iter()
                .map(|r| json!([r.0.iter().map(|c| &c.0).collect::<Vec<_>>(), r.0.iter().map(|c| enc(&c.1)).collect::<Vec<_>>()]))
                .collect();
            d.same(|| format!("{name} の {t}"), &f[5][i], &json!(rows));
        }
        d.same(|| format!("{name} 行数"), &f[6], &json!(db::table_counts(&path).unwrap()));
        assert_eq!(std::fs::read(&path).unwrap(), before, "元のファイルが変わった");
    }
    d.end("土2 取り込み元の中身");
}

fn pairs(v: &J) -> Vec<(&str, Value)> {
    v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), value(v))).collect()
}

#[test]
fn 書き戻しが全件同じ() {
    let g = &golden("土2_取り込み元.json")["write"];
    let dir = Temp::new("biz_write");
    let path = dir.0.join("書く.sqlite3");
    make_db(&path, &g["first"]);
    let mut conn = SourceConnection::open(&path).unwrap();
    let mut d = Diff::default();
    for st in list(&g["steps"]) {
        let a = &st[0];
        let done = match s(&a[0]) {
            "insert" => conn.insert(s(&a[1]), &pairs(&a[2])).map(|n| json!(n)),
            "update" => conn.update(s(&a[1]), &pairs(&a[2]), &pairs(&a[3])).map(|n| json!(n)),
            "delete" => conn.delete(s(&a[1]), &pairs(&a[2])).map(|n| json!(n)),
            "execute" => conn.execute(s(&a[1]), &list(&a[2]).iter().map(value).collect::<Vec<_>>()).map(|n| json!(n)),
            _ => {
                let all: Vec<_> = list(&a[1]).iter()
                    .map(|x| (s(&x[0]).to_string(), list(&x[1]).iter().map(value).collect::<Vec<_>>())).collect();
                conn.execute_all(&all).map(|_| J::Null)
            }
        };
        let (said, kinds) = match done {
            Ok(v) => (v, json!([null, null, null])),
            Err(e) => (json!(e), json!([db::is_lock_error(&e), db::is_duplicate_error(&e), db::is_already_exists_error(&e)])),
        };
        d.same(|| format!("{a}"), &json!([st[1], st[2]]), &json!([said, kinds]));
    }
    let mut left = vec![json!(conn.table_names().unwrap())];
    for t in ["m", "n", "p"] {
        let rows = conn.query(&format!("SELECT * FROM {t}"), &[]).unwrap();
        left.push(json!(rows.iter().map(row_json).collect::<Vec<_>>()));
    }
    d.same(|| "残った中身".into(), &g["left"], &json!(left));
    d.end("土2 書き戻し");
}

#[test]
fn 名前の探し方が全件同じ() {
    let g = &golden("土2_取り込み元.json")["find"];
    let dir = Temp::new("biz_find");
    for f in list(&g["files"]) {
        std::fs::write(dir.0.join(s(f)), b"").unwrap();
    }
    std::fs::create_dir(dir.0.join("dir.db")).unwrap();
    let base = |p: Option<PathBuf>| json!(p.map(|p| p.file_name().unwrap().to_string_lossy().into_owned()));
    let mut d = Diff::default();
    for q in list(&g["asked"]) {
        let name = s(&q[0]);
        if !name.is_empty() {
            d.same(|| format!("find {name}"), &q[1], &base(db::find(&dir.0, &[name])));
        }
        d.same(|| format!("find_named {name}"), &q[2], &base(db::find_named(&dir.0, name)));
    }
    d.end("土2 名前の探し方");
}

#[test]
fn LS4の決まりが全件同じ() {
    let g = golden("土2_取り込み元.json");
    let cols: Vec<&str> = list(&g["ls4_columns"]).iter().map(s).collect();
    let mut d = Diff::default();
    for r in list(&g["months"]) {
        let got = ls4::year_month(&value(&r[0]).text_or_empty()).map(|(y, m)| json!([y, m]));
        d.same(|| format!("年月 {}", r[0]), &r[1], &json!(got));
    }
    for r in list(&g["names"]) {
        d.same(|| format!("名前 {}", r[0]), &r[1], &json!(ls4::is_results_name(s(&r[0]))));
    }
    for (n, p) in list(&g["picks"]).iter().enumerate() {
        let rows: Vec<Row> = list(&p[0]).iter()
            .map(|r| Row(cols.iter().zip(list(r)).map(|(c, v)| (c.to_string(), value(v))).collect())).collect();
        let got: Vec<Vec<usize>> = [None, Some(0), Some(1), Some(14)].into_iter()
            .map(|back| ls4::pick_rows(&rows, back.map(|b| ((2026, 11), b))).into_iter()
                .map(|x| rows.iter().position(|r| std::ptr::eq(r, x)).unwrap()).collect()).collect();
        d.same(|| format!("選んだ行 {n} {}", p[0]), &p[1], &json!(got));
        for (i, r) in rows.iter().enumerate() {
            d.same(|| format!("外径 {r:?}"), &p[2][i], &ls4::outer_diameter(r).map_or(J::Null, f));
            d.same(|| format!("検入数 {r:?}"), &p[3][i], &or_err(ls4::coil_count(r), |v| v.map_or(J::Null, f)));
        }
    }
    for c in list(&g["choose"]) {
        let tables: Vec<(String, Vec<String>)> = serde_json::from_value(c[0].clone()).unwrap();
        d.same(|| format!("表 {c}"), &c[2], &json!(ls4::choose_table(&tables, s(&c[1]))));
    }
    d.end("土2 LS4 の決まり");
}

// ------------------------------------------------------------------ 写し方(Python の test_source_copy と同じ決まり)
fn one_row(path: &Path, text: &str) {
    let _ = std::fs::remove_file(path);
    make_db(path, &json!([["CREATE TABLE t (a TEXT)"], ["INSERT INTO t VALUES (?)", text]]));
}
fn first(path: &Path, copier: &Copier) -> Value {
    db::open_with(copier, path).unwrap().query("SELECT a FROM t", &[]).unwrap()[0].get("a").clone()
}
fn quick() -> Copier {
    let mut c = Copier::default();
    c.wait = Duration::ZERO;
    c
}

#[test]
fn 中身が同じなら写し直さず_変われば写し直す() {
    let dir = Temp::new("biz_copy");
    let path = dir.0.join("a.sqlite3");
    one_row(&path, "A");
    let c = quick();
    let copy = c.local_copy(&path).unwrap();
    assert!(!copy.starts_with(&dir.0));
    assert_eq!(c.local_copy(&path).unwrap(), copy);
    assert_eq!(c.previous(&path), Some(copy.clone()));
    one_row(&path, "BBBB");
    assert_eq!(first(&path, &c), Value::Text("BBBB".into()));
    assert!(!copy.exists(), "古い写しは片付ける");
    c.forget(Some(&path));
    assert_eq!(c.previous(&path), None);
    let last = c.local_copy(&path).unwrap();
    c.cleanup();
    assert!(!last.parent().unwrap().exists());
}

#[test]
fn 目印が同じでもしばらくたてば写し直す() {
    let dir = Temp::new("biz_stale");
    let path = dir.0.join("a.sqlite3");
    one_row(&path, "A");
    let mut c = quick();
    c.reuse = Duration::ZERO;
    assert_ne!(c.local_copy(&path).unwrap(), c.local_copy(&path).unwrap());
    c.cleanup();
}

#[test]
fn 写している間に書き換わったら写し直し_続けば写せないと言う() {
    let dir = Temp::new("biz_touch");
    let path = dir.0.join("a.sqlite3");
    one_row(&path, "A");
    let count = Arc::new(AtomicU32::new(0));
    let touching = |limit: u32| {
        let n = count.clone();
        n.store(0, Ordering::SeqCst);
        let mut c = quick();
        c.after_copy = Some(Box::new(move |p: &Path| {
            let i = n.fetch_add(1, Ordering::SeqCst);
            if i < limit {
                one_row(p, &"x".repeat(5000 * (i as usize + 1)));   // 大きさが変わる
            }
        }));
        c
    };
    let c = touching(1);
    c.local_copy(&path).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    c.cleanup();
    let c = touching(99);
    let why = c.local_copy(&path).unwrap_err();
    assert!(why.contains("写している間に書き換わりました"), "{why}");
    assert_eq!(count.load(Ordering::SeqCst), 3);
    c.cleanup();
}

#[test]
fn WALの書きかけも写しから読め_書き戻したあとは写し直す() {
    let dir = Temp::new("biz_wal");
    let path = dir.0.join("a.sqlite3");
    one_row(&path, "A");
    let writer = Connection::open(&path).unwrap();
    coil_biz::sqlite_toolkit::enable_wal(&writer);
    writer.execute("UPDATE t SET a = 'WALの中'", []).unwrap();
    assert!(dir.0.join("a.sqlite3-wal").metadata().unwrap().len() > 0);
    assert_eq!(first(&path, &quick()), Value::Text("WALの中".into()));
    drop(writer);
    let before = db::open_read_only(&path).unwrap();
    SourceConnection::open(&path).unwrap().update("t", &[("a", Value::Text("書".into()))], &[("a", Value::Text("WALの中".into()))]).unwrap();
    assert_eq!(coil_biz::source_copy::shared().previous(&path), None);
    drop(before);
    assert_eq!(db::read_table(&path, "t").unwrap()[0].get("a"), &Value::Text("書".into()));
}

#[test]
fn 無いファイルは作らず_別物は断る() {
    let dir = Temp::new("biz_none");
    let path = dir.0.join("無い.sqlite3");
    assert!(db::open_read_only(&path).err().unwrap().contains("ファイルが見つかりません"));
    assert!(SourceConnection::open(&path).err().unwrap().contains("ファイルが見つかりません"));
    assert!(!path.exists());
    let other = dir.0.join("別物.db");
    std::fs::write(&other, "Standard ACE DB").unwrap();
    assert!(db::open_read_only(&other).err().unwrap().contains("sqlite3 のファイルではありません"));
    let p = db::probe(&other);
    assert!(p.exists && !p.is_sqlite && !p.error.is_empty());
    assert_eq!(db::list_source_files(&dir.0), [other]);
}

// ------------------------------------------------------------------ 3回見てから決める(現場の指示)
fn locator(hook: impl Fn(u32) + Send + Sync + 'static) -> Locator {
    let mut l = Locator::default();
    l.wait = Duration::ZERO;
    l.before_try = Some(Box::new(hook));
    l
}

#[test]
fn 途中で見えるようになれば第1パスを使う() {
    let dir = Temp::new("biz_loc");
    let target = dir.0.join("SIKALOT.sqlite3");
    let made = target.clone();
    let l = locator(move |n| if n == 2 { std::fs::write(&made, b"").unwrap() });
    let hit = l.locate(&dir.0, "SIKALOT", false);
    assert_eq!((hit.path, hit.tries), (Some(target), 2));
}

#[test]
fn 三回見て無いと届かないを分け_1分だけ覚える() {
    let dir = Temp::new("biz_loc2");
    let seen = Arc::new(AtomicU32::new(0));
    let n = seen.clone();
    let l = locator(move |_| { n.fetch_add(1, Ordering::SeqCst); });
    let none = l.locate(&dir.0, "SIKALOT", false);
    assert!(none.absent() && !none.unreachable() && none.tries == 3);
    let far = l.locate(&dir.0.join("届かない"), "SIKALOT", true);
    assert!(far.unreachable() && !far.absent());
    assert_eq!(seen.load(Ordering::SeqCst), 6);
    assert_eq!(l.locate(&dir.0, "SIKALOT", false), none);
    assert_eq!(seen.load(Ordering::SeqCst), 6, "1分は覚えている");
    std::fs::write(dir.0.join("SIKALOT.db"), b"").unwrap();
    l.forget();
    assert!(l.locate(&dir.0, "SIKALOT", false).path.is_some());
}

#[test]
fn 待ちと回数はPythonと同じ() {
    let (l, c) = (Locator::default(), Copier::default());
    assert_eq!((l.tries, l.wait, l.remember), (3, Duration::from_secs(1), Duration::from_secs(60)));
    assert_eq!((c.retries, c.wait, c.reuse), (3, Duration::from_millis(500), Duration::from_secs(10)));
    assert_eq!(db::BUSY_TIMEOUT, Duration::from_secs(10));
}
