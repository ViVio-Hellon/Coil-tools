//! 統2 終わりの判断: 誰も見ていないか・保存していない入力・閉じてよいかの問い・管理者以外停止・控え。Python と全件同じか
mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use coil_biz::shell::close_ask::CloseAsk;
use coil_biz::shell::idle::Watch;
use coil_biz::shell::remote_stop::{has_administrator, rule_matches, Me, RemoteStop, Site};
use coil_biz::shell::screens::{Pages, Signal};
use coil_biz::shell::stop_keep::{Restored, StopKeep};
use coil_biz::sqlite_toolkit::Row;
use common::*;
use regex::Regex;
use serde_json::{json, Map, Value as J};

fn num(v: &J) -> f64 {
    v.as_f64().unwrap_or_else(|| float(v))
}
fn dec(v: &J) -> J {
    match v {
        J::Object(o) if o.len() == 1 && o.contains_key("f") => json!(float(v)),
        J::Array(a) => a.iter().map(dec).collect(),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), dec(x))).collect()),
        other => other.clone(),
    }
}
/// 整数で書いた数(Python の 0)と小数は、値が同じなら同じ
fn flat(v: &J) -> J {
    match dec(v) {
        J::Number(n) => json!(n.as_f64()),
        J::Array(a) => a.iter().map(flat).collect(),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), flat(x))).collect()),
        other => other,
    }
}
fn few(v: (Vec<String>, Vec<J>)) -> J {
    json!([v.0, v.1.len(), v.1[v.1.len().saturating_sub(2)..]])
}
fn arr(v: &J) -> Option<&[J]> {
    v.as_array().map(Vec::as_slice)
}
fn said(v: &J) -> J {
    let text = Regex::new(r"\d\d/\d\d \d\d:\d\d").unwrap().replace_all(&v.to_string(), "<いつ>").into_owned();
    serde_json::from_str(&Regex::new(r"\d\d:\d\d").unwrap().replace_all(&text, "<時>")).unwrap()
}

#[test]
fn 誰も見ていないか() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for (n, rows) in list(&g["idle"]).iter().enumerate() {
        let (mut w, mut mono, mut wall) = (Watch::default(), 1000.0, if n + 1 == list(&g["idle"]).len() { 1000.0 } else { 50000.0 });
        for (i, row) in list(rows).iter().enumerate() {
            let a = &row[0];
            let got = if a[0] == "tick" {
                mono += num(&a[1]);
                wall += num(&a[1]) + num(&a[2]);
                json!([w.check_wake(wall, mono), w.overdue(mono)])
            } else {
                mono += if wall == 1000.0 || n + 1 == list(&g["idle"]).len() { 0.01 } else { 0.0 };
                if n + 1 == list(&g["idle"]).len() {
                    wall = mono;
                }
                w.signal(s(&a[1]), a[2] == true, a[3].as_bool(), s(&a[4]), mono);
                J::Null
            };
            d.same(|| format!("{n}-{i} {a}"), &flat(&row[1]), &flat(&got));
        }
    }
    d.end("統2 誰も見ていないか");
}

#[test]
fn 保存していない入力() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for (n, rows) in list(&g["pages"]).iter().enumerate() {
        let (mut p, mut mono, mut wall) = (Pages::default(), 1000.0, 50000.0);
        for (i, row) in list(rows).iter().enumerate() {
            let a = &dec(&row[0]);
            mono += num(&a[1]);
            wall += num(&a[1]);
            let got = if a[0] == "sleep" {
                wall += num(&a[2]);
                json!(p.skip_sleep(wall, mono))
            } else {
                p.page(&Signal { client: s(&a[2]), hidden: a[3].as_bool(), leaving: a[4] == true, replaces: s(&a[5]), labels: arr(&a[6]), fields: arr(&a[7]) }, mono);
                J::Null
            };
            d.same(|| format!("{n}-{i} {}", row[0]), &flat(&row[1]),
                   &flat(&json!([got, p.unsaved(true, mono), p.unsaved(false, mono), few(p.values()), p.live(mono), p.ever])));
        }
    }
    d.end("統2 保存していない入力");
}

#[test]
fn 閉じてよいかの問い() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for (n, rows) in list(&g["asks"]).iter().enumerate() {
        let (it, mut mono, mut seq) = (CloseAsk::default(), 1000.0, 0);
        for (i, row) in list(rows).iter().enumerate() {
            let (a, page) = (&row[0], s(&row[0][2]));
            mono += num(&a[1]) / 4.0;
            let got = match s(&a[0]) {
                "seen" => json!(it.seen(page, mono)),
                "gone" => json!(it.gone(page)),
                "ask" => {
                    seq = it.ask(mono);
                    json!(seq)
                }
                "done" => {
                    seq += 1;
                    json!(it.done())
                }
                _ => json!(it.answer(page, seq + a[3].as_i64().unwrap(), s(&a[4]), mono)),
            };
            let live = it.live(mono);
            let got = json!([got, live, it.pending(page, mono), it.verdict(&live), it.verdict(&["shell-a".into(), "無い画面".into()])]);
            d.same(|| format!("{n}-{i} {a}"), &flat(&row[1]), &flat(&got));
        }
    }
    d.end("統2 閉じてよいかの問い");
}

struct Share(PathBuf);
impl Site for Share {
    fn master_dir(&self) -> PathBuf {
        self.0.clone()
    }
    fn master_db(&self) -> Option<PathBuf> {
        None
    }
    fn password_ok(&self, _: &str) -> bool {
        false
    }
}
fn my_answer(dir: &Path) -> J {
    let Some(file) = std::fs::read_dir(dir).ok().and_then(|mut d| d.find_map(|e| e.ok().filter(|e| e.path().extension().is_some_and(|x| x == "json")))) else { return J::Null };
    serde_json::from_str(&std::fs::read_to_string(file.path()).unwrap()).unwrap()
}

#[test]
fn 管理者以外停止() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for (n, rows) in list(&g["remote"]).iter().enumerate() {
        let tmp = Temp::new("remote_stop");
        let me = Me { pc: "PC-LINE1".into(), login: "u2".into(), kind: "browser".into(), mode: "rust".into(), version: "9.9.9".into() };
        let (r, mut at, mut mono) = (RemoteStop::new(Box::new(Share(tmp.0.clone())), me), 5000.0, 1000.0);
        let folder = tmp.0.join("管理者以外停止").join("コイル梱包ツール");
        for (i, row) in list(rows).iter().enumerate() {
            let a = &dec(&row[0]);
            let mut got = J::Null;
            match s(&a[0]) {
                "tick" => {
                    at += num(&a[1]);
                    mono += num(&a[1]);
                    let of = |v: &J| list(v).iter().map(|x| s(x).to_string()).collect::<Vec<_>>();
                    got = json!(r.tick(at, mono, &|| of(&a[2]), &|| of(&a[3])));
                }
                "order" => {
                    let (path, data) = (folder.join("お願い.json"), dec(&g["orders"][a[1].as_u64().unwrap() as usize]));
                    std::fs::create_dir_all(&folder).unwrap();
                    let _ = std::fs::remove_file(&path);
                    if !data.is_null() {
                        std::fs::write(&path, data.as_str().map_or(data.to_string(), String::from)).unwrap();
                        if data.get("expires_at").is_some_and(|e| num(e) < 4e9) {
                            std::fs::File::options().write(true).open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
                        }
                    }
                }
                "notes_seen" => r.notes_seen(&r.notes()),
                "leave" => r.leave(),
                "seen" => r.page_seen(s(&a[1]), mono),
                "gone" => r.page_gone(s(&a[1])),
                _ => r.report(s(&a[1]), list(&a[2]), list(&a[3]), mono),
            }
            let (mut band, mut mine) = (r.screen_state(), my_answer(&folder.join("稼働中")));
            if !band.is_null() {
                (band["deadline_ms"], band["now_ms"]) = (json!(0), json!(0));
            }
            if !mine.is_null() {
                (mine["pid"], mine["started_at"]) = (json!(0), json!(0));
                if a[0] == "leave" {
                    mine["beat_at"] = json!(0);
                }
            }
            d.same(|| format!("{n}-{i} {a}"), &flat(&row[1]), &flat(&said(&json!([got, band, r.screens_left(mono), few(r.screen_values()), r.notes(), mine]))));
        }
    }
    d.end("統2 管理者以外停止");
}

#[test]
fn お願いを出せる端末か() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for row in list(&g["rights"]) {
        let of = Row(row[0].as_object().unwrap().iter().map(|(k, v)| (k.clone(), value(v))).collect());
        let right = has_administrator(&value(&row[0]["権限"]));
        d.same(|| row.to_string(), &row[1], &json!([rule_matches(&of, s(&row[2]), s(&row[3])), right]));
    }
    d.end("統2 お願いを出せる端末か");
}

fn keep_marks(v: &J) -> J {
    let of = |re: &str, t: &str, to: &str| Regex::new(re).unwrap().replace_all(t, to).into_owned();
    // 00000000-000000(手で置いた控え)は、そのまま比べる
    let text = v.to_string().replace("控え-00000000-000000", "控え-<手>");
    let text = of(r"控え-\d{8}-\d{6}", &text, "控え-<時刻>").replace("控え-<手>", "控え-00000000-000000");
    let text = of(r#"((?:saved|restored)_at\\": )[\d.]+"#, &text, "$1 0");
    serde_json::from_str(&of(r"\d\d/\d\d \d\d:\d\d", &text, "<いつ>")).unwrap()
}
/// 控えの中身は JSON として比べる(欄の並びは問わない)
fn parsed(v: &J) -> J {
    match v {
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), x.as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(x.clone()))).collect::<Map<_, _>>()),
        other => other.clone(),
    }
}

#[test]
fn 控え() {
    let (g, mut d) = (golden("統2_終わり.json"), Diff::default());
    for (i, row) in list(&g["keeps"]).iter().enumerate() {
        let (a, tmp) = (&row[0], Temp::new("stop_keep"));
        let (k, asked) = (StopKeep::new(tmp.0.clone()), RefCell::new(vec![]));
        let material = match &a[2] {
            J::String(_) => Err(()),
            J::Null => Ok(None),
            m => Ok(Some(m.clone())),
        };
        let saved = k.save(list(&a[0]).iter().map(|n| s(n).into()).collect(), list(&a[1]).clone(), material);
        plant(&tmp.0, a[4].as_object().unwrap());
        let start = json!(tree(&tmp.0));
        let notes = k.restore(&|m| {
            asked.borrow_mut().push(m.clone());
            match s(&a[3]) {
                "done" => Restored::Done,
                "busy" => Restored::Busy,
                "notyet" => Restored::NotYet,
                _ => Restored::Broken,
            }
        });
        let after = json!(tree(&tmp.0));
        k.acknowledge(&[vec!["ほかの知らせ".to_string()], notes.clone()].concat());
        let saved = match saved {
            Ok(names) => json!([true, names]),
            Err(names) => json!([false, names]),
        };
        let got = [saved, keep_marks(&start), keep_marks(&json!(notes)), keep_marks(&after), keep_marks(&json!(tree(&tmp.0)))];
        let want: Vec<J> = list(&row[1]).iter().map(parsed).collect();
        d.same(|| format!("{i} {a}"), &json!(want), &got.iter().map(parsed).collect());
    }
    d.end("統2 控え");
}
