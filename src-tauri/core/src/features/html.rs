//! どの画面(HTML)にも入れるもの(元: `app.py` の `_install_*`)。順番も同じ:
//! 窓の道具 → 画面の色 → エラーの知らせ → 別のタブの心拍(あとの2つは3機能の画面だけ)

use std::sync::LazyLock;

use coil_biz::markdown::escape;
use regex::Regex;

use super::{static_url, theme, Req};
use crate::router::Via;

/// 心拍の間隔(`common/idle_exit.HEARTBEAT_MS`)
pub const HEARTBEAT_MS: u32 = 20_000;

/// 小文字にした文字の中の位置(HTML の印は ASCII なので、位置は元と同じ)
fn find(html: &str, mark: &str, last: bool) -> Option<usize> {
    let low = html.to_ascii_lowercase();
    if last { low.rfind(mark) } else { low.find(mark) }
}

fn before_end(html: String, tag: &str) -> String {
    match find(&html, "</body>", true) {
        Some(at) => format!("{}{tag}{}", &html[..at], &html[at..]),
        None => html + tag,
    }
}

/// `<html>` に選んだ色を付ける(auto なら外す)
fn colored(html: String, theme: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<html\b[^>]*>").unwrap());
    static OLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\s+data-theme="[^"]*""#).unwrap());
    let Some(found) = TAG.find(&html) else { return html };
    let mut tag = OLD.replace_all(found.as_str(), "").into_owned();
    if theme != "auto" {
        tag.truncate(tag.len() - 1);
        tag += &format!(" data-theme=\"{theme}\">");
    }
    format!("{}{tag}{}", &html[..found.start()], &html[found.end()..])
}

pub fn dress(req: &Req, mut html: String) -> String {
    if req.arg("pane") == "1" {
        return html;
    }
    let is_page = find(&html, "<html", false).is_some();
    if req.via == Via::Window && is_page && !html.contains("js/desktop.js") {
        // 画面のスクリプトが `window.open` を呼ぶより先に差し替えるので、先頭に置く
        let tag = format!("<script src=\"{}\"></script>", static_url(req, "js/desktop.js"));
        html = match find(&html, "<head>", false) {
            Some(at) => format!("{}{tag}{}", &html[..at + 6], &html[at + 6..]),
            None => tag + &html,
        };
    }
    if is_page {
        html = colored(html, &theme::current(req));
        if !html.contains("js/theme.js") {
            html = before_end(html, &format!("<script src=\"{}\" defer></script>", static_url(req, "js/theme.js")));
        }
    }
    let Some(key) = ["details", "pena", "material"].into_iter().find(|k| req.path.trim_start_matches('/').split('/').next() == Some(k)) else {
        return html;
    };
    if !html.contains("js/error_report.js") {
        html = before_end(html, &format!("<script src=\"{}\" data-key=\"{key}\" data-token=\"{}\" defer></script>",
                                         static_url(req, "js/error_report.js"), escape(req.bridge.token())));
    }
    if !html.contains("js/tab_alive.js") {
        html = before_end(html, &format!("<script src=\"{}\" data-key=\"{key}\" data-alive-ms=\"{HEARTBEAT_MS}\" defer></script>",
                                         static_url(req, "js/tab_alive.js")));
    }
    html
}
