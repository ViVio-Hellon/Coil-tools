//! 画面の色(統1。元: `app.py` の `/api/theme`)

use std::path::Path;

use coil_biz::{local_settings, log};
use serde_json::{json, Value};

use super::{json_reply, refuse, shell, text_of, Reply, Req};

const CHOICES: [(&str, &str); 3] = [("auto", "自動(ブラウザの外観に合わせる)"), ("light", "ライト"), ("dark", "ダーク")];

/// いまの色(auto / light / dark)
pub fn current(req: &Req) -> String {
    local_settings::theme(&local_settings::load(Path::new(req.fact("settings")))).to_string()
}

/// 業務データではないので、合言葉は要らない
pub fn state(req: &Req) -> Reply {
    json_reply(200, &json!({"ok": true, "theme": current(req), "choices": CHOICES.map(|c| c.0)}))
}

pub fn save(req: &Req) -> Reply {
    if !req.token_ok() {
        return refuse(403, "bad_token", "この画面を開き直してください");
    }
    let value = text_of(&req.json(), "theme", "");
    let Some((_, label)) = CHOICES.iter().find(|(k, _)| *k == value) else {
        return refuse(400, "bad_input", "自動・ライト・ダークのどれかです");
    };
    // 同じファイルにログの設定も入るので、書くのはその持ち主
    let keep = if value == "auto" { Value::Null } else { json!(value) };
    let why = if shell::here(&req.facts) {
        local_settings::save(Path::new(req.fact("settings")), local_settings::KEY_THEME, keep).err()
    } else {
        match req.bridge.ask_owner("save_setting", &json!({"key": "theme", "value": keep})) {
            Ok(v) => v["error"].as_str().map(str::to_string),
            Err(e) => Some(e),
        }
    };
    if let Some(why) = why {
        return json_reply(500, &json!({"ok": false, "message": format!("設定を書けませんでした: {why}")}));
    }
    log::info(super::APP, &format!("画面の色を変えました: {label}"));
    json_reply(200, &json!({"ok": true, "theme": value}))
}
