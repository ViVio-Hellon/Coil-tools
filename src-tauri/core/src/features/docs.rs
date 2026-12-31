//! 梱包明細の説明書・変更履歴(明1。元: `app/routes/settings.py` の `/docs`)

use coil_biz::markdown::{escape, render};
use coil_biz::pyos::read_text;

use super::{html_reply, Reply, Req};
use crate::config;

const CSS: &str = include_str!("docs.css");

pub fn is_path(path: &str) -> bool {
    path == "/details/docs" || path.strip_prefix("/details/docs/").is_some_and(|d| !d.is_empty() && !d.contains('/'))
}

pub fn page(req: &Req) -> Reply {
    let doc = req.path.strip_prefix("/details/docs/").unwrap_or("説明書");
    // 名前は一覧に載っているものだけ(受け取った文字で道を組み立てない)
    if !["説明書", "変更履歴"].contains(&doc) {
        return html_reply(404, format!("<h1>そのような文書はありません</h1><p>{}</p>", escape(doc)));
    }
    let path = ["modules", "packing_details", "docs"].iter().fold(config::app_root().to_path_buf(), |p, n| p.join(n))
        .join(format!("{doc}.md"));
    let Ok(text) = read_text(&path) else {
        return html_reply(404, format!("<h1>{doc}が見つかりません</h1><p>{}</p>", escape(&path.display().to_string())));
    };
    html_reply(200, format!("<!DOCTYPE html><html lang=\"ja\"><head><meta charset=\"utf-8\">\
        <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
        <title>{doc} — コイル梱包明細打ち出しシステム</title><style>{CSS}</style></head><body>{}</body></html>", render(&text)))
}
