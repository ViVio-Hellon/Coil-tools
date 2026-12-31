//! ペナラベルの設定(ペ4。元: `app/config.py`)。後のものが勝つ:
//! 既定 → `config/app.json`(同梱)→ `local.json`(この端末。設定画面が書く)→ 環境変数(診断・検証用)

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as J};

use super::material_repo::{Places, ACCDB_NAME};
use super::{py_float_of, to_value, truthy};
use crate::pyjson::{dumps_indent, py_str};
use crate::pynum::{strip, Value};
use crate::pyos::{os_error, os_text, read_text, write_text};
use crate::source_copy::with_suffix;
use crate::{log, record_file::Format};

const LOG: &str = "modules.packing_pena_label.app.config";
pub const APP_ID: &str = "PackingPenaLabel";

pub const LAYER_DEFAULT: &str = "default";
const LAYER_APP: &str = "app";
const LAYER_LOCAL: &str = "local";
const LAYER_ENV: &str = "env";
pub fn layer_label(layer: &str) -> &str {
    match layer {
        LAYER_DEFAULT => "既定値",
        LAYER_APP => "同梱の既定",
        LAYER_LOCAL => "この端末",
        LAYER_ENV => "環境変数",
        other => other,
    }
}

/// Python が起動のときに知らせる、変わらない事実
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// ペナラベルのフォルダ(`modules/packing_pena_label`)
    pub root: PathBuf,
    /// 統合ツールのフォルダ
    pub app_root: PathBuf,
    /// この端末の置き場所(実際に置かれている場所)
    pub local: PathBuf,
    pub app_name: String,
    pub version: String,
    pub build: String,
    pub code_stamp: String,
    /// 統合ツールの版
    pub app_version: String,
    pub pc: String,
    pub user: String,
    /// 書き出した PC の名前
    pub node: String,
    /// 配布設定の置き場所・案内の文に出す形・配布用フォルダの既定
    pub distribution: PathBuf,
    pub distribution_shown: String,
    pub default_out: String,
    /// 画面に出すポート(デスクトップ版は 0)
    pub port: i64,
    pub log_dir: String,
}

fn defaults() -> Map<String, J> {
    let J::Object(m) = json!({
        "app_id": APP_ID, "app_name": "梱包ペナ ラベル・風袋計算", "port": 8731, "host": "127.0.0.1",
        "aim_ref_path": "", "debug_print_path": "", "line_name": "", "record_dir": "", "record_format": "csv", "test_mode": false,
        "size_master_file": "", "material_csv_file": "", "material_db_file": "", "kataban_csv_file": "", "export_dir_path": "",
        "label_stock_file": "", "label_stock_id": "", "label_offset_x_mm": 0.0, "label_offset_y_mm": 0.0, "label_scale_pct": 100.0,
        "barcode_mode": "svg", "barcode_font_family": "K's BarCodeFont Code39", "prefer_access": true, "access_timeout_sec": 60,
        "material_refresh_sec": 300, "db_idle_close_sec": 120, "db_busy_timeout_ms": 15000, "quick_height_width_override": {},
        "show_all_size": false, "visible_sizes": ["1.0mm×53.5mm", "0.8mm×53.5mm"], "hidden_extra_sizes": [], "monitor_level": 1,
    }) else { unreachable!() };
    m
}

/// 型を既定に合わせる。合わなければ None
fn fitted(now: &J, v: &J) -> Option<J> {
    Some(match now {
        J::Bool(_) => json!(truthy(v)),
        J::Number(n) if n.is_f64() => json!(py_float_of(v)?),
        J::Number(_) if v.is_boolean() => v.clone(),
        J::Number(_) => json!(super::size_extra::py_int(&to_value(v)).filter(|_| v.is_number() || v.is_string())?),
        J::String(_) => json!(if v.is_null() { String::new() } else { py_str(v) }),
        _ => v.clone(),
    })
}

/// 設定ファイル。無ければ空。あるのに読めなければ理由(無いのと取り違えない)
fn read_json(path: &Path) -> Result<Map<String, J>, String> {
    let bad = |why: String| format!("設定ファイルを読めません({}): {why}", path.display());
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = std::fs::read_to_string(path).map_err(|e| bad(os_error(&e, path)))?;
    match serde_json::from_str(&text) {
        Ok(J::Object(o)) => Ok(o),
        Ok(_) => Err(bad("中身が設定の形(辞書)ではありません".into())),
        Err(e) => Err(bad(e.to_string())),
    }
}
/// 壊れていても続ける(起動・表示)
fn read_json_or_empty(path: &Path) -> Map<String, J> {
    read_json(path).unwrap_or_else(|why| {
        log::warn(LOG, &format!("設定ファイルの読込に失敗しました（無視して続行）: {why}"));
        Map::new()
    })
}

#[derive(Clone, Debug)]
pub struct Config {
    pub place: Place,
    values: Map<String, J>,
    /// どの層で決まったか
    layers: Map<String, J>,
}

impl Config {
    fn apply(&mut self, data: &Map<String, J>, layer: &str) {
        for (k, v) in data {
            // 知らない鍵・注記・版(コードの事実)は使わない
            let Some(now) = self.values.get(k) else { continue };
            match fitted(now, v) {
                Some(v) => {
                    self.values.insert(k.clone(), v);
                    self.layers.insert(k.clone(), layer.into());
                }
                None => log::warn(LOG, &format!("設定 '{k}' の値を解釈できません（無視）: {}", py_str(v))),
            }
        }
    }

    /// 同梱の既定まで(「既定と同じか」を見るのに使う)
    pub fn base(place: &Place) -> Self {
        let mut cfg = Self { place: place.clone(), values: defaults(), layers: Map::new() };
        cfg.apply(&read_json_or_empty(&cfg.app_config_path()), LAYER_APP);
        cfg
    }

    pub fn load(place: &Place, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut cfg = Self::base(place);
        cfg.apply(&read_json_or_empty(&cfg.local_config_path()), LAYER_LOCAL);
        for (name, key) in [("PPL_PORT", "port"), ("PPL_AIM_PATH", "aim_ref_path"), ("PPL_PREFER_ACCESS", "prefer_access"),
                            ("PPL_MATERIAL_CSV", "material_csv_file"), ("PPL_MATERIAL_DB", "material_db_file")] {
            let Some(raw) = env(name).filter(|v| !v.is_empty()) else { continue };
            let v = if key == "prefer_access" { json!(["1", "true", "yes"].contains(&raw.to_lowercase().as_str())) } else { json!(raw) };
            cfg.apply(&Map::from_iter([(key.to_string(), v)]), LAYER_ENV);
        }
        cfg
    }

    // -------------------------------------------------------------- 値
    pub fn get(&self, key: &str) -> &J {
        self.values.get(key).unwrap_or(&J::Null)
    }
    pub fn set(&mut self, key: &str, value: J) {
        self.values.insert(key.into(), value);
    }
    pub fn text(&self, key: &str) -> &str {
        self.get(key).as_str().unwrap_or("")
    }
    pub fn flag(&self, key: &str) -> bool {
        truthy(self.get(key))
    }
    pub fn int(&self, key: &str) -> i64 {
        super::size_extra::py_int(&to_value(self.get(key))).unwrap_or(0)
    }
    /// 小数の設定。0 のときは `default`(`値 or 既定`)
    pub fn float(&self, key: &str, default: f64) -> f64 {
        py_float_of(self.get(key)).filter(|v| *v != 0.0).unwrap_or(default)
    }
    pub fn names(&self, key: &str) -> Vec<String> {
        self.get(key).as_array().into_iter().flatten().map(py_str).collect()
    }
    pub fn layer(&self, key: &str) -> &str {
        self.layers.get(key).and_then(J::as_str).unwrap_or(LAYER_DEFAULT)
    }
    pub fn app_name(&self) -> &str {
        self.text("app_name")
    }
    pub fn record_format(&self) -> Format {
        Format::from_setting(self.text("record_format"))
    }
    /// 積み高さの参考計算だけ巾を変えるとき
    pub fn quick_width(&self, width: f64) -> f64 {
        let map = self.get("quick_height_width_override");
        let found = map.get(Value::Float(width).py_str()).filter(|v| truthy(v)).and_then(py_float_of);
        found.unwrap_or(width)
    }

    // -------------------------------------------------------------- 場所
    fn or_bundled(&self, key: &str, name: &str) -> PathBuf {
        match self.text(key) {
            "" => self.bundled(name),
            typed => typed.into(),
        }
    }
    pub fn bundled(&self, name: &str) -> PathBuf {
        self.place.root.join("data").join(name)
    }
    pub fn size_master_path(&self) -> PathBuf {
        self.or_bundled("size_master_file", "size_master.json")
    }
    pub fn kataban_csv_path(&self) -> PathBuf {
        self.or_bundled("kataban_csv_file", "型番.csv")
    }
    pub fn label_stock_path(&self) -> PathBuf {
        self.or_bundled("label_stock_file", "label_stock.json")
    }
    pub fn fonts_dir(&self) -> PathBuf {
        self.place.root.join("assets").join("fonts")
    }
    pub fn runtime_dir(&self) -> PathBuf {
        self.place.local.join("runtime")
    }
    pub fn db_path(&self) -> PathBuf {
        self.runtime_dir().join("state.sqlite3")
    }
    pub fn export_dir(&self) -> PathBuf {
        match self.text("export_dir_path") {
            "" => self.place.local.join("work").join("export"),
            typed => typed.into(),
        }
    }
    pub fn app_config_path(&self) -> PathBuf {
        self.place.root.join("config").join("app.json")
    }
    pub fn local_config_dir(&self) -> PathBuf {
        self.place.local.join("config")
    }
    pub fn local_config_path(&self) -> PathBuf {
        self.local_config_dir().join("local.json")
    }
    pub fn places(&self) -> Places {
        Places {
            accdb_dir: self.text("aim_ref_path").into(), csv: self.text("material_csv_file").into(),
            db: self.text("material_db_file").into(), prefer_access: self.flag("prefer_access"),
        }
    }
    /// 参照先フォルダー + 梱包資材マスタ.accdb。末尾の区切りは落としてからつなぐ
    pub fn accdb_path(&self) -> String {
        let base = self.text("aim_ref_path").trim_end_matches(crate::pynum::is_space);
        if base.is_empty() {
            return String::new();
        }
        let cut = base.trim_end_matches(['\\', '/']);
        Path::new(if cut.is_empty() { base } else { cut }).join(ACCDB_NAME).display().to_string()
    }

    // -------------------------------------------------------------- この端末の上書き
    pub fn overrides(&self) -> Map<String, J> {
        own(read_json_or_empty(&self.local_config_path()))
    }
    /// **書く前に読むとき。** あるのに読めなければ理由(空と取り違えて保存すると、この端末の設定が全部消える)
    pub fn overrides_strict(&self) -> Result<Map<String, J>, String> {
        read_json(&self.local_config_path()).map(own)
    }

    /// この端末の上書きを書く。前の中身は `.bak` に1つ残す
    pub fn save_overrides(&self, values: &Map<String, J>) -> Result<PathBuf, String> {
        let path = self.local_config_path();
        let said = |e: std::io::Error| os_error(&e, &path);
        std::fs::create_dir_all(self.local_config_dir()).map_err(said)?;
        read_json(&path)?;
        if path.exists() {
            if let Err(e) = read_text(&path).and_then(|t| write_text(&with_suffix(&path, ".bak"), &t)) {
                log::warn(LOG, &format!("設定のバックアップに失敗しました（続行）: {}", os_error(&e, &path)));
            }
        }
        let mut all = Map::from_iter([("_comment".to_string(), json!([
            "この端末だけの設定。設定画面（/settings）が書き換える。",
            "同梱の既定は アプリ本体側の config/app.json にあり、こちらが優先される。",
            "このファイルを削除すると同梱の既定へ戻る。",
        ]))]);
        all.extend(values.clone());
        let tmp = with_suffix(&path, ".tmp");
        std::fs::write(&tmp, os_text(&(dumps_indent(&J::Object(all), 2) + "\n"))).map_err(said)?;
        std::fs::rename(&tmp, &path).map_err(said)?;
        Ok(path)
    }

    /// 上書きを外す(`.bak` へ)。無ければ false
    pub fn clear_overrides(&self) -> Result<bool, String> {
        let path = self.local_config_path();
        if !path.exists() {
            return Ok(false);
        }
        std::fs::rename(&path, with_suffix(&path, ".bak")).or_else(|_| std::fs::remove_file(&path)).map_err(|e| os_error(&e, &path))?;
        Ok(true)
    }

    pub fn line_name(&self) -> &str {
        strip(self.text("line_name"))
    }
}

/// 注記の鍵を除く
fn own(all: Map<String, J>) -> Map<String, J> {
    all.into_iter().filter(|(k, _)| !k.starts_with('_')).collect()
}
