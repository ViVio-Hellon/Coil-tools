//! 設定の「手本を出す」(ペ4。元: `services/csv_sample.py`)。欄に入れた場所へ、見出しと例の CSV を書く。**あるファイルは上書きしない**

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Value as J};

use super::config::Config;
use super::form::or_empty;
use super::material_repo::csv_text;
use crate::pynum::strip;
use crate::pyos::os_error;
use crate::source_copy::{abspath, with_suffix};

/// 欄 → (呼び名, 同梱の CSV, 読む順の説明)
fn sample(key: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match key {
        "material_csv_file" => Some(("資材マスタ CSV", "資材重量.csv", "梱包資材マスタ（SQLite）→ 旧 Access（「旧 Access も試す」がオンのとき）→ この CSV")),
        "kataban_csv_file" => Some(("型番マスタ CSV", "型番.csv", "梱包資材マスタ（SQLite）の表「型番」→ この CSV")),
        _ => None,
    }
}

/// 手本を出せる欄なら、読む順の説明
pub fn order_of(key: &str) -> Option<&'static str> {
    sample(key).map(|s| s.2)
}

/// 前後の空白と、「パスのコピー」で付く " を取る
fn clean(raw: &str) -> &str {
    let v = strip(raw);
    match v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) => strip(inner),
        None => v,
    }
}

pub fn write_sample(cfg: &Config, key: &str, raw: Option<&J>) -> J {
    let no = |message: String| json!({"ok": false, "level": "warn", "message": message});
    let Some((label, bundled, order)) = sample(key) else { return no("手本を出せる欄ではありません".into()) };
    let typed = or_empty(raw);
    let typed = clean(&typed);
    if typed.is_empty() {
        return no(format!("{label} の欄に、手本を出す先のパスを入れてください"));
    }
    let mut path = PathBuf::from(typed);
    let mut added = false;
    if path.is_dir() {
        path = path.join(bundled);
    } else if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv")) {
        path = with_suffix(&path, ".csv");
        added = true;
    }
    let shown = path.display().to_string();
    let full = abspath(&path);
    let folder = full.parent().unwrap_or(Path::new(""));
    if !folder.is_dir() {
        return no(format!("出す先のフォルダーがありません: {}", folder.display()));
    }
    let refused = |level: &str, message: String| json!({"ok": false, "level": level, "path": shown, "message": message});
    if path.exists() {
        return refused("warn", format!("すでにファイルがあります。上書きしません: {shown}\n（手本が要るときは、別の名前を入れてから押してください）"));
    }
    let failed = |why: String| refused("error", format!("手本を書けませんでした: {shown}（{why}）"));
    let text = match csv_text(&cfg.bundled(bundled)) {
        Ok(t) => t,
        Err(why) => return failed(why),
    };
    let lines: Vec<&str> = text.lines().collect();
    let made = std::fs::File::options().write(true).create_new(true).open(&path)
        .and_then(|mut f| f.write_all(format!("\u{feff}{}\r\n", lines.join("\r\n")).as_bytes()));
    match made {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return refused("warn", format!("すでにファイルがあります。上書きしません: {shown}")),
        Err(e) => return failed(os_error(&e, &path)),
        Ok(()) => {}
    }
    let rows = lines.iter().filter(|l| !strip(l).is_empty()).count().saturating_sub(1);
    let note = if added { "名前に .csv が無かったので付けました（欄も .csv の名前にしました）。\n" } else { "" };
    json!({"ok": true, "level": "info", "path": shown, "rows": rows, "addedExt": added, "message": format!(
        "{label} の手本を出しました（見出しと例 {rows} 行）: {shown}\n{note}次に「この欄を保存」を押すと、このファイルを読みます（押すまでは前の設定のまま）。\
         中身は Excel で開いて直してください。読む順: {order}。")})
}
