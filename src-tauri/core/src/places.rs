//! 置き場所と版。起動のときに一度だけ決め、画面と業務の処理へ `facts` として渡す。
//!
//! 前の版(Python)の各 `config.py` と同じ決め方・同じ環境変数にする(データをそのまま引き継ぐため)

use std::path::{Path, PathBuf};

use coil_biz::{logs, startup};
use serde_json::{json, Map, Value};

use crate::config::{self, app_root, env_text, read_json};

/// 取り込み元のファイル名(3機能で同じ)
const LOT_FILES: [(&str, &str); 3] = [("仕掛ロット", "SIKALOT.sqlite3"), ("仕掛引当", "SIKAHIKI.sqlite3"), ("仕掛受注", "SIKAODR.sqlite3")];
const KONPO_FILE: &str = "LS4LOT.sqlite3";
const MASTER: &str = "梱包資材マスタ.sqlite3";

/// 機能1つ: (フォルダ, 設定ファイルの環境変数, 領域の環境変数, 領域の名前)
struct Module {
    folder: &'static str,
    conf_env: &'static str,
    local_env: &'static str,
    local: &'static str,
}
const DETAILS: Module = Module { folder: "packing_details", conf_env: "PACKAGING_TOOL_APP_CONFIG", local_env: "PACKAGING_TOOL_LOCAL_DIR", local: "PackingDetails" };
const MATERIAL: Module = Module { folder: "packing_material_calculation", conf_env: "COIL_TOOL_APP_CONFIG", local_env: "COIL_TOOL_LOCAL_DIR", local: "CoilMaterialTool" };
const PENA: &str = "packing_pena_label";
const PENA_LOCAL: &str = "PackingPenaLabel";

impl Module {
    fn root(&self) -> PathBuf {
        app_root().join("modules").join(self.folder)
    }
    fn conf_path(&self) -> PathBuf {
        env_text(self.conf_env).map_or_else(|| self.root().join("config").join("app.json"), PathBuf::from)
    }
    fn conf(&self) -> Value {
        read_json(&self.conf_path())
    }
    fn place(&self) -> PathBuf {
        env_text(self.local_env).map_or_else(|| config::local_base().join(self.conf()["local_dir_name"].as_str().unwrap_or(self.local)), PathBuf::from)
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}
fn shown(p: impl AsRef<Path>) -> String {
    p.as_ref().display().to_string()
}
/// 環境変数か、決まりの場所
fn or(env: &str, other: impl Into<PathBuf>) -> String {
    env_text(env).unwrap_or_else(|| shown(other.into()))
}
fn or_text(env: &str, other: &Value) -> String {
    env_text(env).unwrap_or_else(|| text(other))
}
fn pairs(of: &[(&str, &str)]) -> Value {
    json!(of.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>())
}

/// この端末の名前
pub fn node() -> String {
    env_text("COMPUTERNAME").or_else(host_name).unwrap_or_default()
}
#[cfg(windows)]
fn host_name() -> Option<String> {
    None
}
#[cfg(not(windows))]
fn host_name() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}
pub fn login() -> String {
    ["USERNAME", "LOGNAME", "USER"].iter().find_map(|n| env_text(n)).unwrap_or_default()
}
pub fn os_name() -> String {
    #[cfg(windows)]
    return crate::process::windows_version();
    #[cfg(not(windows))]
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

fn pena_local() -> PathBuf {
    if cfg!(windows) || env_text("LOCALAPPDATA").is_some() && env_text("XDG_STATE_HOME").is_none() {
        return config::local_base().join(PENA_LOCAL);
    }
    env_text("XDG_STATE_HOME").map_or_else(|| config::home().join(".local").join("state"), PathBuf::from).join(PENA_LOCAL)
}

fn distribution(env: &str, name: &str) -> (String, String) {
    let dir = PathBuf::from(or(env, app_root().join("配布設定").join(name)));
    let (root, real) = (app_root().canonicalize(), dir.canonicalize());
    let rel = match (&root, &real) {
        (Ok(root), Ok(real)) => real.strip_prefix(root).ok().map(Path::to_path_buf),
        _ => dir.strip_prefix(app_root()).ok().map(Path::to_path_buf),
    };
    let told = rel.map_or_else(|| shown(&dir), |r| r.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\\"));
    (shown(&dir), told)
}

/// 手元DBの置き場所がまずければ理由(起動は止めない)
fn db_problem(path: &str) -> String {
    const MOVE: &str = "端末ごとのローカル領域へ移してください。";
    if path.starts_with("\\\\") || path.starts_with("//") {
        return format!("手元DBが共有フォルダ(UNCパス)にあります: {path} ── SQLite はネットワーク越しだとファイルロックが正しく効かず、\
                        複数台から同時に使うと壊れることがあります。{MOVE}");
    }
    if crate::process::is_network_drive(path) {
        return format!("手元DBがネットワークドライブにあります: {path} ── {MOVE}");
    }
    String::new()
}
fn version_problem(version: &str) -> String {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return String::new();
    }
    format!("版の書き方が違います: '{version}'。config/app.json の version は「1.0.0」のように数字3つで書いてください。")
}

/// 用意する置き場所 (呼び名, 根, 中に作るフォルダ)
pub fn areas(facts: &Value) -> Vec<(&'static str, PathBuf, Vec<&'static str>)> {
    const INSIDE: [&str; 7] = ["runtime", "logs", "pycache", "cache", "work", "backup", "data"];
    let usual = || INSIDE.iter().filter(|n| **n != "pycache").copied().collect::<Vec<_>>();
    vec![("", config::local_root(), usual()), ("梱包明細", DETAILS.place(), usual()),
         ("ペナラベル", text(&facts["pena"]["local"]).into(), vec!["runtime", "cache", "work", "backup", "config", "work/export"]),
         ("資材計算", MATERIAL.place(), usual())]
}
/// 前の版(Microsoft Store の Python)のデータを探す先 (`%LOCALAPPDATA%` の下の名前, いつもの場所)。環境変数で場所を変えた物は除く
pub fn carried() -> Vec<(String, PathBuf)> {
    let all = [("COIL_PACKING_TOOLS_LOCAL_DIR", "CoilPackingTools", config::local_root()), (DETAILS.local_env, DETAILS.local, DETAILS.place()),
               ("", PENA_LOCAL, pena_local()), (MATERIAL.local_env, MATERIAL.local, MATERIAL.place())];
    all.into_iter().filter(|(env, _, _)| env.is_empty() || env_text(env).is_none()).map(|(_, name, to)| (name.to_string(), to)).collect()
}
/// 統合前の単体版が、起動中に残す記録
pub fn standalone_locks(facts: &Value) -> [PathBuf; 3] {
    [DETAILS.place().join("runtime").join("meisai.lock"), PathBuf::from(text(&facts["pena"]["local"])).join("runtime").join("instance.json"),
     MATERIAL.place().join("runtime").join("main.lock")]
}

/// 「コイル梱包ツール 1.x(梱包明細 … / ペナラベル … / 資材計算 …)」
pub fn versions_line(facts: &Value) -> String {
    let v = &facts["versions"];
    format!("コイル梱包ツール {}(梱包明細 {} / ペナラベル {} / 資材計算 {})", text(&v["app"]), text(&v["details"]), text(&v["pena"]), text(&v["material"]))
}

pub fn facts(port: u16) -> Value {
    let defaults = read_json(&app_root().join("config").join("places.json"));
    let (d, m) = (&defaults["details"], &defaults["material"]);
    let (pc, login, node) = (node(), login(), node());
    let clean_pc = logs::clean_pc_name(&pc);
    let (dc, mc, pv) = (DETAILS.conf(), MATERIAL.conf(), config::pena_version());
    let (app_version, dv, mv) = (config::version(), text(&dc["version"]), text(&mc["version"]));
    let versions = json!({"app": app_version, "details": dv, "pena": pv.0, "material": mv});
    let (dl, ml, pl) = (DETAILS.place(), MATERIAL.place(), pena_local());
    let data = |root: &Path, name: &str| root.join("data").join(name);
    let logs_root = config::local_root().join("logs");
    let root = shown(app_root());

    let (dist, dist_shown) = distribution("PACKING_DETAILS_DISTRIBUTION_DIR", DETAILS.folder);
    let details_db = or("PACKING_DETAILS_DB_PATH", data(&dl, "packing_details.db"));
    let details = json!({
        "display_name": dc["display_name"], "version": dv, "pc": pc, "login": login,
        "hoso_url": or_text("PACKING_DETAILS_HOSO_URL", &d["hoso_url"]), "user_config": or("PACKING_DETAILS_CONFIG_PATH", data(&dl, "user_config.json")),
        "shared_dir": or_text("PACKING_DETAILS_SHARED_DIR", &d["shared_dir"]), "master_db": or_text("PACKING_DETAILS_MASTER_DB", &json!(MASTER)),
        "db": details_db, "history_db": or_text("PACKING_DETAILS_HISTORY_DB", &json!("梱包明細履歴.sqlite3")),
        "records": or("PACKING_DETAILS_RECORDS_DIR", dl.join("records")), "lot_dir": or_text("PACKING_DETAILS_LOT_DB_DIR", &d["lot_dir"]),
        "lot_dir2": env_text("PACKING_DETAILS_LOT_DB_DIR_2").unwrap_or_default(), "konpo_dir": or_text("PACKING_DETAILS_KONPO_DB_DIR", &d["konpo_dir"]),
        "lot_files": pairs(&LOT_FILES), "konpo_files": pairs(&[("仕掛当工程", KONPO_FILE)]), "export_dir": or("PACKING_DETAILS_EXPORT_DIR", dl.join("export")),
        "distribution": dist, "distribution_shown": dist_shown, "node": node,
    });

    let (dist, dist_shown) = distribution("PACKING_PENA_DISTRIBUTION_DIR", PENA);
    let pena_root = app_root().join("modules").join(PENA);
    let pena = json!({
        "root": shown(&pena_root), "app_root": root, "local": shown(&pl), "app_name": "梱包ペナ ラベル・風袋計算", "version": pv.0, "build": pv.1,
        "code_stamp": startup::code_stamp(&pena_root), "pc": clean_pc, "user": login, "node": node, "distribution": dist, "distribution_shown": dist_shown,
        "default_out": shown(app_root().parent().unwrap_or(app_root()).join(format!("機側用統合_VER{app_version}"))), "log_dir": "", "port": port,
        "about": [["OS", os_name(), ""]],
    });

    let (dist, dist_shown) = distribution("COIL_TOOL_DISTRIBUTION_DIR", MATERIAL.folder);
    let material_db = or("COIL_TOOL_DB_PATH", data(&ml, "coil_tool.db"));
    let material = json!({
        "app_root": root, "db": material_db, "user_config": or("COIL_TOOL_CONFIG_PATH", data(&ml, "user_config.json")), "cache": shown(ml.join("cache")),
        "master_dir": or_text("COIL_TOOL_MASTER_DB_DIR", &m["master_dir"]), "master_db": or_text("COIL_TOOL_MATERIAL_DB", &json!(MASTER)),
        "lot_dir": or_text("COIL_TOOL_LOT_DB_DIR", &m["lot_dir"]), "lot_dir2": env_text("COIL_TOOL_LOT_DB_DIR_2").unwrap_or_default(),
        "lot_files": pairs(&LOT_FILES), "konpo_dir": or_text("COIL_TOOL_KONPO_DB_DIR", &m["konpo_dir"]), "konpo_file": KONPO_FILE,
        "workers": m["workers"].as_array().cloned().unwrap_or_default(), "spec_url": m["spec_url"], "auto_import": true, "node": node,
        "display_name": mc["display_name"], "version": mv, "distribution": dist, "distribution_shown": dist_shown,
        "about": {"display_name": mc["display_name"], "version": mv, "version_label": format!("VER{mv}"), "app_id": mc["app_id"], "mode": "main", "port": port,
                  "actual_port": port, "app_root": root, "module_root": shown(MATERIAL.root()), "app_config_path": shown(MATERIAL.conf_path()),
                  "local_root": shown(&ml), "version_problem": version_problem(&mv), "config_error": ""},
    });

    let modules: Vec<Map<String, Value>> = [
        ("details", "梱包明細", "/details", "/details/meisai", text(&dc["display_name"]), &dv, "ViVio-Hellon/packing-details-python-web", "0.13.1"),
        ("pena", "ペナラベル", "/pena", "/pena/", "梱包ペナ ラベル・風袋計算".into(), &pv.0, "ViVio-Hellon/packing-pena-label-python-web", "1.5.0"),
        ("material", "資材計算", "/material", "/material/calc", text(&mc["display_name"]), &mv, "ViVio-Hellon/packing-material-calculation-python-web", "0.2.0"),
    ].into_iter().map(|(key, label, prefix, home, name, version, repo, from)| {
        let Value::Object(o) = json!({"key": key, "label": label, "prefix": prefix, "home": home, "display_name": name, "version": version,
                                      "ported_from": {"repo": repo, "version": from}}) else { unreachable!() };
        o
    }).collect();
    let seen: Vec<Value> = modules.iter().map(|x| {
        let mut x = x.clone();
        x.shift_remove("prefix");
        Value::Object(x)
    }).collect();
    let (dist, dist_shown) = distribution("COIL_PACKING_TOOLS_DISTRIBUTION_DIR", "common");
    let poll = config::conf()["monitoring"]["health_poll_seconds"].as_i64().unwrap_or(15) * 1000;
    let pid = std::process::id();
    let shell = json!({
        "pc": pc, "login": login, "mode": "main", "started_at": coil_biz::shell::remote_stop::now(), "version_label": format!("VER{app_version}"),
        "health_poll_ms": poll, "modules": modules, "keep_dir": shown(config::local_root().join("data").join("停止控え")),
        "health": {"app_id": config::app_id(), "display_name": config::display_name(), "version": app_version, "versions": versions,
                   "version_set": config::version_set(), "version_problem": version_problem(&app_version), "app_root": root, "mode": "main", "port": port,
                   "pid": pid, "job": null, "modules": seen},
        "health_details": {"app_id": dc["app_id"], "display_name": dc["display_name"], "version": dv, "mode": "meisai", "app_root": root,
                           "module_root": shown(DETAILS.root()), "version_problem": version_problem(&dv), "db_path_problem": db_problem(&details_db),
                           "port": port, "pid": pid, "job": null},
        "health_material": {"ok": true, "app_id": mc["app_id"], "display_name": mc["display_name"], "version": mv, "mode": "main"},
        "log": {"app_root": root, "local_logs": shown(&logs_root), "env_dir": env_text("COIL_PACKING_TOOLS_LOG_DIR").unwrap_or_default(), "pc_name": clean_pc,
                "tool_id": logs::tool_id(config::conf()), "node": node, "dist_dir": dist, "dist_shown": dist_shown},
    });
    let who = [pc.as_str(), login.as_str()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(" / ");
    json!({
        "python_features": [], "who": who,
        "display_name": config::display_name(), "versions": versions, "settings": or("COIL_PACKING_TOOLS_SETTINGS_PATH", config::local_root().join("data").join("settings.json")),
        "details": details, "pena": pena, "material": material, "shell": shell,
    })
}
