//! 作業の記録の画面(明2。元: `app/routes/records.py` と `meisai/work_record.py` の読む側)。読むだけ。
//! 記録を書くのは、明4・明5 まで Python(持ち主)

use std::path::Path;

use chrono::{Datelike, NaiveDate};
use serde_json::Value as J;

use crate::edit_history::{Edits, TABLE};
use crate::log;
use crate::markdown::escape;
use crate::pyjson::py_str;
use crate::pyos::os_error;
use crate::record_file::read_month;
use crate::sqlite_toolkit::Row;

const NAME: &str = "meisai.work_record";
const PREFIX: &str = "梱包明細記録";
pub const LIMIT: usize = 300;
const NONE: &str = "<span class=\"old\">(記録なし)</span>";

/// この PC の記録の新しいものから。今月と先月のファイルを読む
pub fn recent(folder: &Path, today: NaiveDate) -> Vec<J> {
    let first = today.with_day(1).unwrap_or(today);
    let mut out = Vec::new();
    for month in [first, first.pred_opt().unwrap_or(first)] {
        match read_month(folder, PREFIX, &month.format("%Y-%m").to_string()) {
            Ok(items) => out.extend(items.into_iter().rev()),
            Err(e) => log::warn(NAME, &format!("作業の記録を読めません: {} ({})", folder.display(), os_error(&e, folder))),
        }
    }
    out.truncate(LIMIT);
    out
}

fn truthy(v: &J) -> bool {
    match v {
        J::Null => false,
        J::Bool(b) => *b,
        J::Number(n) => n.as_f64() != Some(0.0),
        J::String(s) => !s.is_empty(),
        J::Array(a) => !a.is_empty(),
        J::Object(o) => !o.is_empty(),
    }
}
/// None は空
fn text(v: &J) -> String {
    if v.is_null() { String::new() } else { escape(&py_str(v)) }
}
fn join(v: &J, sep: &str) -> String {
    match v {
        J::Array(a) => escape(&a.iter().map(py_str).collect::<Vec<_>>().join(sep)),
        other => text(other),
    }
}

fn numbers(item: &J) -> String {
    if !item["no"].is_null() && item["no"] != "" {
        return format!("No{}", text(&item["no"]));
    }
    item["nos"].as_array().map_or(String::new(), |a| a.iter().map(|n| format!("No{}", text(n))).collect::<Vec<_>>().join("・"))
}

/// 中身(種類ごとに要るものだけ)
fn detail(item: &J) -> String {
    let mut parts = Vec::new();
    let mut add = |key: &str, line: &dyn Fn(&J) -> String| {
        if truthy(&item[key]) {
            parts.push(line(&item[key]));
        }
    };
    add("coils", &|v| format!("副番 {}", join(v, " ")));
    add("weights", &|v| format!("重量(丈ごと) {}", join(v, " / ")));
    add("historyId", &|v| format!("<span class=\"sub\">履歴ID {}</span>", text(v)));
    add("qa", &|v| format!("右上の文字 {}", text(v)));
    if let Some(n) = item.get("cancelled") {
        parts.push(format!("明細の履歴を「取り消し」にした紙 {}枚", text(n)));
    }
    if truthy(&item["slips"]) {
        parts.push(format!("紙 {}", join(&item["slips"], "・")));
    }
    if truthy(&item["what"]) {
        let value = text(&item["value"]);
        parts.push(format!("{}: {}", text(&item["what"]), if value.is_empty() { "(空)".into() } else { value }));
    }
    parts.join("<br>")
}

fn who(item: &J) -> String {
    let w = &item["who"];
    if !truthy(w) {
        return NONE.into();
    }
    let mut out = text(&w["pc"]);
    for (key, class) in [("line", "sub"), ("user", "sub"), ("mode", "test")] {
        if truthy(&w[key]) {
            out += &format!("<br><span class=\"{class}\">{}</span>", text(&w[key]));
        }
    }
    out
}

fn version(item: &J) -> String {
    let v = &item["version"];
    let parts: Vec<String> = [("app", "統合 "), ("details", "梱包明細 ")].iter().filter(|(k, _)| truthy(&v[*k]))
        .map(|(k, head)| format!("{head}{}", text(&v[*k]))).collect();
    if parts.is_empty() { NONE.into() } else { parts.join(" / ") }
}

/// 記録の札。`status` は「どこに控えを書いているか・書けていない理由」(書く人 = 持ち主が知っている)
fn records_card(items: &[J], status: &J) -> String {
    let st = |k: &str| text(&status[k]);
    let mut rows = String::new();
    for item in items {
        let kind = item.get("kind").map_or(String::new(), py_str);
        let class = match kind.as_str() {
            "出力" | "出力し直し" => "kind-out",
            "全クリア" => "kind-clear",
            _ => "",
        };
        rows += &format!(
            "<tr><td class=\"nowrap\">{}</td><td class=\"nowrap\"><span class=\"{class}\">{}</span></td><td class=\"nowrap\">{}</td>\
             <td>{}</td><td class=\"nowrap\">{}</td><td class=\"nowrap\">{}</td><td>{}</td></tr>",
            text(&item["at"]), escape(&kind), text(&item["lot"]), numbers(item), who(item), version(item), detail(item));
    }
    let files: Vec<String> = status["files"].as_array().into_iter().flatten().map(|n| format!("<code>{}</code>", text(n))).collect();
    let mut keep = format!(
        "<p class=\"hint\"><b>消えない控え</b>: 1 件ごとに月ごとのファイルへ足しています（消さない・書き換えない）。形式: <b>{}</b>（設定「記録ファイルの形式」）。\
         今月のファイル: {}。CSV は Excel でそのまま開けます（見るときは写しを開くか、読み取り専用で開いてください。\
         開いている間に書けなかった分は「追記待ち」に足し、閉じたあと次の記録で書き足します）。<br>この PC: <code>{}</code>",
        st("format_label"), files.join("・"), st("local"));
    if truthy(&status["local_problem"]) {
        keep += &format!("<br><span class=\"bad\">書けていません: {}</span>", st("local_problem"));
    }
    keep += &if truthy(&status["shared"]) {
        format!("<br>設定の保存先: <code>{}</code>", st("shared"))
    } else {
        "<br><span class=\"bad\">この PC の中にしかありません。</span>設定の「置き場所・取り込み」の「記録の保存先フォルダー」に\
         共有フォルダーを入れると、そこへも PC ごとに書きます（PC の入れ替えでも残るように）。".to_string()
    };
    if truthy(&status["shared_problem"]) {
        keep += &format!("<br><span class=\"bad\">設定の保存先に書けていません: {}</span>", st("shared_problem"));
    }
    let table = if rows.is_empty() {
        "<div class=\"empty\">まだ記録がありません（今月と先月の分を見ています）。</div>".to_string()
    } else {
        format!("<div class=\"scroll\"><table><thead><tr><th>時刻</th><th>種類</th><th>ロット</th><th>No</th><th>PC・ライン</th><th>版</th>\
                 <th>中身</th></tr></thead><tbody>{rows}</tbody></table></div>")
    };
    format!(
        "<h2>作業の記録（この PC）</h2><p class=\"hint\">出力・出力し直し・修正・全クリア・印刷画面・紙面を開いた、を<b>どの版で・どの PC（ライン）で</b>\
         したかを残しています（新しい順に {LIMIT} 件。今月と先月の分）。<br><b>印刷画面</b>は「印刷」を押して紙面を開いた記録で、\
         <b>刷った証拠にはなりません</b>（ブラウザは、刷ったか・やめたかを教えません）。<b>紙面を開いた</b>は紙面のタブを開いた（開き直した）記録です。\
         <b>テストモード</b>の札が付いた行は、実機の試験中の記録です。</p>{keep}</p>{table}")
}

fn edits_card(edits: &Edits) -> String {
    let of = |r: &Row, k: &str| match r.get(k) {
        crate::pynum::Value::Null => String::new(),
        v => escape(&v.py_str()),
    };
    let mut rows = String::new();
    for r in &edits.rows {
        let tag = |k: &str, class: &str| match of(r, k) {
            v if v.is_empty() => v,
            v => format!("<br><span class=\"{class}\">{v}</span>"),
        };
        let name = Some(of(r, "行の名前")).filter(|n| !n.is_empty()).unwrap_or_else(|| of(r, "行"));
        rows += &format!(
            "<tr><td class=\"nowrap\">{}</td><td class=\"nowrap\">{}{}{}</td><td>{}</td><td class=\"nowrap\">{}</td><td>{name}</td>\
             <td class=\"nowrap\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            of(r, "日時"), of(r, "PC"), tag("ライン", "sub"), tag("モード", "test"), of(r, "利用者"), of(r, "表"), of(r, "操作"),
            of(r, "列"), of(r, "前"), of(r, "後"));
    }
    let path = if edits.path.is_empty() { String::new() } else { format!("<br>梱包資材マスタ: <code>{}</code>", escape(&edits.path)) };
    let note = if edits.note.is_empty() { String::new() } else { format!("<p class=\"bad\">{}</p>", escape(&edits.note)) };
    let table = if rows.is_empty() {
        "<div class=\"empty\">まだ編集履歴がありません。</div>".to_string()
    } else {
        format!("<div class=\"scroll\"><table><thead><tr><th>日時</th><th>PC・ライン</th><th>利用者</th><th>表</th><th>行</th><th>操作</th>\
                 <th>列</th><th>前</th><th>後</th></tr></thead><tbody>{rows}</tbody></table></div>")
    };
    format!(
        "<h2>資材マスタの編集履歴（全ライン）</h2><p class=\"hint\">紙面の右上の文字・管理者パスワードを変えたときに、\
         <b>誰が（PC・ライン・ログインID）・いつ・何を何から何に</b>変えたかを、梱包資材マスタの中（表「{TABLE}」）に残しています（新しい順に {LIMIT} 件。\
         ペナラベルがマスタを直した行も同じ表に入ります）。管理者パスワードは変えたことだけを残し、値は残しません（前・後は「(伏せる)」）。\
         このツールの外（Access など）で直したものは残りません。{path}</p>{note}{table}")
}

pub fn page(items: &[J], status: &J, edits: &Edits, test_mode: bool) -> String {
    let badge = if test_mode {
        "<p><span class=\"test\">テストモード</span> この PC はいまテストモードです（試験が終わったら設定で切ってください）。</p>"
    } else {
        ""
    };
    format!(
        "<!DOCTYPE html><html lang=\"ja\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>作業の記録</title><style>{}</style></head><body><h1>作業の記録</h1>{badge}{}{}</body></html>",
        include_str!("report/records.css"), records_card(items, status), edits_card(edits))
}
