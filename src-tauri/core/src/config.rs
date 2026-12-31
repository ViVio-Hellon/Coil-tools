//! アプリの置き場所・固有値(config/app.json)・この端末のローカル領域。
//! 決め方は Python の `common/app_config.py` と同じ。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

fn env_text(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// アプリ一式のフォルダ(`bridge.py` がある所)。
///
/// 配るときは exe をフォルダの直下に置く。開発中は `src-tauri/target/...` から
/// 動くので、上へたどって探す。`COIL_PACKING_TOOLS_ROOT` で指定もできる。
pub fn app_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        if let Some(root) = env_text("COIL_PACKING_TOOLS_ROOT") {
            return PathBuf::from(root);
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let start = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut dir = start.clone();
        // 新しい cargo は試験の実行ファイルを target/debug/build/<名前>/<印>/out の下に置く
        for _ in 0..12 {
            if dir.join("bridge.py").is_file() {
                return dir;
            }
            match dir.parent() {
                Some(parent) => dir = parent.to_path_buf(),
                None => break,
            }
        }
        start
    })
}

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
        .unwrap_or(Value::Null)
}

fn conf() -> &'static Value {
    static CONF: OnceLock<Value> = OnceLock::new();
    CONF.get_or_init(|| {
        let path = env_text("COIL_PACKING_TOOLS_APP_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| app_root().join("config").join("app.json"));
        read_json(&path)
    })
}

fn conf_text(key: &str, fallback: &str) -> String {
    conf()[key].as_str().map(str::trim).filter(|v| !v.is_empty()).unwrap_or(fallback).to_string()
}

pub fn app_id() -> String {
    conf_text("app_id", "nlm.coil-packing-tools")
}

pub fn display_name() -> String {
    conf_text("display_name", "コイル梱包ツール")
}

/// Python の処理に戻す区切り(配る全部の PC。docs/Rust移行台帳.md の8章)
pub fn python_features() -> &'static Value {
    &conf()["python_features"]
}

/// 統合ツールの版(config/app.json)。読めなければ外枠を組んだときの版
pub fn version() -> String {
    conf_text("version", env!("CARGO_PKG_VERSION"))
}

/// 統合ツールの版と3機能の版の組。入れ替えたあと、古いまま動いているものを見分ける
/// (`common/versions.py` の `version_set` と同じ考え)。
pub fn version_set() -> String {
    let modules = app_root().join("modules");
    let json = |name: &str| {
        read_json(&modules.join(name).join("config").join("app.json"))["version"].as_str().unwrap_or("").to_string()
    };
    let pena = std::fs::read_to_string(modules.join("packing_pena_label").join("app").join("config.py"))
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|l| l.trim_start().starts_with("APP_VERSION"))?;
            line.split(['"', '\'']).nth(1).map(str::to_string)
        })
        .unwrap_or_default();
    format!(
        "app={};details={};pena={};material={}",
        version(),
        json("packing_details"),
        pena,
        json("packing_material_calculation")
    )
}

/// この端末のローカル領域(Python の `app_config.local_root()` と同じ決め方)
pub fn local_root() -> PathBuf {
    if let Some(dir) = env_text("COIL_PACKING_TOOLS_LOCAL_DIR") {
        return PathBuf::from(dir);
    }
    let name = conf_text("local_dir_name", "CoilPackingTools");
    if let Some(base) = env_text("LOCALAPPDATA").or_else(|| env_text("XDG_DATA_HOME")) {
        return PathBuf::from(base).join(name);
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local").join("share").join(name)
}

/// 試し・試験の置き場所で動いているか(ふだんの置き場所のものと並べて動かしてよい)
pub fn separate_place() -> bool {
    env_text("COIL_PACKING_TOOLS_LOCAL_DIR").is_some()
}

pub fn runtime_dir() -> PathBuf {
    let dir = local_root().join("runtime");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 起動できないときに案内するログの場所(Python が答えられないとき用)
pub fn log_hint() -> String {
    local_root().join("logs").display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 版の組は4つとも埋まる() {
        // 試験はリポジトリの中で動くので、上へたどって本物の設定を読む
        assert!(app_root().join("bridge.py").is_file(), "{}", app_root().display());
        assert_eq!(app_id(), "nlm.coil-packing-tools");
        for part in version_set().split(';') {
            let (name, value) = part.split_once('=').unwrap();
            assert!(value.contains('.'), "{name} の版が読めない: {value}");
        }
    }
}
