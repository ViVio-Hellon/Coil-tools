//! 「試しに起動.bat」(`--trial`)。**設定とデータの写しだけ**を使って、自分をもう1つ起こす。
//!
//! - この PC の手元のデータ4フォルダと、共有の台帳・マスタを「試し用データ」へ**写す**。元は読むだけ
//! - 置き場所は全部「試し用データ」へ向ける。設定に入っていた道は写しから外すので、試しの操作は共有へ届かない
//! - 手元のデータも共有も無い PC では、同梱の見本データを使う。2回目からは前の写しをそのまま使う

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use coil_biz::startup;
use serde_json::{json, Value};

use crate::bridge::{new_token, Bridge, Shell};
use crate::control::out_line as say;
use crate::features::{details_import, details_settings, material};
use crate::{config, places};

const LOCALS: [&str; 4] = ["CoilPackingTools", "PackingDetails", "PackingPenaLabel", "CoilMaterialTool"];
/// (種類, 写しのフォルダ名)
const KINDS: [(&str, &str); 4] = [("lot", "台帳"), ("konpo", "梱包課共有"), ("lot2", "台帳2"), ("master", "梱包資材マスタ")];

struct Trial {
    data: PathBuf,
    sample: PathBuf,
}
impl Trial {
    fn new() -> Self {
        let top = config::app_root().parent().unwrap_or(config::app_root());
        Self { data: top.join("試し用データ"), sample: top.join("中身").join("見本データ") }
    }
    fn local(&self) -> PathBuf {
        self.data.join("手元の写し")
    }
    fn at(&self, kind: &str) -> PathBuf {
        self.data.join("共有の写し").join(KINDS.iter().find(|k| k.0 == kind).map_or(kind, |k| k.1))
    }
    fn mark(&self) -> PathBuf {
        self.data.join("写しました.txt")
    }
    /// 写しだけを見る環境変数を付けて、自分を起こす形
    fn me(&self, everything: bool) -> io::Result<Command> {
        let mut c = Command::new(std::env::current_exe()?);
        let ours = |n: &OsString| {
            let n = n.to_string_lossy();
            ["COIL_", "PACKING_", "PPL_", "PACKAGING_TOOL_"].iter().any(|h| n.starts_with(h)) && n != "COIL_PACKING_TOOLS_QUIET"
        };
        std::env::vars_os().filter(|(n, _)| ours(n)).for_each(|(n, _)| {
            c.env_remove(n);
        });
        let local = self.local();
        c.env("COIL_PACKING_TOOLS_ROOT", config::app_root()).env("COIL_PACKING_TOOLS_LOCAL_DIR", local.join(LOCALS[0])).env("LOCALAPPDATA", &local);
        if !cfg!(windows) {
            c.env("XDG_DATA_HOME", &local).env("XDG_STATE_HOME", &local);
        }
        if everything {
            let dist = self.data.join("配布設定");
            for (name, kind) in [("PACKING_DETAILS_LOT_DB_DIR", "lot"), ("PACKING_DETAILS_LOT_DB_DIR_2", "lot2"), ("PACKING_DETAILS_KONPO_DB_DIR", "konpo"), ("PACKING_DETAILS_SHARED_DIR", "master"),
                                 ("COIL_TOOL_LOT_DB_DIR", "lot"), ("COIL_TOOL_LOT_DB_DIR_2", "lot2"), ("COIL_TOOL_KONPO_DB_DIR", "konpo"), ("COIL_TOOL_MASTER_DB_DIR", "master"), ("PPL_AIM_PATH", "master")] {
                c.env(name, self.at(kind));
            }
            for (name, part) in [("COIL_PACKING_TOOLS_DISTRIBUTION_DIR", "common"), ("PACKING_DETAILS_DISTRIBUTION_DIR", "packing_details"), ("COIL_TOOL_DISTRIBUTION_DIR", "material"), ("PACKING_PENA_DISTRIBUTION_DIR", "pena")] {
                c.env(name, dist.join(part));
            }
            c.env("WEBVIEW2_USER_DATA_FOLDER", self.data.join("窓"));
        }
        c.stdin(Stdio::null());
        Ok(c)
    }

    /// この PC の手元のデータを写す。1つでもあれば真
    fn copy_local(&self) -> io::Result<bool> {
        let (usual, local) = (config::local_base(), self.local());
        let mut had = false;
        for name in LOCALS {
            let from = usual.join(name);
            if from.is_dir() {
                copy_tree(&from, &local.join(name))?;
                say(&format!("  写しました: {}", from.display()));
                had = true;
            }
        }
        // Microsoft Store の Python だけが見ていた場所(前の版)
        let (taken, failed) = startup::carry_private(&usual, &LOCALS.map(|n| (n.to_string(), local.join(n))), &self.data.join("引き継ぎ.json"));
        failed.iter().for_each(|why| say(&format!("  写せませんでした: {why}")));
        Ok(had || !taken.is_empty())
    }
    /// 写した設定(道が入ったまま)で、いまの台帳とマスタの場所を自分に答えさせ、写す
    fn copy_shared(&self) -> io::Result<()> {
        for (kind, _) in KINDS {
            fs::create_dir_all(self.at(kind))?;
        }
        let said = self.me(false)?.arg("--trial-places").stderr(Stdio::null()).output()?;
        let found: Value = serde_json::from_slice(&said.stdout).unwrap_or_default();
        for (kind, _) in KINDS {
            for pair in found[kind].as_array().into_iter().flatten() {
                let of = |i: usize| PathBuf::from(pair[i].as_str().unwrap_or(""));
                if let Err(e) = self.copy_one(kind, &of(0), &of(1)) {
                    say(&format!("  写せませんでした({}): {e}", of(1).display()));
                }
            }
        }
        Ok(())
    }
    fn copy_one(&self, kind: &str, base: &Path, from: &Path) -> io::Result<()> {
        let to = self.at(kind);
        let copy = |from: &Path, to: &Path| -> io::Result<()> {
            fs::create_dir_all(to.parent().unwrap_or(to))?;
            fs::copy(from, to)?;
            say(&format!("  写しました: {}", from.display()));
            Ok(())
        };
        if from.is_file() {
            // 月ごとのフォルダなどは、同じ形で置く
            return copy(from, &to.join(from.strip_prefix(base).unwrap_or(Path::new(from.file_name().unwrap_or_default()))));
        }
        if !from.is_dir() {
            return Ok(());
        }
        let heads = if kind == "master" { ["梱包資材マスタ", "梱包明細"] } else { ["SIKA", "LS4"] };
        for item in fs::read_dir(from)? {
            let item = item?.path();
            let name = item.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let kind_ok = item.extension().is_some_and(|e| ["sqlite3", "db", "accdb", "json"].iter().any(|k| e.eq_ignore_ascii_case(k)));
            if item.is_file() && kind_ok && heads.iter().any(|h| name.starts_with(h)) && !to.join(&name).exists() {
                copy(&item, &to.join(&name))?;
            }
        }
        Ok(())
    }

    fn prepare(&self) -> io::Result<()> {
        if self.mark().is_file() {
            say(&format!("前に写したものを使います: {}", self.data.display()));
            return Ok(());
        }
        if self.data.exists() {
            fs::remove_dir_all(&self.data)?;            // 途中でやめた写し(ここが作るフォルダだけ)
        }
        fs::create_dir_all(self.local())?;
        say("この PC の設定と手元のデータを写しています…");
        let had = self.copy_local()?;
        say("共有の台帳とマスタを写しています(届かないときは少し時間がかかります)…");
        self.copy_shared()?;
        clean_settings(&self.local())?;
        for kind in ["lot", "konpo", "master"] {
            let (from, to) = (self.sample.join(kind), self.at(kind));
            if !had && from.is_dir() && fs::read_dir(&to)?.next().is_none() {
                copy_tree(&from, &to)?;
                say(&format!("  見本データを使います: {}", to.file_name().unwrap_or_default().to_string_lossy()));
            }
        }
        fs::write(self.mark(), "\u{feff}このフォルダは「試しに起動.bat」が作った写しです。消すと、次の起動で写し直します。\n")
    }
}

/// その端末の記録・動いている印は写さない
fn skip(name: &str) -> bool {
    ["logs", "runtime", "pycache", "__pycache__", "EBWebView"].contains(&name) || name.ends_with(".lock") || name.ends_with(".log")
}
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for item in fs::read_dir(from)? {
        let item = item?;
        let name = item.file_name();
        if skip(&name.to_string_lossy()) {
            continue;
        }
        if item.path().is_dir() { copy_tree(&item.path(), &to.join(name))? } else { fs::copy(item.path(), to.join(name)).map(|_| ())? }
    }
    Ok(())
}

fn is_path(v: &Value) -> bool {
    v.as_str().is_some_and(|t| !t.contains("://") && (t.contains(['/', '\\']) || t.trim_start().trim_start_matches('"').starts_with('~')))
}
/// 設定から道を外す(入れ子も)。外した欄は、環境変数で渡す「試し用データ」の中になる
fn drop_paths(v: &Value) -> Value {
    match v {
        Value::Object(o) => o.iter().filter(|(_, v)| !is_path(v)).map(|(k, v)| (k.clone(), drop_paths(v))).collect::<serde_json::Map<_, _>>().into(),
        Value::Array(a) => a.iter().filter(|v| !is_path(v)).map(drop_paths).collect::<Vec<_>>().into(),
        other => other.clone(),
    }
}
fn clean_settings(root: &Path) -> io::Result<()> {
    for item in fs::read_dir(root)? {
        let path = item?.path();
        if path.is_dir() {
            clean_settings(&path)?;
        } else if path.extension().is_some_and(|e| e == "json") {
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let Ok(data) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { continue };
            let cleaned = drop_paths(&data);
            if cleaned != data {
                fs::write(&path, serde_json::to_string_pretty(&cleaned).unwrap_or_default())?;
            }
        }
    }
    Ok(())
}

/// いま使っている台帳とマスタの場所: 種類 → [(元のフォルダ, 写すもの)]。読むだけ
pub fn say_places() -> i32 {
    let facts = places::facts(0);
    let bridge = Bridge::new(config::app_root().into(), new_token(), Shell { kind: "browser", port: 0, diagnostic: false });
    bridge.set_facts(facts.clone());
    let text = |p: &Path| p.display().to_string();
    let src = details_import::sources(&facts);
    let (mut lot, mut konpo) = (vec![], vec![]);
    for (table, path) in src.find() {
        if src.konpo.iter().any(|(t, _)| *t == table) { konpo.push([text(&src.konpo_dir), text(&path)]) } else { lot.push([text(&src.lot_dir), text(&path)]) }
    }
    let same = |p: PathBuf| [text(&p), text(&p)];
    let masters = [details_settings::details(&bridge, &facts).shared_dir(), material::master_place(&bridge, &facts).0];
    say(&json!({"lot": lot, "konpo": konpo, "lot2": src.second_dir.clone().map(same).into_iter().collect::<Vec<_>>(), "master": masters.map(same)}).to_string());
    0
}

/// `--trial` のほかの引数は、起こす側へそのまま渡す
pub fn run(rest: &[String]) -> i32 {
    let t = Trial::new();
    let work = || -> io::Result<i32> {
        if ["--status", "--stop"].iter().any(|a| rest.iter().any(|r| r == a)) {
            // 自動の確認用(写しは作らない)
            return Ok(t.me(true)?.args(rest).status()?.code().unwrap_or(1));
        }
        t.prepare()?;
        t.me(true)?.args(rest).current_dir(&t.data).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        say("起動しました。この窓は閉じます。");
        Ok(0)
    };
    work().unwrap_or_else(|e| {
        say(&format!("[エラー] 試しの用意ができませんでした: {e}"));
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 設定から道だけを外す() {
        let v = json!({"lot_db_dir": r"\\server\share", "line": "機側", "url": "http://a/b", "deep": {"out": "D:/x", "n": 3}, "list": ["C:\\a", "字"]});
        assert_eq!(drop_paths(&v), json!({"line": "機側", "url": "http://a/b", "deep": {"n": 3}, "list": ["字"]}));
    }
}
