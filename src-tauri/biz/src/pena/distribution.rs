//! ペナラベルの配布設定(ペ4。元: `services/distribution.py`)。1台で決めた設定を書き出し、配った先は**無い項目だけ**読む。
//! 合言葉の確かめは呼ぶ側がする

use serde_json::{json, Map, Value as J};

use super::config::Config;
use super::settings::{coerce, shown, spec, INTEGRATED_OWNED, SETTINGS};
use super::truthy;
use crate::log;
use crate::log_distribution::{swap_folder, SETTINGS_NAME};
use crate::pyjson::py_str;
use crate::pyos::{os_error, write_text};
use crate::sqlite_toolkit::now_db_string;

const LOG: &str = "modules.packing_pena_label.app.services.distribution";
/// この端末が最後に読み込んだとき(画面に出すだけ)
const APPLIED_NAME: &str = "distribution_applied.json";
/// 既定では入れない項目と、その理由
const DEFAULT_OFF: [(&str, &str); 3] = [
    (INTEGRATED_OWNED, "使用ポートは端末で別のアプリと取り合うことがあるため"),
    ("line_name", "ライン名は PC ごとに違うため"),
    ("test_mode", "テストモードは試験する PC だけで入れるため"),
];

pub const NEED_PASSWORD: &str = "need_password";
const BAD_INPUT: &str = "bad_input";
const FAILED: &str = "failed";

fn label(key: &str) -> &str {
    spec(key).map_or(key, |s| &s.label)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub message: String,
    pub reason: &'static str,
    pub applied: Vec<String>,
    pub kept: Vec<String>,
    pub skipped: Vec<String>,
}

impl Outcome {
    pub fn no(message: impl Into<String>, reason: &'static str) -> Self {
        Self { message: message.into(), reason, ..Self::default() }
    }
    pub fn to_json(&self) -> J {
        json!({"ok": self.ok, "message": self.message, "reason": self.reason, "applied": self.applied, "kept": self.kept,
               "skipped": self.skipped})
    }
}

struct Bundle {
    settings: Map<String, J>,
    created_at: String,
    created_on: String,
}

/// 置いてある配布設定。無い・読めない・形が違うなら None
fn read(cfg: &Config) -> Option<Bundle> {
    let path = cfg.place.distribution.join(SETTINGS_NAME);
    if !path.is_file() {
        return None;
    }
    let read = std::fs::read_to_string(&path).map_err(|e| os_error(&e, &path));
    let data: J = match read.and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(why) => {
            log::warn(LOG, &format!("配布設定を読めませんでした: {why}"));
            return None;
        }
    };
    let format = data.get("format").and_then(super::py_float_of);
    if format != Some(1.0) || data["format"].is_string() {
        log::warn(LOG, &format!("配布設定の形が違うため読みません: {}", path.display()));
        return None;
    }
    let text = |k: &str| data.get(k).map_or(String::new(), py_str);
    // 知らない鍵は捨てる
    let settings: Map<String, J> = data["settings"].as_object()?.iter().filter(|(k, _)| spec(k).is_some())
        .map(|(k, v)| (k.clone(), v.clone())).collect();
    (!settings.is_empty()).then(|| Bundle { settings, created_at: text("created_at"), created_on: text("created_on") })
}

fn applied_at(cfg: &Config) -> String {
    let text = std::fs::read_to_string(cfg.local_config_dir().join(APPLIED_NAME)).unwrap_or_default();
    serde_json::from_str::<J>(&text).ok().and_then(|d| d.get("at").map(py_str)).unwrap_or_default()
}
fn mark_applied(cfg: &Config) {
    let path = cfg.local_config_dir().join(APPLIED_NAME);
    let text = crate::pyjson::dumps(&json!({"at": now_db_string()}));
    if let Err(e) = std::fs::create_dir_all(cfg.local_config_dir()).and_then(|()| write_text(&path, &text)) {
        log::warn(LOG, &format!("配布設定の読み込み日時を残せません: {}", os_error(&e, &path)));
    }
}

fn show(v: &J) -> String {
    match v {
        J::Bool(b) => if *b { "する" } else { "しない" }.into(),
        v => Some(py_str(v)).filter(|t| !t.is_empty()).unwrap_or_else(|| "（空欄）".into()),
    }
}

/// 設定画面に出す、配布設定のいま
pub fn summary(cfg: &Config) -> J {
    let bundle = read(cfg);
    let mut groups: Vec<(&str, Vec<J>)> = vec![];
    for s in shown() {
        if groups.last().map(|g| g.0) != Some(&s.group) {
            groups.push((&s.group, vec![]));
        }
        let why = DEFAULT_OFF.iter().find(|d| d.0 == s.key).map_or("", |d| d.1);
        groups.last_mut().expect("足した").1.push(json!({"key": s.key, "label": s.label, "default": why.is_empty(), "why": why}));
    }
    let mut local: Vec<String> = cfg.overrides().keys().cloned().collect();
    local.sort();
    let (exists, b) = (bundle.is_some(), bundle.unwrap_or(Bundle { settings: Map::new(), created_at: String::new(), created_on: String::new() }));
    json!({
        "exists": exists, "path": cfg.place.distribution.display().to_string(),
        "groups": groups.into_iter().map(|(g, items)| json!({"group": g, "items": items})).collect::<Vec<_>>(),
        "appliedAt": applied_at(cfg),
        "contents": b.settings.iter().map(|(k, v)| json!({"key": k, "label": label(k), "value": show(v)})).collect::<Vec<_>>(),
        "createdAt": b.created_at, "createdOn": b.created_on, "localKeys": local, "defaultOut": cfg.place.default_out,
    })
}

/// この端末のいまの設定を書き出す(前の中身は置き換える)。変えていない項目は入れない
pub fn export(cfg: &Config, allowed: bool, keys: &[String]) -> Outcome {
    if !allowed {
        return Outcome::no("配布設定を書き出すには合言葉が要ります。", NEED_PASSWORD);
    }
    let keys: Vec<&String> = keys.iter().filter(|k| *k != INTEGRATED_OWNED).collect();
    let unknown: Vec<&str> = keys.iter().filter(|k| spec(k).is_none()).map(|k| k.as_str()).collect();
    if !unknown.is_empty() {
        return Outcome::no(format!("知らない項目です: {}", unknown.join(", ")), BAD_INPUT);
    }
    if keys.is_empty() {
        return Outcome::no("入れる項目を 1 つ以上選んでください。", BAD_INPUT);
    }
    let current = match cfg.overrides_strict() {
        Ok(c) => c,
        Err(why) => return Outcome::no(format!("この端末の設定ファイルを読めないので書き出しませんでした: {why}"), FAILED),
    };
    let (mut settings, mut defaults) = (Map::new(), vec![]);
    for k in keys {
        match current.get(k) {
            Some(v) => {
                settings.insert(k.clone(), v.clone());
            }
            None => defaults.push(label(k)),
        }
    }
    if settings.is_empty() {
        return Outcome::no(format!("書き出せる設定がありません（{} はこの端末で変えていないため既定のままです）。", defaults.join("・")), BAD_INPUT);
    }
    let (dir, at) = (&cfg.place.distribution, now_db_string());
    let readme = readme(&settings, &at, &cfg.place.node);
    // メモ帳でも崩れないよう、行の終わりはいつも CRLF
    let readme = if cfg!(windows) { readme } else { readme.replace('\n', "\r\n") };
    if let Err(why) = swap_folder(dir, &settings, &at, &cfg.place.node, &readme, os_error) {
        return Outcome::no(format!("{} に書けませんでした: {why}", dir.display()), FAILED);
    }
    mark_applied(cfg);
    let names: Vec<String> = settings.keys().map(|k| label(k).to_string()).collect();
    let mut message = format!("配布設定を書き出しました（{} 項目）。アプリのフォルダーの「{}」に入っています。アプリのフォルダーごと配ってください。",
                              names.len(), cfg.place.distribution_shown);
    if !defaults.is_empty() {
        let more = if defaults.len() > 3 { format!(" ほか {} 項目", defaults.len() - 3) } else { String::new() };
        defaults.truncate(3);
        message += &format!("\n既定のままなので入れていないもの（配った先も既定で動きます）: {}{more}。", defaults.join("・"));
    }
    log::info(LOG, &format!("配布設定を書き出しました: {}", names.join(", ")));
    Outcome { ok: true, message, applied: names, ..Outcome::default() }
}

fn readme(settings: &Map<String, J>, at: &str, node: &str) -> String {
    let items: String = settings.iter().map(|(k, v)| format!("  {}: {}\n", label(k), show(v))).collect();
    format!("梱包ペナ ラベル・風袋計算 配布設定\n\n作成: {at}（{node}）\n\nこのフォルダーに入っているもの\n{items}\n\
             配った先で起きること\n  起動したときにこのフォルダーを読み込みます。\n  その端末にすでにある設定は、読み込みません（上書きしない）。\n\
             \u{20} 揃えたいときは、設定画面の「配布設定」→「配布設定を読み込み直す」。\n\n\
             このフォルダーを消すと\n  配った先はこれ以上読み込みません。すでに読み込んだ端末の設定はそのままです。\n")
}

pub fn remove(cfg: &Config, allowed: bool) -> Outcome {
    if !allowed {
        return Outcome::no("配布設定を消すには合言葉が要ります。", NEED_PASSWORD);
    }
    let dir = &cfg.place.distribution;
    if let Err(e) = if dir.exists() { std::fs::remove_dir_all(dir) } else { Ok(()) } {
        return Outcome::no(format!("消せませんでした: {}", os_error(&e, dir)), FAILED);
    }
    log::info(LOG, "配布設定を消しました");
    Outcome { ok: true, message: "配布設定を消しました。この端末の設定はそのままです。".into(), ..Outcome::default() }
}

fn apply(cfg: &Config, bundle: &Bundle, overwrite: bool) -> Result<Outcome, String> {
    let mut out = Outcome { ok: true, ..Outcome::default() };
    let mut current = cfg.overrides_strict()?;
    let mut changed = false;
    for (key, value) in &bundle.settings {
        let Some(spec) = SETTINGS.iter().find(|s| s.key == *key) else { continue };
        if current.contains_key(key) && !overwrite {
            out.kept.push(spec.label.clone());
            continue;
        }
        match coerce(spec, value) {
            Err(why) => {
                // 値が壊れている。その項目だけ読まない
                log::warn(LOG, &format!("配布設定の {} を読みません: {why}", spec.label));
                out.skipped.push(spec.label.clone());
            }
            Ok(v) => {
                if current.get(key) != Some(&v) {
                    current.insert(key.clone(), v);
                    changed = true;
                }
                out.applied.push(spec.label.clone());
            }
        }
    }
    if changed {
        cfg.save_overrides(&current)?;
    }
    if !out.applied.is_empty() {
        mark_applied(cfg);
    }
    Ok(out)
}

/// 起動のとき。この端末に無いものだけ読む
pub fn apply_on_start(cfg: &Config) -> Outcome {
    let Some(bundle) = read(cfg) else { return Outcome { ok: true, ..Outcome::default() } };
    match apply(cfg, &bundle, false) {
        Ok(mut out) => {
            if !out.applied.is_empty() {
                out.message = "配布設定を読み込みました".into();
            }
            out
        }
        Err(why) => {
            log::warn(LOG, &format!("配布設定を読み込めませんでした: {why}"));
            Outcome::no(format!("配布設定を読み込めませんでした: {why}"), FAILED)
        }
    }
}

/// 設定画面から。すでにあるものも上書きする
pub fn reapply(cfg: &Config, allowed: bool) -> Outcome {
    if !allowed {
        return Outcome::no("配布設定を読み込み直すには合言葉が要ります。", NEED_PASSWORD);
    }
    let Some(bundle) = read(cfg) else { return Outcome::no("配布設定が置かれていません。", BAD_INPUT) };
    apply(cfg, &bundle, true).map_or_else(|why| Outcome::no(format!("読み込めませんでした: {why}"), FAILED), |mut out| {
        out.message = format!("配布設定を読み込みました（{} 項目）", out.applied.len());
        if !out.skipped.is_empty() {
            out.message += &format!("。値が正しくないため読まなかったもの: {}", out.skipped.join("・"));
        }
        out
    })
}

/// 画面へ返す形
pub fn reply(cfg: &Config, out: &Outcome) -> J {
    let mut v = out.to_json();
    v["level"] = json!(if out.ok { "info" } else { "warn" });
    if out.reason == NEED_PASSWORD {
        v["needPassword"] = json!(true);
    }
    v["distribution"] = summary(cfg);
    v
}
/// 入れる項目(文字でなければ文字に)。並びでなければ空
pub fn keys_of(v: Option<&J>) -> Vec<String> {
    v.filter(|v| truthy(v)).and_then(J::as_array).into_iter().flatten().map(py_str).collect()
}
