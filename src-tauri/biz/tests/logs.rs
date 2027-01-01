//! 土4 ログ・エラーの記録・配布設定: Python の答えと全件同じか・書けなくなったときの決まり
#![allow(non_snake_case)]
mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, NaiveDate, TimeZone};
use coil_biz::incidents::{self as inc, Cause, Incidents, Report};
use coil_biz::log::Level;
use coil_biz::log_distribution::{Distribution, Outcome};
use coil_biz::logs::{self, Logs, Place};
use common::*;
use serde_json::{json, Map, Value as J};

fn map(v: &J) -> Map<String, J> {
    v.as_object().unwrap().clone()
}

#[test]
fn 行の形と伏せ方と記録の文が全件同じ() {
    let g = golden("土4_ログ.json");
    let now = Local.with_ymd_and_hms(2026, 12, 29, 10, 45, 12).unwrap();
    let mut d = Diff::default();
    for r in list(&g["lines"]) {
        let level = match s(&r[0]) {
            "INFO" => Level::Info,
            "WARNING" => Level::Warning,
            "ERROR" => Level::Error,
            _ => Level::Debug,
        };
        d.same(|| format!("行 {r}"), &r[3], &json!(logs::line(now, "meisai.db", level, s(&r[1]), s(&r[2]))));
    }
    for r in list(&g["urls"]) {
        d.same(|| format!("URL {r}"), &r[1], &json!(inc::mask_url(s(&r[0]))));
    }
    for r in list(&g["masks"]) {
        d.same(|| format!("伏せる {r}"), &r[1], &inc::mask(&r[0]));
    }
    for r in list(&g["ids"]) {
        d.same(|| format!("番号 {r}"), &r[1], &json!(inc::is_id(s(&r[0]))));
    }
    for r in list(&g["tool_ids"]) {
        d.same(|| format!("ツールID {r}"), &r[1], &json!(logs::tool_id(&r[0])));
    }
    for r in list(&g["renders"]) {
        let cause = (!r[3].is_null()).then(|| Cause {
            error: s(&r[3][0]).into(), place: s(&r[3][1]).into(), line: s(&r[3][2]).into(), trace: s(&r[3][3]).into() });
        let facts = list(&r[4]).iter().map(|p| (s(&p[0]).to_string(), p[1].clone())).collect();
        let recent: Vec<String> = list(&r[5]).iter().map(|x| s(x).into()).collect();
        let env: Vec<(String, String)> = list(&r[6]).iter().map(|p| (s(&p[0]).into(), s(&p[1]).into())).collect();
        let report = Report { kind: s(&r[0]), title: s(&r[1]), shown: s(&r[2]), cause, facts };
        let got = inc::render("E20261229-104512-ABCD", &report, now, "試験PC", &recent, &env);
        d.same(|| format!("記録の文 {}", r[4]), &r[7], &no_place(&json!(got), Path::new("使わない")));
    }
    d.end("土4 行の形・伏せ方・記録の文");
}

fn place(top: &Path, env: &str) -> Place {
    Place { app_root: top.join("app"), local_logs: top.join("local/logs"), settings: top.join("settings.json"), env_dir: env.into(),
            pc_name: "PC1".into(), tool_id: "coilpacking".into() }
}

#[test]
fn 置き場所と一覧と片付けが全件同じ() {
    let g = golden("土4_ログ.json");
    let day = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
    let mut d = Diff::default();
    for r in list(&g["places"]) {
        let t = Temp::new("biz_logs");
        let top = coil_biz::pyos::realpath(&t.0);
        plant(&top, &map(&g["files"]));
        std::fs::create_dir(top.join("app")).unwrap();
        // 設定の中の {top} は、その PC の道の形で入れる
        let fill = |v: &J| match v.as_str() {
            Some(x) => json!(x.replace("{top}", &top.display().to_string())),
            None => v.clone(),
        };
        let conf = if r[1].is_null() { "{壊れ".to_string() } else {
            J::Object(map(&r[1]).iter().map(|(k, v)| (k.clone(), fill(v))).collect()).to_string()
        };
        std::fs::write(top.join("settings.json"), conf).unwrap();
        let logs = Arc::new(Logs::new(place(&top, s(&fill(&r[2]))), false));
        let i = Incidents::new(logs.clone());
        let p = |x: PathBuf| x.display().to_string();
        let ids = ["E20261201-080000-AAAA", "E20261202-080000-BBBB", "E20261203-080000-CCCC", "E20261204-080000-DDDD",
                   "E20250101-000000-0001", "E20261229-000000-0000"];
        let info: Vec<J> = i.list_recent(100).iter().map(|x| json!([x.id, x.when, x.kind, x.title, x.module, x.repeats])).collect();
        let read: Vec<_> = [ids[0], ids[3], "../x", ids[5]].iter().map(|e| i.read(e)).collect();
        let mut got = json!({
            "dir": p(logs.dir()), "problem": logs.problem(), "today": p(logs.path_for(day)),
            "legacy_dirs": logs.place.legacy_dirs().into_iter().map(p).collect::<Vec<_>>(),
            "legacy_today": logs.legacy_paths_for(day).into_iter().map(p).collect::<Vec<_>>(),
            "list": info, "list2": i.list_recent(2).iter().map(|x| x.id.clone()).collect::<Vec<_>>(),
            "paths": ids.iter().map(|e| p(i.path_for(e))).collect::<Vec<_>>(),
            "read": read,
        });
        let sorted = |mut v: Vec<String>| { v.sort(); json!(v) };
        got["removed"] = sorted(logs.cleanup_old(day));
        got["removed2"] = sorted(i.cleanup_old(day));
        let got = no_place(&got, &top);
        for (k, v) in r[3].as_object().unwrap() {
            d.same(|| format!("{} の {k}", r[0]), v, &got[k]);
        }
        d.same(|| format!("{} の残ったファイル", r[0]), &r[4], &json!(tree(&top).keys().collect::<Vec<_>>()));
    }
    d.end("土4 置き場所・一覧・片付け");
}

/// 書いた日時は動かすたびに変わるので、見本の日時に置き換える
fn no_time(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    let shape = "dddd-dd-dd dd:dd:dd";
    while i < c.len() {
        let hit = i + 19 <= c.len() && shape.chars().zip(&c[i..]).all(|(s, x)| if s == 'd' { x.is_ascii_digit() } else { s == *x });
        if hit { out.push_str("2026-12-29 10:45:12"); } else { out.push(c[i]); }
        i += if hit { 19 } else { 1 };
    }
    out
}

#[test]
fn 配布設定が全件同じ() {
    let g = golden("土4_ログ.json");
    let mut d = Diff::default();
    for r in list(&g["dists"]) {
        let t = Temp::new("biz_dist");
        let top = coil_biz::pyos::realpath(&t.0);
        let dir = top.join("app/配布設定").join("common");
        std::fs::create_dir_all(top.join("app")).unwrap();
        match r[0].as_str() {
            None => {}
            Some("前だけ") => plant(&top, &map(&json!({"app/配布設定/common.前/設定.json": "{}"}))),
            Some("フォルダだけ") => std::fs::create_dir_all(&dir).unwrap(),
            Some(text) => plant(&top, &map(&json!({"app/配布設定/common/設定.json": text}))),
        }
        std::fs::write(top.join("settings.json"), coil_biz::pyjson::dumps(&r[1])).unwrap();
        let x = Distribution { dir, app_root: top.join("app"), settings: top.join("settings.json"), tool_id: "coilpacking".into(),
                               node: "試験PC".into() };
        let said = |o: Outcome| json!([o.ok, no_parser(&o.message), o.reason, o.applied, o.kept]);
        let files = || J::Object(tree(&top).into_iter().map(|(k, v)| (k, json!(no_time(s(&v))))).collect());
        let mut got = match x.load() {
            Ok(b) => vec![json!(b.map(|b| json!([b.settings, b.created_at, b.created_on, b.skipped]))), json!("")],
            Err(why) => vec![J::Null, json!(no_parser(&why))],
        };
        for step in [Distribution::apply_on_start, Distribution::export, Distribution::reapply, Distribution::remove] {
            got.push(said(step(&x)));
            got.push(files());
        }
        for (i, want) in list(&r[2]).iter().enumerate() {
            d.same(|| format!("配布 {} 手元 {} の {i} 番目", r[0], r[1]), want, &no_place(&got[i], &top));
        }
    }
    d.end("土4 配布設定(共通)");
}

#[test]
fn 書けなくなったら既定の場所へ切り替えて書き続ける() {
    let t = Temp::new("biz_switch");
    let top = coil_biz::pyos::realpath(&t.0);
    let conf = |dir: &str| std::fs::write(top.join("settings.json"), json!({"log_dir": top.join(dir)}).to_string()).unwrap();
    conf("出力");
    let l = Logs::new(place(&top, ""), false);
    logs::set_request("R-1");
    l.write("meisai.db", Level::Debug, "1行目");
    logs::set_request("");
    l.write("modules.packing_pena_label.x", Level::Debug, "残さない");
    l.write("ほか", Level::Debug, "残さない");
    let first = l.path_for(Local::now().date_naive());
    let text = coil_biz::pyos::read_text(&first).unwrap();
    assert!(text.ends_with(" | meisai.db | DEBUG | 1行目 [要求 R-1]\n") && text.lines().count() == 1, "{text}");

    conf("別");
    l.apply_settings();
    assert_eq!(l.dir(), top.join("別/coilpacking"));
    assert!(coil_biz::pyos::read_text(&first).unwrap().contains("ログの出力先を変えます"));

    // 置き場所が途中で使えなくなる(同じ名前のファイルに変わった)
    conf("出力2");
    std::fs::create_dir(top.join("出力2")).unwrap();
    l.apply_settings();
    let gone = l.dir();
    let place = l.place.clone();
    drop(l);                                    // 開いたままだと、Windows では消せない
    let l = Logs::new(place, false);
    std::fs::remove_dir_all(&gone).unwrap();
    std::fs::write(&gone, "").unwrap();
    l.write("meisai", Level::Info, "続き");
    assert_eq!(l.dir(), l.place.default_dir());
    assert!(l.problem().contains("書けなくなりました"));
    let text = coil_biz::pyos::read_text(&l.path_for(Local::now().date_naive())).unwrap();
    assert!(text.contains("WARNING | ログの出力先に書けなくなりました") && text.trim_end().ends_with("続き"), "{text}");
    assert_eq!(l.recent(10).len(), 1);
}

#[test]
fn 同じエラーは1件にまとめ_時間がたてば別の1件() {
    let t = Temp::new("biz_inc");
    std::fs::write(t.0.join("settings.json"), "{}").unwrap();
    let mut i = Incidents::new(Arc::new(Logs::new(place(&t.0, ""), false)));
    let r = Report { kind: "screen", title: "題", shown: "", cause: None, facts: Map::new() };
    let a = i.record(&r, "", "鍵", &[]);
    assert!(inc::is_id(&a), "{a}");
    assert_eq!(i.record(&r, "", "鍵", &[]), a);
    let b = i.record(&r, "E20261229-104512-ABCD", "", &[]);
    assert_eq!(b, "E20261229-104512-ABCD");
    let list = i.list_recent(10);
    assert_eq!(list.len(), 2);
    assert_eq!(list.iter().find(|x| x.id == a).unwrap().repeats, 1);
    assert_eq!(inc::DEDUP, Duration::from_secs(600));
    i.dedup = Duration::ZERO;
    let c = i.record(&r, "E20261229-104512-0000", "鍵", &[]);
    assert_eq!(c, "E20261229-104512-0000");
}

/// 何本もの筋が同時に書いても、1行が割れない・抜けない(Python も同じファイルに書く)
#[test]
fn 同時に書いても行が混ざらない() {
    let t = Temp::new("biz_many");
    std::fs::write(t.0.join("settings.json"), "{}").unwrap();
    let writers: Vec<_> = (0..4).map(|n| {
        let l = Logs::new(place(&t.0, ""), false);
        std::thread::spawn(move || (0..200).for_each(|i| l.write("meisai", Level::Info, &format!("筋{n} 番{i} {}", "長".repeat(300)))))
    }).collect();
    writers.into_iter().for_each(|w| w.join().unwrap());
    let l = Logs::new(place(&t.0, ""), false);
    let text = coil_biz::pyos::read_text(&l.path_for(Local::now().date_naive())).unwrap();
    assert_eq!(text.lines().count(), 800);
    assert!(text.lines().all(|x| x.ends_with(&"長".repeat(300)) && x.matches(" | ").count() == 3));
}

#[test]
fn 打たれた保存先は決まった区切りで見せる() {
    let t = Temp::new("biz_log_typed");
    let top = t.0.as_path();
    let want = top.join("出力").join("中").join("coilpacking");
    let typed = format!("{}/./出力//中/", top.display());
    assert_eq!(place(top, "").target_for(&typed).display().to_string(), want.display().to_string());
    assert_eq!(place(top, &typed).resolve().0.display().to_string(), want.display().to_string());
}
