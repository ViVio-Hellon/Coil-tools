//! 資材計算の配布設定(元: `coil_tool/distribution.py`)。1台で決めた置き場所などを、配った先の端末でそのまま使う。
//!
//! 起動のときは**その端末に無いものだけ**読む。担当者(人ごと)とパスワード(全ラインで1つ)は入れない

use serde_json::{json, Map, Value as J};

use super::config::Config;
use crate::log;
use crate::log_distribution::{swap_folder, SETTINGS_NAME};
use crate::pyjson::py_str;
use crate::pyos::{os_error, read_text, reason};
use crate::sqlite_toolkit::now_db_string;

const NAME: &str = "coil_tool.distribution";
const APPLIED: &str = "distribution_applied";

/// (設定の鍵, 画面の名前, 既定で入れるか)
pub const ITEMS: [(&str, &str, bool); 11] = [
    ("master_db_dir", "梱包資材マスタのフォルダ", true),
    ("lot_db_dir", "第1パス: 仕掛台帳のフォルダ", true),
    ("lot_db_dir_2", "第2パス: 仕掛台帳のフォルダ", true),
    ("lot_db2_file_hiki", "第2パスの名前: SIKAHIKI の代わり", true),
    ("lot_db2_file_odr", "第2パスの名前: SIKAODR の代わり", true),
    ("konpo_db_dir", "第1パス: 梱包課共有の仕掛フォルダ(LS4LOT)", true),
    ("konpo_db_file", "第1パス: LS4LOT の名前", true),
    ("lot_db2_file_ls4", "第2パスの名前: LS4LOT の代わり", true),
    ("auto_import_on_start", "起動時の自動取り込み", true),
    ("stock_lengths", "発注票の定尺", true),
    ("line", "ライン(端末ごとに違う)", false),
];
fn label(key: &str) -> &str {
    ITEMS.iter().find(|i| i.0 == key).map_or(key, |i| i.1)
}

fn show(v: &J) -> String {
    match v {
        J::Bool(b) => if *b { "する" } else { "しない" }.into(),
        J::Array(all) => all.iter().map(py_str).collect::<Vec<_>>().join(" / "),
        v => Some(py_str(v)).filter(|t| !t.is_empty()).unwrap_or_else(|| "(既定)".into()),
    }
}

/// 断り(failed なら 500、ほかは 400)
#[derive(Debug)]
pub struct No {
    pub failed: bool,
    pub message: String,
}
fn bad(message: impl Into<String>) -> No {
    No { failed: false, message: message.into() }
}
fn failed(message: impl Into<String>) -> No {
    No { failed: true, message: message.into() }
}

#[derive(Default)]
struct Bundle {
    settings: Map<String, J>,
    at: String,
    on: String,
}

pub struct Distribution<'a>(pub &'a Config);

impl Distribution<'_> {
    pub fn settings_file(&self) -> std::path::PathBuf {
        self.0.known.distribution.join(SETTINGS_NAME)
    }

    /// 置いてある配布設定。無い・読めない・形が違う・空なら None
    fn read(&self) -> Option<Bundle> {
        let path = self.settings_file();
        if !path.is_file() {
            return None;
        }
        let text = read_text(&path).map_err(|e| reason(&e));
        let data = text.and_then(|t| serde_json::from_str::<J>(t.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()));
        let data = data.inspect_err(|why| log::warn(NAME, &format!("配布設定を読めませんでした: {why}"))).ok()?;
        let raw = match &data["settings"] {
            _ if data["format"].as_f64() != Some(1.0) => None,
            J::Object(o) => Some(o.clone()),
            v if !crate::pena::truthy(v) => Some(Map::new()),
            _ => None,
        };
        let Some(raw) = raw else {
            log::warn(NAME, &format!("配布設定の形が違うため読みません: {}", path.display()));
            return None;
        };
        let settings: Map<_, _> = raw.into_iter().filter(|(k, _)| ITEMS.iter().any(|i| i.0 == k)).collect();
        let of = |k: &str| data.get(k).map_or(String::new(), py_str);
        (!settings.is_empty()).then(|| Bundle { settings, at: of("created_at"), on: of("created_on") })
    }

    pub fn summary(&self) -> J {
        let bundle = self.read();
        let own = self.0.own.load();
        let items: Vec<J> = ITEMS.iter().map(|(key, label, default)| json!({
            "key": key, "label": label, "default": default, "set": own.contains_key(*key), "value": own.get(*key).map_or(String::new(), show),
        })).collect();
        let exists = bundle.is_some();
        let b = bundle.unwrap_or_default();
        json!({
            "exists": exists, "path": self.0.known.distribution.display().to_string(), "items": items,
            "applied_at": own.get(APPLIED).and_then(|a| a.get("at")).cloned().unwrap_or(json!("")),
            "contents": b.settings.iter().map(|(k, v)| json!({"label": label(k), "value": show(v)})).collect::<Vec<_>>(),
            "created_at": b.at, "created_on": b.on,
        })
    }

    /// この端末のいまの設定を書き出す(前の中身は置き換える)。変えていない項目は入れない
    pub fn export(&self, items: &[String]) -> Result<String, No> {
        let unknown: Vec<&str> = items.iter().map(String::as_str).filter(|k| !ITEMS.iter().any(|i| i.0 == *k)).collect();
        if !unknown.is_empty() {
            return Err(bad(format!("知らない項目です: {}", unknown.join(", "))));
        }
        if items.is_empty() {
            return Err(bad("入れる項目を1つ以上選んでください。"));
        }
        let own = self.0.own.load();
        let (mut settings, mut defaults) = (Map::new(), vec![]);
        for (key, label, _) in ITEMS.iter().filter(|i| items.iter().any(|k| k == i.0)) {
            match own.get(*key) {
                Some(v) => {
                    settings.insert(key.to_string(), v.clone());
                }
                None => defaults.push(*label),
            }
        }
        let defaults = defaults.join("・");
        if settings.is_empty() {
            return Err(bad(format!("書き出せる設定がありません({defaults} はこの端末で変えていないため既定のままです)。")));
        }
        let (k, at) = (&self.0.known, now_db_string());
        swap_folder(&k.distribution, &settings, &at, &k.node, &readme(&settings, &at, &k.node), os_error)
            .map_err(|why| failed(format!("{} に書けませんでした: {why}", k.distribution.display())))?;
        self.mark();
        let names: Vec<&str> = settings.keys().map(|k| label(k)).collect();
        log::info(NAME, &format!("配布設定を書き出しました: {}", names.join(", ")));
        let rest = if defaults.is_empty() { String::new() }
                   else { format!(" 既定のままなので入れていないもの(配った先も既定で動きます): {defaults}。") };
        Ok(format!("配布設定を書き出しました({}項目)。ツールのフォルダの「{}」に入っています。ツールのフォルダごと配ってください\
                    (このフォルダも一緒に入ります)。{rest}", names.len(), k.distribution_shown))
    }

    pub fn remove(&self) -> Result<String, No> {
        let dir = &self.0.known.distribution;
        if dir.exists() {
            std::fs::remove_dir_all(dir).map_err(|e| failed(format!("消せませんでした: {}", os_error(&e, dir))))?;
        }
        log::info(NAME, "配布設定を消しました");
        Ok("配布設定を消しました。この端末の設定はそのままです。".into())
    }

    fn mark(&self) {
        self.0.own.save(&[(APPLIED, json!({"at": now_db_string()}))]);
    }

    /// (読んだもの, すでにあったので読まなかったもの)。読めない設定を「まだ無い」と取り違えて上書きしない
    fn apply(&self, bundle: &Bundle, overwrite: bool) -> Result<(Vec<&'static str>, Vec<&'static str>), No> {
        let own = self.0.own.load_strict().map_err(|why| {
            log::warn(NAME, &format!("この端末の設定を読めないので、配布設定を読みませんでした: {why}"));
            failed(format!("この端末の設定ファイルを読めないので、配布設定を読みませんでした: {why}"))
        })?;
        let named = |key: &str| ITEMS.iter().find(|i| i.0 == key).map_or("", |i| i.1);
        let (kept, take): (Vec<_>, Vec<_>) = bundle.settings.iter().partition(|(k, _)| own.contains_key(*k) && !overwrite);
        // まとめて1回で書く(半分だけ変わった端末を作らない)
        let values: Vec<(&str, J)> = take.iter().map(|(k, v)| (k.as_str(), (*v).clone())).collect();
        if !values.is_empty() {
            if !self.0.own.save(&values) {
                return Err(failed(format!("設定ファイルに書けません: {}", self.0.known.user_config.display())));
            }
            self.mark();
        }
        Ok((take.iter().map(|(k, _)| named(k)).collect(), kept.iter().map(|(k, _)| named(k)).collect()))
    }

    /// 起動のとき。読めなくても起動は止めない
    pub fn apply_on_start(&self) {
        let Some(bundle) = self.read() else { return };
        if let Ok((applied, kept)) = self.apply(&bundle, false) {
            if !applied.is_empty() {
                let kept = if kept.is_empty() { "なし".into() } else { kept.join(", ") };
                log::info(NAME, &format!("配布設定を読み込みました: {}(すでにあったので読まなかったもの: {kept})", applied.join(", ")));
                log::info("coil_tool.launcher", &format!("配布設定を読み込みました: {}", applied.join(", ")));
            }
        }
    }

    /// 画面から。すでにあるものも上書きする
    pub fn reapply(&self) -> Result<String, No> {
        let bundle = self.read().ok_or_else(|| bad("配布設定が置かれていません。"))?;
        let (applied, _) = self.apply(&bundle, true)?;
        Ok(format!("配布設定を読み込みました({}項目)", applied.len()))
    }
}

fn readme(settings: &Map<String, J>, at: &str, node: &str) -> String {
    let mut lines = vec!["コイル梱包資材計算 配布設定".to_string(), String::new(), format!("作成: {at}({node})"), String::new(),
                         "このフォルダに入っているもの".into()];
    lines.extend(settings.iter().map(|(k, v)| format!("  {}: {}", label(k), show(v))));
    lines.extend(["", "配った先で起きること", "  起動したときにこのフォルダを読み込みます。",
                  "  その端末にすでにある設定は、読み込みません(上書きしない)。",
                  "  揃えたいときは、設定画面の「配布設定」→「配布設定を読み込み直す」。", "",
                  "担当者は入っていません(人ごとに違うため)。配った先で選んでください。", ""].map(String::from));
    lines.join("\n")
}
