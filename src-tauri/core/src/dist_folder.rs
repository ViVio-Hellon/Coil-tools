//! 配布用フォルダを作る(ペナラベルの設定画面の「配布用フォルダを作る」と `--make-dist`)。
//!
//! ```text
//! 機側用統合_VER<版>\配布メモ.txt
//! 機側用統合_VER<版>\機側ツール\   … 一式(exe・設定・画面の部品・説明書)
//! ```
//! 作り直しで消すのは、前にここで作ったフォルダ(`配布メモ.txt` があるもの)だけ

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use coil_biz::pyos::{inside, realpath, tidy};
use coil_biz::{log, log_distribution, pyjson};
use serde_json::{json, Value};

use crate::{config, places};

const NAME: &str = "packing_pena_label.dist_folder";
/// 直下で配るもの。1つでも無ければ作らない
const INCLUDE: [&str; 11] = ["README.md", "Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat", "modules", "config", "templates", "static", "docs"];
const INCLUDE_SCRIPTS: &str = "scripts";
pub const EXE_NAME: &str = "コイル梱包ツール.exe";
const EXE_CANDIDATES: [&str; 3] = ["CoilPackingTools.exe", "src-tauri/target/release/CoilPackingTools.exe", EXE_NAME];
/// 中にあっても写さないもの(`*` は先頭か末尾だけ)
const EXCLUDE: [&str; 37] = [
    "__pycache__", "*.py", "*.pyc", "*.pyo", ".pytest_cache", ".coverage", ".coverage.*", "htmlcov", "*.tmp", "*.bak", "*.bak-*", ".DS_Store", "Thumbs.db", "desktop.ini",
    "*.sqlite3", "*.sqlite3-wal", "*.sqlite3-shm", "*.sqlite3-journal", "*.log", "*.log.*", "logs", "instance.lock", "instance.json", "*.lock", "local.json",
    "tests", "tools", "*.db", "*.db-wal", "*.db-shm", "user_config.json", "requirements.txt", ".git", ".github", "src-tauri", "runtime", ".claude",
];
const SETTINGS: &str = "配布設定";
const SETTINGS_FILE: &str = "設定.json";
const MEMO: &str = "配布メモ.txt";
const PREFIX: &str = "機側用統合";
const TOOL_DIR: &str = "機側ツール";

pub struct Made {
    pub out: PathBuf,
    pub tool_dir: PathBuf,
    pub lines: Vec<String>,
    pub files: usize,
    pub with_settings: bool,
    pub zip: String,
}
pub struct Order {
    pub out: Option<PathBuf>,
    pub with_settings: bool,
    pub force: bool,
    pub zip: bool,
    pub exe: Option<PathBuf>,
}

fn excluded(name: &str) -> bool {
    EXCLUDE.iter().any(|p| match (p.strip_prefix('*'), p.strip_suffix('*')) {
        (Some(mid), Some(_)) => name.contains(mid.trim_end_matches('*')),
        (Some(end), None) => name.ends_with(end),
        (None, Some(head)) => name.starts_with(head),
        _ => name == *p,
    })
}
/// 紛れ込んだ配布設定(古い置き場所・書き出しの途中)
fn stray(name: &str) -> bool {
    name == SETTINGS || name.starts_with(&format!("{SETTINGS}."))
}
fn copy_tree(from: &Path, to: &Path, skip: &dyn Fn(&str) -> bool) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for item in fs::read_dir(from)? {
        let item = item?;
        let name = item.file_name();
        if skip(&name.to_string_lossy()) {
            continue;
        }
        if item.path().is_dir() { copy_tree(&item.path(), &to.join(&name), skip)? } else { fs::copy(item.path(), to.join(&name)).map(|_| ())? }
    }
    Ok(())
}
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        out.push(path.clone());
        if path.is_dir() {
            walk(&path, out)?;
        }
    }
    Ok(())
}

/// (機能, 呼び名, 書き出した場所)
fn sources(facts: &Value) -> Vec<(&'static str, &'static str, PathBuf)> {
    let of = |v: &Value| PathBuf::from(v.as_str().unwrap_or(""));
    vec![("packing_details", "梱包明細", of(&facts["details"]["distribution"])), ("packing_pena_label", "ペナラベル", of(&facts["pena"]["distribution"])),
         ("packing_material_calculation", "資材計算", of(&facts["material"]["distribution"])), ("common", "共通（ログ）", of(&facts["shell"]["log"]["dist_dir"]))]
}
fn label(module: &str, key: &str) -> String {
    match module {
        "packing_details" => coil_biz::distribution::label(key).into(),
        "packing_pena_label" => coil_biz::pena::distribution::label(key).into(),
        "packing_material_calculation" => coil_biz::material::distribution::label(key).into(),
        _ => log_distribution::label(key).into(),
    }
}
/// 配布設定の中身を、メモと画面に出す形で
fn settings_lines(module: &str, folder: &Path) -> Vec<String> {
    let read = fs::read_to_string(folder.join(SETTINGS_FILE)).map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()));
    let data = match read {
        Ok(v) => v,
        Err(why) => return vec![format!("  （読めませんでした: {why}）")],
    };
    let mut lines: Vec<String> = data["settings"].as_object().into_iter().flatten().map(|(k, v)| {
        let shown = v.as_bool().map_or_else(|| pyjson::py_str(v), |b| if b { "する" } else { "しない" }.into());
        format!("  {}: {shown}", label(module, k))
    }).collect();
    if let Some(at) = data["created_at"].as_str().filter(|t| !t.is_empty()) {
        lines.push(format!("  （作成 {at} / {}）", data["created_on"].as_str().unwrap_or("")));
    }
    if lines.is_empty() { vec!["  （中身がありません）".into()] } else { lines }
}

pub fn build(facts: &Value, root: &Path, order: &Order) -> Result<Made, String> {
    if let Some(exe) = order.exe.as_ref().filter(|e| !e.is_file()) {
        return Err(format!("指定された exe がありません: {}", tidy(exe).display()));
    }
    let root = realpath(root);
    let out = order.out.clone().unwrap_or_else(|| facts["pena"]["default_out"].as_str().unwrap_or("").into());
    let out = tidy(&out);                       // 打たれた `/` も、Windows では `\` で見せる
    if !out.is_absolute() {
        return Err(format!("作る場所はフルパスで指定してください: {}", out.display()));
    }
    let out = realpath(&out);
    if inside(&root, &out) || inside(&out, &root) {
        return Err(format!("アプリのフォルダの中（またはその上）には作れません: {}\n（次に作るとき、前に作ったものまで写してしまいます）", out.display()));
    }
    if out.exists() && !out.is_dir() {
        return Err(format!("同じ名前のファイルがあります: {}", out.display()));
    }
    if out.is_dir() && fs::read_dir(&out).map_err(|e| format!("作れませんでした: {e}"))?.next().is_some() {
        if !order.force {
            return Err(format!("{} はもうあって、中身があります。\n別の場所を指定するか、作り直してください。", out.display()));
        }
        if !out.join(MEMO).is_file() {
            return Err(format!("{} は配布用フォルダではない（{MEMO} がない）ので、消して作り直すことはしません。別の場所を指定してください。", out.display()));
        }
        fs::remove_dir_all(&out).map_err(|e| format!("作れませんでした: {e}"))?;
    }
    let made = fill(facts, &root, &out, order);
    if made.is_err() {
        let _ = fs::remove_dir_all(&out);
    }
    let mut made = made?;
    if order.zip {
        let path = out.with_file_name(format!("{}.zip", out.file_name().unwrap_or_default().to_string_lossy()));
        pack(&out, &path).map_err(|e| format!("作れませんでした: {e}"))?;
        made.zip = path.display().to_string();
        made.lines.push(format!("zip も作りました: {}", made.zip));
    }
    log::info(NAME, &format!("配布用フォルダを作りました: {}（{} ファイル、配布設定 {}）", out.display(), made.files, if made.with_settings { "あり" } else { "なし" }));
    Ok(made)
}

fn fill(facts: &Value, root: &Path, parent: &Path, order: &Order) -> Result<Made, String> {
    let io = |e: std::io::Error| format!("作れませんでした: {e}");
    let tool = parent.join(TOOL_DIR);
    fs::create_dir_all(&tool).map_err(io)?;
    let names = || INCLUDE.into_iter().chain([INCLUDE_SCRIPTS]);
    let missing: Vec<&str> = names().filter(|n| !root.join(n).exists()).collect();
    if !missing.is_empty() {
        return Err(format!("配るはずのファイルがありません: {}", missing.join(", ")));
    }
    for name in names() {
        let from = root.join(name);
        if from.is_dir() {
            copy_tree(&from, &tool.join(name), &|n| excluded(n) || stray(n)).map_err(io)?;
        } else {
            fs::copy(&from, tool.join(name)).map_err(io)?;
        }
    }
    let pena = &facts["pena"];
    let mut lines = vec![
        format!("配布用フォルダを作りました: {}", parent.display()),
        format!("一式は中の「{TOOL_DIR}」フォルダです（フォルダ名に版は入れていません）"),
        format!("版: {}", places::versions_line(facts)),
        format!("   （ペナラベルの中身の指紋 {} / {}）", pena["code_stamp"].as_str().unwrap_or(""), pena["build"].as_str().unwrap_or("")),
        "Python は使いません。配った先に入れるものはありません。".into(),
    ];
    let exe = order.exe.clone().or_else(|| EXE_CANDIDATES.iter().map(|n| root.join(n)).find(|p| p.is_file()))
        .ok_or("入口の exe がありません。GitHub Actions で作った CoilPackingTools.exe を、アプリのフォルダの直下に置いてから\
                作り直してください（Start.vbs も stop.bat もこの exe を呼びます）。")?;
    fs::copy(&exe, tool.join(EXE_NAME)).map_err(io)?;
    lines.push(format!("exe を入れました: {EXE_NAME}（元: {}）", exe.display()));

    let found: Vec<_> = sources(facts).into_iter().filter(|(_, _, dir)| dir.join(SETTINGS_FILE).is_file()).collect();
    let with_settings = order.with_settings && !found.is_empty();
    if with_settings {
        lines.push(format!("{SETTINGS} フォルダを入れました（配った先が起動時に読み込みます）:"));
        for (key, label, dir) in &found {
            let to = tool.join(SETTINGS).join(key);
            copy_tree(dir, &to, &excluded).map_err(io)?;
            lines.push(format!("  [{label}] {SETTINGS}\\{key}"));
            lines.extend(settings_lines(key, &to).into_iter().map(|l| format!("  {l}")));
        }
        let rest: Vec<&str> = sources(facts).iter().filter(|s| s.0 != "common" && !found.iter().any(|f| f.0 == s.0)).map(|s| s.1).collect();
        if !rest.is_empty() {
            lines.push(format!("  書き出していない機能: {}（配った先で 1 台ずつ設定します）", rest.join("・")));
        }
    } else {
        lines.push("配布設定は入れていません。配った先で 1 台ずつ各機能の設定画面から設定してください。".into());
        if order.with_settings {
            lines.push("  （各機能の設定画面の「配布設定」で書き出すと、次からは一緒に配れます）".into());
        }
    }

    // 入っていてはいけないものが無いか、最後に確かめる
    let mut all = vec![];
    walk(&tool, &mut all).map_err(io)?;
    let leaked: Vec<String> = all.iter().filter(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        excluded(&name) || (stray(&name) && !(with_settings && **p == tool.join(SETTINGS)))
    }).map(|p| p.strip_prefix(&tool).unwrap_or(p).display().to_string()).collect();
    if !leaked.is_empty() {
        return Err(format!("配ってはいけないものが入ったため、作るのをやめました: {}", leaked.join(", ")));
    }
    let files = all.iter().filter(|p| p.is_file()).count();
    lines.push(format!("ファイル数: {files}"));
    // Windows のメモ帳でも崩れないよう BOM 付き・CRLF
    fs::write(parent.join(MEMO), format!("\u{feff}{}", memo(&lines).replace('\n', "\r\n"))).map_err(io)?;
    Ok(Made { out: parent.into(), tool_dir: tool, lines, files, with_settings, zip: String::new() })
}

fn pack(folder: &Path, to: &Path) -> Result<(), String> {
    use zip::write::SimpleFileOptions;
    let mut all = vec![];
    walk(folder, &mut all).map_err(|e| e.to_string())?;
    all.sort();
    let mut z = zip::ZipWriter::new(fs::File::create(to).map_err(|e| e.to_string())?);
    for path in all {
        let name = path.strip_prefix(folder.parent().unwrap_or(folder)).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            z.add_directory(name, SimpleFileOptions::default()).map_err(|e| e.to_string())?;
        } else {
            z.start_file(name, SimpleFileOptions::default()).map_err(|e| e.to_string())?;
            z.write_all(&fs::read(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        }
    }
    z.finish().map(|_| ()).map_err(|e| e.to_string())
}

/// 画面の「配布用フォルダを作る」への答え(パスワードは、受けた側が確かめてある)
pub fn reply(facts: &Value, body: &Value) -> Value {
    use coil_biz::pena::truthy;
    let out = body["out"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(PathBuf::from);
    let order = Order { out, with_settings: body.get("withSettings").is_none_or(truthy), force: truthy(&body["force"]), zip: truthy(&body["zip"]), exe: None };
    match build(facts, config::app_root(), &order) {
        Err(why) => json!({"ok": false, "level": "warn", "message": why}),
        Ok(m) => json!({"out": m.out.display().to_string(), "tool_dir": m.tool_dir.display().to_string(), "lines": m.lines, "files": m.files,
                        "withSettings": m.with_settings, "zipPath": m.zip, "ok": true, "level": "info",
                        "message": format!("配布用フォルダを作りました（{} ファイル）: {}", m.files, m.out.display())}),
    }
}

fn memo(lines: &[String]) -> String {
    let (app, now) = (config::display_name(), chrono::Local::now().format("%Y-%m-%d %H:%M"));
    format!("{app} 配布メモ（{now}）\n\n{}\n\n\
配った先ですること
  1. 中の「{TOOL_DIR}」フォルダを、決まった場所（例 C:\\業務ツール\\。共有サーバーでもよい）に置く。
     版はこの親フォルダ（{PREFIX}_VER…）の名前にだけ入っています。「{TOOL_DIR}」の名前は変えない
     （版が変わるたびに道が変わると、業務ツール統合ランチャーの登録やショートカットが切れる）
  2. scripts\\make_shortcuts.vbs をダブルクリックすると、そのフォルダに
     ショートカットが2つできる（{app}(ブラウザ版)・{app}(デスクトップ版)）。
  3. {EXE_NAME} で起動する（デスクトップ版。ポートを使いません）。
     ブラウザで使うときは Start.vbs（どちらも同じ exe が動きます）。
     配布設定があれば、起動したときに読み込みます
     （その端末ですでに入れてある設定は上書きしません）
     デスクトップ版とブラウザ版は同時には動きません（片方を終えてから）

以前の版から入れ替えるとき
  1. 古い版を止める。業務ツール統合ランチャーに登録しているときは［更新のため全 PC で止める］。
     そうでなければ、画面の「終了」か stop.bat
  2. 置いてある「{TOOL_DIR}」フォルダの名前を変えて残し、新しい「{TOOL_DIR}」を同じ場所に置く
     （上書きすると、もう使わない Python のファイルが残る。残っていても動きは変わらない）
     端末ごとの設定・作業状態・書き出した CSV・記録・ログは %LOCALAPPDATA% の下（PackingDetails・
     PackingPenaLabel・CoilMaterialTool。統合アプリのログは CoilPackingTools）にあるので、
     入れ替えても消えません。Microsoft Store の Python で動いていた端末の分は、最初の起動で写します
  3. 起動して確かめる
  前の版へ戻すときは、残しておいたフォルダの名前を元に戻す（手元のデータはそのまま使えます）

入れていないもの: tests・tools・.git・src-tauri（exe のソース）・*.sqlite3（マスタの写しなど）・ログ・起動中の印
", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 一式を作り_消してよいのは前に作った物だけ() {
        let dir = std::env::temp_dir().join(format!("coil-dist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (root, out) = (dir.join("アプリ"), dir.join("配布"));
        for name in INCLUDE.iter().chain([&INCLUDE_SCRIPTS]) {
            if name.contains('.') { fs::create_dir_all(&root).unwrap(); fs::write(root.join(name), "x").unwrap(); } else { fs::create_dir_all(root.join(name)).unwrap(); }
        }
        fs::create_dir_all(root.join("modules/a/tests")).unwrap();
        fs::write(root.join("modules/a/old.py"), "x").unwrap();
        fs::write(root.join("modules/a/画面.css"), "x").unwrap();
        fs::create_dir_all(root.join("配布設定/packing_details")).unwrap();
        fs::write(root.join("配布設定/packing_details").join(SETTINGS_FILE), r#"{"settings":{"auto_import_on_start":true},"created_at":"2027/01/01"}"#).unwrap();
        let facts = json!({"details": {"distribution": root.join("配布設定/packing_details")}, "pena": {"distribution": "/none"}, "material": {"distribution": "/none"}, "shell": {"log": {"dist_dir": "/none"}}});
        let order = |force, zip| Order { out: Some(out.clone()), with_settings: true, force, zip, exe: None };
        assert!(build(&facts, &root, &order(false, false)).err().unwrap().contains("exe がありません"));
        assert!(!out.exists(), "途中で断ったら何も残さない");
        fs::write(root.join("CoilPackingTools.exe"), "exe").unwrap();
        let made = build(&facts, &root, &order(false, true)).unwrap();
        assert!(made.tool_dir.join(EXE_NAME).is_file() && made.tool_dir.join("modules/a/画面.css").is_file());
        assert!(!made.tool_dir.join("modules/a/old.py").exists() && !made.tool_dir.join("modules/a/tests").exists());
        assert!(made.with_settings && made.tool_dir.join("配布設定/packing_details").join(SETTINGS_FILE).is_file());
        assert!(Path::new(&made.zip).is_file());
        assert!(build(&facts, &root, &order(false, false)).is_err(), "中身がある");
        assert!(build(&facts, &root, &order(true, false)).is_ok());
        fs::remove_file(out.join(MEMO)).unwrap();
        assert!(build(&facts, &root, &order(true, false)).is_err(), "作った物でなければ消さない");
        assert!(out.exists());
    }
}
