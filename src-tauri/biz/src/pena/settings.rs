//! 設定画面の項目・確かめ・保存(ペ4。元: `services/settings.py`)。項目の表は Python と同じ1つのファイル

use std::path::Path;
use std::sync::LazyLock;

use serde_json::{json, Map, Value as J};

use super::config::{layer_label, Config};
use super::{py_float_of, truthy};
use crate::pyjson::py_str;
use crate::pynum::{py_float, strip, trunc};

#[derive(Debug)]
pub struct Spec {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub group: String,
    pub help: String,
    pub placeholder: String,
    pub default_hint: String,
    pub restart: bool,
    pub required: bool,
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
    pub need_write: bool,
    pub must_contain: String,
    pub need_password: bool,
    pub choices: Vec<(String, String)>,
}

pub static SETTINGS: LazyLock<Vec<Spec>> = LazyLock::new(|| {
    let rows: Vec<J> = serde_json::from_str(include_str!("../../../../modules/packing_pena_label/app/services/settings_spec.json"))
        .expect("設定の項目の表");
    rows.iter().map(|r| {
        let t = |k: &str| r[k].as_str().unwrap_or("").to_string();
        let b = |k: &str| r[k] == true;
        Spec {
            key: t("key"), label: t("label"), kind: t("kind"), group: t("group"), help: t("help"), placeholder: t("placeholder"),
            default_hint: t("default_hint"), restart: b("restart"), required: b("required"), minimum: r["minimum"].as_i64(),
            maximum: r["maximum"].as_i64(), need_write: b("need_write"), must_contain: t("must_contain"), need_password: b("need_password"),
            choices: r["choices"].as_array().into_iter().flatten().map(|c| (py_str(&c[0]), py_str(&c[1]))).collect(),
        }
    }).collect()
});

/// 統合ツールが決めるので、この画面で扱わない項目
pub const INTEGRATED_OWNED: &str = "port";

pub fn spec(key: &str) -> Option<&'static Spec> {
    SETTINGS.iter().find(|s| s.key == key)
}
/// 画面に出す項目
pub fn shown() -> impl Iterator<Item = &'static Spec> {
    SETTINGS.iter().filter(|s| s.key != INTEGRATED_OWNED)
}

impl Spec {
    pub fn is_path(&self) -> bool {
        self.kind == "dir" || self.kind == "file"
    }
}

fn truthy_text(v: &J) -> bool {
    match v {
        J::String(s) => ["1", "true", "on", "yes"].contains(&strip(s).to_lowercase().as_str()),
        v => truthy(v),
    }
}

/// 送られた値のうち、**実際に変わる**合言葉の要る項目
pub fn changed_path_keys(values: &Map<String, J>, cfg: &Config) -> Vec<&'static Spec> {
    let text = |v: &J| if truthy(v) { strip(&py_str(v)).to_string() } else { String::new() };
    values.iter().filter_map(|(key, raw)| {
        let s = spec(key).filter(|s| s.is_path() || s.need_password)?;
        let now = cfg.get(key);
        let changed = if s.kind == "bool" { truthy_text(raw) != truthy(now) } else { text(raw) != text(now) };
        changed.then_some(s)
    }).collect()
}

// ------------------------------------------------------------------ 確かめ
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub ok: bool,
    pub level: &'static str,
    pub message: String,
}
fn said(ok: bool, level: &'static str, message: impl Into<String>) -> Check {
    Check { ok, level, message: message.into() }
}

fn writable(dir: &Path) -> bool {
    cfg!(windows) || std::fs::metadata(dir).is_ok_and(|m| !m.permissions().readonly())
}

pub fn check_path(spec: &Spec, value: &str, app_root: &Path) -> Check {
    let v = strip(value);
    if v.is_empty() {
        if spec.required {
            return said(false, "error", "必須です");
        }
        let hint = if spec.default_hint.is_empty() { "既定値" } else { &spec.default_hint };
        return said(true, "warn", format!("未設定（{hint}）"));
    }
    let path = Path::new(v);
    if !path.exists() {
        return said(false, "error", "見つかりません");
    }
    if spec.kind == "dir" {
        if !path.is_dir() {
            return said(false, "error", "フォルダーではありません");
        }
        if spec.need_write && crate::pyos::inside(app_root, path) {
            return said(false, "error", "ツールのフォルダの中です。外のフォルダーを指定してください(更新のたびに丸ごと上書きされ、書いたものが消えます)");
        }
        if !spec.must_contain.is_empty() && !path.join(&spec.must_contain).exists() {
            return said(false, "error", format!("このフォルダーに {} がありません", spec.must_contain));
        }
        if spec.need_write && !writable(path) {
            return said(false, "warn", "書込できません（読取のみ）");
        }
        return said(true, "ok", "フォルダーを確認しました");
    }
    if !path.is_file() {
        return said(false, "error", "ファイルではありません");
    }
    if !cfg!(windows) && std::fs::File::open(path).is_err() {
        return said(false, "error", "読取できません");
    }
    said(true, "ok", "ファイルを確認しました")
}

/// 欄の下に出す確かめ。CSV の欄は、名前が .csv で終わるかも見る
fn field_check(spec: &Spec, value: &str, app_root: &Path) -> Check {
    let r = check_path(spec, value, app_root);
    let v = strip(value).trim_matches('"');
    if matches!(spec.key.as_str(), "material_csv_file" | "kataban_csv_file") && !v.is_empty() && !v.to_lowercase().ends_with(".csv") {
        return said(r.ok, "warn", r.message + "（名前が .csv で終わっていません）");
    }
    r
}

/// 入力中の値をその場で確かめる(保存はしない)
pub fn check_input(cfg: &Config, key: &str, raw: &J) -> J {
    let Some(spec) = spec(key).filter(|s| s.is_path()) else {
        return json!({"ok": false, "level": "warn", "message": "確かめられる欄ではありません"});
    };
    let value = match coerce(spec, raw) {
        Ok(v) => py_str(&v),
        Err(why) => return json!({"ok": true, "level": "error", "message": format!("入力中の値: {why}"), "saved": false}),
    };
    let r = field_check(spec, &value, &cfg.place.app_root);
    if value == cfg.text(key) {
        return json!({"ok": true, "level": r.level, "saved": true, "message": format!("保存してある値: {}", r.message)});
    }
    if r.ok && r.level == "ok" {
        let what = if spec.kind == "file" { "ファイルがあります" } else { &r.message };
        return json!({"ok": true, "level": "ok", "saved": false,
                      "message": format!("入力中の値: {what}。まだ保存していません（「この欄を保存」を押すと使います）")});
    }
    json!({"ok": true, "level": r.level, "saved": false, "message": format!("入力中の値: {}（まだ保存していません）", r.message)})
}

/// 画面から来た値を設定の型へ。範囲の外・型違いは理由
pub fn coerce(spec: &Spec, raw: &J) -> Result<J, String> {
    const NOT_NUMBER: &str = "数値を入力してください";
    let typed = py_str(raw);
    let text = strip(&typed);
    let in_range = |v: f64| match (spec.minimum, spec.maximum) {
        (Some(min), _) if v < min as f64 => Err(format!("{min} 以上にしてください")),
        (_, Some(max)) if v > max as f64 => Err(format!("{max} 以下にしてください")),
        _ => Ok(()),
    };
    match spec.kind.as_str() {
        "bool" => Ok(json!(raw == true || ["1", "true", "on", "yes"].contains(&typed.to_lowercase().as_str()))),
        "float" => {
            let v = py_float(text).filter(|v| !v.is_nan()).ok_or(NOT_NUMBER)?;
            in_range(v)?;
            Ok(json!(v))
        }
        "int" => {
            let v = py_float(text).and_then(|v| trunc(v).ok()).ok_or(NOT_NUMBER)?;
            in_range(v)?;
            Ok(json!(v as i64))
        }
        "choice" => {
            let value = if truthy(raw) { text } else { "" };
            if spec.choices.iter().any(|c| c.0 == value) {
                return Ok(json!(value));
            }
            Err(format!("選べる値は {} です", spec.choices.iter().map(|c| c.1.as_str()).collect::<Vec<_>>().join("・")))
        }
        kind => {
            let mut s = if raw.is_null() { "" } else { text };
            // 末尾の区切りは落としておく(\\server\share\ のような入力)
            if kind == "dir" && s.chars().count() > 3 {
                let cut = s.trim_end_matches(['\\', '/']);
                s = if cut.is_empty() { s } else { cut };
            }
            if spec.required && s.is_empty() {
                return Err("必須です".into());
            }
            Ok(json!(s))
        }
    }
}

/// 保存の前の確かめ(項目 → 理由)。書く場所はツールのフォルダの外
pub fn validate_all(values: &Map<String, J>, app_root: &Path) -> Map<String, J> {
    values.iter().filter_map(|(key, raw)| {
        let why = match spec(key) {
            None => "不明な設定です".to_string(),
            Some(s) => match coerce(s, raw) {
                Err(why) => why,
                Ok(v) => {
                    let v = v.as_str().unwrap_or("");
                    if !(s.kind == "dir" && s.need_write && !v.is_empty() && crate::pyos::inside(app_root, Path::new(v))) {
                        return None;
                    }
                    "ツールのフォルダの中には書けません(更新のたびに丸ごと上書きされます)。外のフォルダーを指定してください".into()
                }
            },
        };
        Some((key.clone(), json!(why)))
    }).collect()
}

// ------------------------------------------------------------------ 画面
/// 設定画面の1項目
pub struct Item {
    pub spec: &'static Spec,
    pub value: J,
    pub layer: String,
    pub overridden: bool,
    /// 場所の欄だけ: 確かめと、実際に使う場所
    pub check: Option<(Check, String)>,
}

impl Item {
    pub fn layer_label(&self) -> &str {
        layer_label(&self.layer)
    }
}

pub fn describe(cfg: &Config) -> Vec<Item> {
    let own = cfg.overrides();
    shown().map(|spec| {
        let value = cfg.get(&spec.key).clone();
        let check = spec.is_path().then(|| (field_check(spec, &py_str(&value), &cfg.place.app_root), resolved(cfg, &spec.key)));
        Item { spec, value, layer: cfg.layer(&spec.key).into(), overridden: own.contains_key(&spec.key), check }
    }).collect()
}

fn resolved(cfg: &Config, key: &str) -> String {
    match key {
        "size_master_file" => cfg.size_master_path().display().to_string(),
        "material_csv_file" if cfg.text(key).is_empty() => "(未設定。CSV は読みません)".into(),
        "kataban_csv_file" => cfg.kataban_csv_path().display().to_string(),
        "aim_ref_path" => cfg.accdb_path(),
        "label_stock_file" => cfg.label_stock_path().display().to_string(),
        _ => cfg.text(key).into(),
    }
}

// ------------------------------------------------------------------ 保存
/// Python の `==`(1 と 1.0 は同じ)
fn same(a: &J, b: &J) -> bool {
    a == b || matches!((py_float_of(a), py_float_of(b)), (Some(x), Some(y)) if x == y && !a.is_string() && !b.is_string())
}

/// 確かめて、この端末の設定へ保存する。同梱の既定と同じ値は残さない
pub fn save(values: &Map<String, J>, cfg: &Config) -> Result<J, String> {
    let values: Map<String, J> = values.iter().filter(|(k, _)| *k != INTEGRATED_OWNED).map(|(k, v)| (k.clone(), v.clone())).collect();
    let errors = validate_all(&values, &cfg.place.app_root);
    if !errors.is_empty() {
        return Ok(json!({"ok": false, "level": "warn", "errors": errors, "message": "入力を確認してください"}));
    }
    let mut current = match cfg.overrides_strict() {
        Ok(c) => c,
        Err(why) => return Ok(json!({"ok": false, "level": "warn", "errors": {},
            "message": format!("この端末の設定ファイルを読めないので保存しませんでした。開いているものを閉じてから、もう一度保存してください({why})")})),
    };
    let base = Config::base(&cfg.place);
    let (mut changed, mut restart, mut warnings) = (vec![], vec![], vec![]);
    for (key, raw) in &values {
        let spec = spec(key).ok_or("不明な設定です")?;
        let new = coerce(spec, raw)?;
        let moved = if same(&new, base.get(key)) {
            current.shift_remove(key).is_some()
        } else {
            current.insert(key.clone(), new.clone());
            !same(&new, cfg.get(key))
        };
        if moved {
            changed.push(&spec.label);
            if spec.restart {
                restart.push(&spec.label);
            }
        }
    }
    let path = cfg.save_overrides(&current)?;
    // 場所が見えないことは、保存を止める理由にしない(共有が一時的に落ちていても設定はできる)
    for (key, raw) in &values {
        let Some(spec) = spec(key).filter(|s| s.is_path()) else { continue };
        let r = check_path(spec, &py_str(&coerce(spec, raw)?), &cfg.place.app_root);
        if !r.ok && r.level == "error" {
            warnings.push(format!("{}: {}", spec.label, r.message));
        }
    }
    let mut message = if changed.is_empty() { "変更はありません".into() } else { format!("保存しました（{} 項目）", changed.len()) };
    if !warnings.is_empty() {
        message += " ※到達できないパスがあります";
    }
    Ok(json!({"ok": true, "level": if warnings.is_empty() { "info" } else { "warn" }, "path": path.display().to_string(),
              "changed": changed, "restart": restart, "warnings": warnings, "message": message}))
}

/// この端末の上書きを消して、同梱の既定へ戻す
pub fn reset(cfg: &Config) -> Result<J, String> {
    let message = if cfg.clear_overrides()? { "同梱の既定へ戻しました。再起動すると反映されます。" } else { "この端末の上書きはありません" };
    Ok(json!({"ok": true, "level": "info", "message": message}))
}
