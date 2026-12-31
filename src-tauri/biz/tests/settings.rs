//! 土5 設定・管理パスワードの照合: Python の答えと全件同じか(パスワードは試験用に作った文字だけ)
#![allow(non_snake_case)]
mod common;

use coil_biz::admin_password as pw;
use coil_biz::local_settings as ls;
use coil_biz::pyos::{self, read_text};
use coil_biz::shared_settings;
use coil_biz::user_settings::{Kind, UserSettings};
use common::*;
use serde_json::{json, Value as J};
use std::path::Path;

fn put(path: &Path, text: &J) {
    if let Some(text) = text.as_str() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}
fn left(path: &Path) -> J {
    let aside = std::fs::read_dir(path.parent().unwrap())
        .map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().contains("壊れていた")).count()).unwrap_or(0);
    json!([read_text(path).ok(), aside])
}

#[test]
fn 設定の読み書きが全件同じ() {
    let g = golden("土5_設定.json");
    let mut d = Diff::default();
    for r in list(&g["app_wide"]) {
        let t = Temp::new("biz_app");
        let path = t.0.join("conf/user_config.json");
        put(&path, &r[0]);
        let read = J::Object(ls::load(&path));
        let ok = ls::save(&path, s(&r[1]), r[2].clone()).is_ok();
        d.same(|| format!("統合の設定 {r}"), &json!([r[3], r[4], r[5]]), &json!([read, ok, left(&path)]));
    }
    for r in list(&g["users"]) {
        let t = Temp::new("biz_user");
        let path = t.0.join("conf/user_config.json");
        put(&path, &r[2]);
        let u = UserSettings::new(path.clone(), if s(&r[0]) == "details" { Kind::Details } else { Kind::Material });
        let read = J::Object(u.load());
        let ok = if s(&r[1]) == "save" { u.save(&[(s(&r[3]), r[4].clone())]) } else { u.clear(s(&r[3])) };
        d.same(|| format!("機能の設定 {r}"), &json!([r[5], r[6], r[7]]), &json!([read, ok, left(&path)]));
    }
    for r in list(&g["keep_days"]) {
        d.same(|| format!("残す日数 {r}"), &r[1], &json!(ls::log_keep_days(json!({"log_keep_days": r[0]}).as_object().unwrap())));
    }
    for r in list(&g["themes"]) {
        d.same(|| format!("色 {r}"), &r[1], &json!(ls::theme(json!({"theme": r[0]}).as_object().unwrap())));
    }
    d.end("土5 設定の読み書き");
}

#[test]
fn 撹拌と照合が全件同じ() {
    let g = golden("土5_設定.json");
    let mut d = Diff::default();
    for r in list(&g["codes"]) {
        let got = pw::encode(s(&r[0]), &unhex(s(&r[1])), r[2].as_u64().unwrap() as u32);
        d.same(|| format!("撹拌 {r}"), &r[3], &json!(got));
    }
    for r in list(&g["matches"]) {
        d.same(|| format!("照合 {r}"), &r[2], &json!(pw::matches(s(&r[0]), s(&r[1]))));
    }
    assert_eq!((pw::ITERATIONS, pw::SALT_BYTES), (200_000, 16));
    d.end("土5 撹拌と照合");
}

#[test]
fn 共有の設定の読み方が全件同じ() {
    let g = golden("土5_設定.json");
    let mut d = Diff::default();
    for r in list(&g["shared"]) {
        let t = Temp::new("biz_shared");
        let top = pyos::realpath(&t.0);
        let (mut folder, mut jfolder) = (top.join("共有"), top.join("共有"));
        match s(&r[2]) {
            "別" => jfolder = top.join("控え"),
            "届かない" => {
                folder = top.join("無い").join("共有");
                jfolder = folder.clone();
            }
            _ => {}
        }
        if ["同じ", "別"].contains(&s(&r[2])) {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::create_dir_all(&jfolder).unwrap();
            let master = folder.join("梱包資材マスタ.sqlite3");
            match &r[0] {
                J::Null => {}
                J::String(_) => std::fs::write(master, "sqlite ではない").unwrap(),
                statements => make_db(&master, statements),
            }
            match &r[1] {
                J::Null => {}
                J::String(text) => std::fs::write(jfolder.join(shared_settings::FILE_NAME), text).unwrap(),
                control => std::fs::write(jfolder.join(shared_settings::FILE_NAME), control.to_string()).unwrap(),
            }
        }
        let key = if folder == jfolder { folder.display().to_string() } else { format!("{} | {}", folder.display(), jfolder.display()) };
        let cached = r[3].as_str().map(|c| json!({"path": if c == "同じ場所" { &key } else { "x" }, "values": {"qa_mark": "写し"}, "read_at": "前"}));
        let before = std::fs::read_dir(&jfolder).map(|x| x.count()).unwrap_or(0);
        let snap = shared_settings::read(&folder, &jfolder, cached.as_ref());
        assert_eq!(std::fs::read_dir(&jfolder).map(|x| x.count()).unwrap_or(0), before, "読むだけで共有に何か置いた");
        let ok: Vec<bool> = ["試験用の合言葉", "試験用の既定", ""].iter().map(|w| pw::verify(w, &snap, &|p| p == "試験用の既定")).collect();
        let kept: Vec<J> = snap.cache.iter().map(|c| c["values"].clone()).collect();
        let got = json!([snap.values, snap.source, no_parser(&snap.problem), snap.master.state(), no_parser(&snap.master.problem), snap.master.note,
                         snap.master.rowids, no_parser(&snap.json_problem), kept, ok]);
        d.same(|| format!("共有 {} {} {} {}", r[0], r[1], r[2], r[3]), &r[4], &no_place(&got, &top));
    }
    d.end("土5 共有の設定の読み方と照合");
}
