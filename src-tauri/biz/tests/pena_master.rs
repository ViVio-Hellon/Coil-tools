//! ペ1 資材重量の読み方・マスタ管理: Python の答えと全件同じか。共有DB への書き方(途中で切れる・2回・2台)
mod common;

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::{Duration, SystemTime};

use coil_biz::pena::access_bridge::AccessBridge;
use coil_biz::pena::master_admin::{self as MA, Fail, Who};
use coil_biz::pena::material_repo::{self, MaterialRepo, Places};
use common::*;
use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::{json, Value as J};

const GOLDEN: &str = "ペ1_マスタ.json";
const WEIGHT: &str = "資材重量";

/// 見本と同じ形に(試験のフォルダ・時刻を印に)
fn plain(v: &J, dir: &Path) -> J {
    let dir = serde_json::to_string(&dir.display().to_string()).unwrap();
    let text = v.to_string().replace(&dir[1..dir.len() - 1], "<W>").replace("<W>\\\\", "<W>/");
    let text = Regex::new(r"20\d\d-\d\d-\d\d \d\d:\d\d:\d\d").unwrap().replace_all(&text, "<いま>").into_owned();
    serde_json::from_str(&Regex::new(r"\d{8}_\d{6}").unwrap().replace_all(&text, "<時刻>")).unwrap()
}

fn shown(r: Result<J, Fail>) -> J {
    r.unwrap_or_else(|f| match f {
        Fail::Refused(kind, message) => json!({"refused": kind, "status": MA::status(kind), "message": message}),
        Fail::Broken(why) => json!({"broken": why}),
    })
}

fn who(v: &J) -> Who {
    let of = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Who { pc: of("pc"), line: of("line"), user: of("user"), mode: of("mode") }
}

fn dump(path: &Path) -> J {
    let conn = Connection::open(path).unwrap();
    let mut st = conn.prepare("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").unwrap();
    let made: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    made.into_iter().map(|(name, sql)| {
        let mut rows = vec![];
        if sql.starts_with("CREATE TABLE") {
            let mut st = conn.prepare(&format!("SELECT rowid, * FROM \"{name}\"")).unwrap();
            let n = st.column_count();
            let mut q = st.query([]).unwrap();
            while let Some(r) = q.next().unwrap() {
                rows.push((0..n).map(|i| match r.get_ref(i).unwrap() {
                    ValueRef::Null => J::Null,
                    ValueRef::Integer(i) => json!(i),
                    ValueRef::Real(x) => f(x),
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    ValueRef::Blob(b) => json!({"b": hex(b)}),
                }).collect::<J>());
            }
        }
        if name == MA::HISTORY_TABLE {
            // 続けて直したときに秒が変わったかどうかだけの行は、比べない(行の番号も)
            let now = |v: &J| v.as_str().is_some_and(|t| t.starts_with("20"));
            rows.retain(|r| r.get(11).is_none() || !((r[9] == "更新日時" || r[9] == "登録日時") && now(&r[10]) && now(&r[11])));
            rows.iter_mut().for_each(|r| r[0] = json!(0));
        }
        json!([name, sql, rows])
    }).collect()
}

/// 見本の書き方 → JSON の値
fn dec(v: &J) -> J {
    match v {
        J::Object(o) if o.len() == 1 && o.contains_key("f") => json!(float(v)),
        J::Array(a) => a.iter().map(dec).collect(),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), dec(x))).collect()),
        other => other.clone(),
    }
}

#[test]
fn マスタ管理() {
    let g = golden(GOLDEN);
    let mut d = Diff::default();
    for (n, run) in list(&g["runs"]).iter().enumerate() {
        let tmp = Temp::new("pena_master");
        let db = tmp.0.join(format!("m{n}.sqlite3"));
        make_db(&db, &g["bases"][s(&run[0])]);
        let path = db.display().to_string();
        for (i, step) in list(&run[1]).iter().enumerate() {
            let op = dec(&step[0]);
            let table = op[1].as_str().unwrap_or("");
            let got = match s(&op[0]) {
                "tables" => MA::tables(&path),
                "page" => shown(MA::page(&path, table, s(&op[2]), s(&op[3]), s(&op[4])).map(Into::into)),
                "install" => {
                    MA::install_triggers(&path, "この PC");
                    J::Null
                }
                "save" => shown(MA::save_row(&path, table, op[2].as_i64(), &op[3], &who(&g["whos"][op[4].as_u64().unwrap() as usize]))),
                _ => shown(MA::delete_row(&path, table, op[2].as_i64().unwrap(), &who(&g["whos"][op[3].as_u64().unwrap() as usize]))),
            };
            d.same(|| format!("{n} {} {i} {op}", run[0]), &step[1], &plain(&got, &tmp.0));
        }
        // けた外れの小数の書き方だけは、SQLite の部品の版で違う(台帳の7章)
        let got = plain(&dump(&db), &tmp.0).to_string().replace("\"1.0e+16\"", "\"10000000000000000.0\"");
        let (want, got) = (list(&run[2]), serde_json::from_str::<J>(&got).unwrap());
        d.same(|| format!("{n} 表の数"), &json!(want.len()), &json!(list(&got).len()));
        for (a, b) in want.iter().zip(list(&got)) {
            d.same(|| format!("{n} {} 中身 {}", run[0], a[0]), a, b);
        }
    }
    for row in list(&g["odd"]) {
        let tmp = Temp::new("pena_odd");
        let name = s(&row[0]);
        let path = match name {
            "" => String::new(),
            _ => tmp.0.join(format!("{name}.sqlite3")).display().to_string(),
        };
        if name == "壊れた" {
            std::fs::write(&path, b"not a database".repeat(100)).unwrap();
        }
        let me = Who::default();
        let got = json!([MA::why_not(&path), MA::tables(&path), shown(MA::page(&path, WEIGHT, "", "", "asc").map(Into::into)),
                         shown(MA::save_row(&path, WEIGHT, Some(1), &json!({"a": 1}), &me)), shown(MA::delete_row(&path, WEIGHT, 1, &me))]);
        d.same(|| format!("書き先 {name:?}"), &row[1], &plain(&got, &tmp.0));
    }
    d.end("ペ1 マスタ管理");
}

fn bridge(dir: &Path) -> AccessBridge {
    AccessBridge::new(dir, Duration::from_secs(5))
}

#[test]
fn 資材重量の読み方() {
    let g = golden(GOLDEN);
    let mut d = Diff::default();
    for run in list(&g["reads"]) {
        let tmp = Temp::new("pena_read");
        let (db, csv) = (tmp.0.join("master.sqlite3"), tmp.0.join("資材.csv"));
        let of = |used: &J, p: &Path| if s(used).is_empty() { String::new() } else { p.display().to_string() };
        let places = Places { db: of(&run[0][0], &db), csv: of(&run[0][1], &csv), ..Places::default() };
        let mut repo = MaterialRepo::new(places, bridge(&tmp.0), Duration::ZERO);
        for (n, (act, want)) in list(&g["acts"]).iter().zip(list(&run[2])).enumerate() {
            let what = s(&act[0]);
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + n as u64);
            let put = |p: &Path| std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
            match what {
                "clear" => repo.clear(),
                "csv" => {
                    let _ = std::fs::remove_file(&csv);
                    if let Some(name) = act[1].as_str() {
                        std::fs::write(&csv, unhex(s(&g["csvs"][name]))).unwrap();
                        put(&csv);
                    }
                }
                "same" => {}
                _ => {
                    let _ = std::fs::remove_file(&db);
                    if what == "壊れた" {
                        std::fs::write(&db, b"not a database".repeat(100)).unwrap();
                    } else if act[1].is_array() {
                        make_db(&db, &act[1]);
                    }
                    if db.exists() {
                        put(&db);
                    }
                }
            }
            let name = |p: &str| Path::new(p).file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            let got = match repo.load(run[1].as_bool().unwrap()) {
                Ok(t) => json!([t.fields, t.records.iter().map(|r| r.iter().map(enc).collect::<J>()).collect::<J>(), t.content_hash(), t.is_empty(), name(&t.source)]),
                Err(why) => json!(why),
            };
            let mut said = repo.describe();
            let said = said.as_object_mut().unwrap();
            said.shift_remove("readAt");
            let as_of = said.shift_remove("asOf").unwrap() != "";
            let all = json!([what, got, said, repo.last_error, as_of, name(s(&repo.cache_info()["sourcePath"]))]);
            d.same(|| format!("{} {} {n} {what}", run[0], run[1]), want, &plain(&all, &tmp.0));
        }
    }
    let tmp = Temp::new("pena_csv");
    let path = tmp.0.join("a.csv");
    for row in list(&g["texts"]) {
        std::fs::write(&path, unhex(s(&row[0]))).unwrap();
        d.same(|| format!("CSV {}", row[0]), &row[1], &material_repo::csv_rows(&path).map_or_else(|e| json!(e), |r| json!(r)));
    }
    d.end("ペ1 資材重量の読み方");
}

/// 編集履歴に入る小数の文字は SQLite の部品が作る。実際に使う範囲(0〜2,000・小数3けた)で Python の部品と同じ
#[test]
fn 小数の文字は_pythonの部品と同じ() {
    use sha2::Digest;
    let conn = Connection::open_in_memory().unwrap();
    let mut st = conn.prepare("SELECT CAST(CAST(? AS REAL) AS TEXT)").unwrap();
    let mut sum = sha2::Sha256::new();
    let steps = (0..=2_000_000).step_by(7).map(|i| f64::from(i) / 1000.0);
    for v in steps {
        let text: String = st.query_row([v], |r| r.get(0)).unwrap();
        sum.update(text + "\n");
    }
    assert_eq!(hex(&sum.finalize()), "9adac86fff11db01c82a15a29157af4b804bccb09c884e2e830ddb49f6c49e4e");
}

#[test]
fn 設定が変わったら読み直す() {
    let tmp = Temp::new("pena_change");
    let (a, b) = (tmp.0.join("a.csv"), tmp.0.join("b.csv"));
    std::fs::write(&a, "梱包資材名,単位質量\nA,1\n").unwrap();
    std::fs::write(&b, "梱包資材名,単位質量\nB,2\n").unwrap();
    let to = |p: &Path| Places { csv: p.display().to_string(), ..Places::default() };
    let hour = Duration::from_secs(3600);
    let mut repo = MaterialRepo::new(to(&a), bridge(&tmp.0), hour);
    assert_eq!(repo.load(false).unwrap().unit_of("A").0, "1");
    std::fs::write(&a, "梱包資材名,単位質量\nA,9\n").unwrap();
    assert_eq!(repo.load(false).unwrap().unit_of("A").0, "1", "確かめる間のうちは、前の内容");
    assert_eq!(repo.load(true).unwrap().unit_of("A").0, "9", "計算のときは、必ず読み直す");
    assert!(!repo.reconfigure(to(&a), hour, hour));
    assert!(repo.reconfigure(to(&b), hour, hour));
    assert_eq!(repo.load(false).unwrap().unit_of("B").0, "2");
}

/// cscript の代わりの台本で、答えの受け取り方を確かめる(本物の ACE は実機)
#[cfg(unix)]
#[test]
fn accessの答えの受け取り方() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new("pena_ace");
    let mut ace = bridge(&tmp.0);
    let db = tmp.0.join("梱包資材マスタ.accdb");
    let fake = |name: &str, body: &str| {
        let p = tmp.0.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    assert!(ace.fetch(&db, WEIGHT).unwrap_err().starts_with("VBScript が見つかりません: "));
    std::fs::create_dir_all(ace.vbs.parent().unwrap()).unwrap();
    std::fs::write(&ace.vbs, "").unwrap();
    assert!(ace.fetch(&db, WEIGHT).unwrap_err().starts_with("Access ファイルが見つかりません: "));
    std::fs::write(&db, "").unwrap();
    let good = fake("good", r#"[ "$1 $2" = "//nologo //B" ] && [ "$5" = "資材重量" ] && [ -z "$6" ] && printf '%s' '{"ok":true,"fields":["\u540d"],"records":[["1.5"],[null]]}'"#);
    let none = fake("none", "echo だめ >&2; exit 1");
    let no = fake("no", r#"echo '{"ok":false,"error":"connect failed"}'"#);
    ace.candidates = vec![tmp.0.join("無い"), none.clone(), no.clone(), fake("junk", "echo これは違う"), good];
    let (fields, records) = ace.fetch(&db, WEIGHT).unwrap();
    assert_eq!((fields, records.len()), (vec!["名".to_string()], 2));
    ace.candidates = vec![none.clone(), no.clone()];
    assert_eq!(ace.fetch(&db, WEIGHT).unwrap_err(), format!(
        "Access を読めません。\n{}: 応答が空 rc=1 stderr=だめ\n{}: connect failed\n詳細: だめ", none.display(), no.display()));
    ace.candidates = vec![fake("slow", "exec sleep 30")];
    ace.timeout = Duration::from_secs(1);
    assert_eq!(ace.fetch(&db, WEIGHT).unwrap_err(), "Access 読取がタイムアウトしました (1s)");
}

// ------------------------------------------------------------------ 共有DB への書き方
fn shared(tmp: &Temp) -> String {
    let db = tmp.0.join("master.sqlite3");
    make_db(&db, &golden(GOLDEN)["bases"]["ふつう"]);
    db.display().to_string()
}
fn me(pc: &str) -> Who {
    Who { pc: pc.into(), ..Who::default() }
}

/// 書いている途中で切れたら、何も書かなかったことになる(行も、仕掛けも、履歴も)
#[test]
fn 途中で切れても_書きかけを残さない() {
    let tmp = Temp::new("pena_cut");
    let path = shared(&tmp);
    let before = dump(Path::new(&path));
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE; UPDATE \"資材重量\" SET \"単位質量\" = '壊'; CREATE TABLE 途中 (a);").unwrap();
        // 確定の前に落ちた・通信が切れた(閉じる)
    }
    assert_eq!(dump(Path::new(&path)), before);
    // ほかの PC が書いている間は待ち、終わらなければ断る。書けたと言わない
    let busy = Connection::open(&path).unwrap();
    busy.execute_batch("BEGIN IMMEDIATE").unwrap();
    let Err(Fail::Refused(kind, why)) = MA::save_row(&path, WEIGHT, Some(1), &json!({"単位質量": "1"}), &me("A")) else { panic!() };
    assert_eq!(kind, MA::WRITE_FAILED);
    assert!(why.ends_with("database is locked"), "{why}");
    drop(busy);
    assert_eq!(dump(Path::new(&path)), before);
    // 確かめてから開くまでに消えていたら、空のファイルを作らない
    std::fs::remove_file(&path).unwrap();
    assert!(MA::save_row(&path, WEIGHT, Some(1), &json!({"単位質量": "1"}), &me("A")).is_err());
    assert!(!Path::new(&path).exists());
}

/// 同じ頼みが2回届いても、値は1回と同じ。履歴も増えない(行を足す頼みは、Python と同じく2行になる)
#[test]
fn 同じ物を2回送る() {
    let tmp = Temp::new("pena_twice");
    let path = shared(&tmp);
    let count = |sql: &str| Connection::open(&path).unwrap().query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    for _ in 0..2 {
        MA::save_row(&path, WEIGHT, Some(1), &json!({"単位質量": "0.7", "更新日時": "同じ"}), &me("A")).unwrap();
    }
    assert_eq!(count("SELECT COUNT(*) FROM 資材マスタ編集履歴 WHERE 操作='更新' AND 列='単位質量'"), 1);
    MA::delete_row(&path, WEIGHT, 2, &me("A")).unwrap();
    let Err(Fail::Refused(kind, _)) = MA::delete_row(&path, WEIGHT, 2, &me("A")) else { panic!() };
    assert_eq!(kind, MA::NO_ROW);
    assert_eq!(count("SELECT COUNT(*) FROM 資材重量"), 4);
}

/// 2台が同時に、仕掛けの無いマスタへ書く。どの変更も残り、だれが も取り違えない
#[test]
fn 二台が同時に書く() {
    let tmp = Temp::new("pena_two");
    let path = shared(&tmp);
    let gate = Arc::new(Barrier::new(2));
    let run = |pc: &'static str, row: i64| {
        let (path, gate) = (path.clone(), gate.clone());
        std::thread::spawn(move || {
            gate.wait();
            for i in 0..15 {
                MA::save_row(&path, WEIGHT, Some(row), &json!({"単位質量": format!("{pc}{i}")}), &me(pc)).unwrap();
                MA::save_row(&path, WEIGHT, None, &json!({"梱包資材名": format!("{pc}{i}")}), &me(pc)).unwrap();
            }
        })
    };
    for t in [run("A", 1), run("B", 2)] {
        t.join().unwrap();
    }
    let conn = Connection::open(&path).unwrap();
    let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(one("SELECT COUNT(DISTINCT 梱包資材名) FROM 資材重量 WHERE 梱包資材名 GLOB '[AB][0-9]*'"), 30);
    for pc in ["A", "B"] {
        assert_eq!(one(&format!("SELECT COUNT(*) FROM 資材マスタ編集履歴 WHERE 操作='更新' AND 列='単位質量' AND PC='{pc}' AND 後 LIKE '{pc}%'")), 15);
    }
    assert_eq!(one("SELECT COUNT(*) FROM 資材マスタ編集履歴 WHERE 操作='自動記録を開始'"), 4, "仕掛けは1回だけ入る");
    assert_eq!(conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
}
