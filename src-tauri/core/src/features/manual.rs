//! 操作説明書(統1。元: `common/manual.py` と `templates/manual/`)。テンプレートは Python と同じファイルを使う

use std::fmt::Write;
use std::sync::LazyLock;

use coil_biz::pyos::read_text;
use minijinja::value::{Kwargs, Value as V};
use minijinja::{context, AutoEscape, Environment, Output, State};
use serde_json::{json, Value};

use super::{html_reply, redirect, static_url, Reply, Req};
use crate::config;

/// (名前, 見出し, 版の名前, 一言)
const MANUALS: [(&str, &str, &str, &str); 4] = [
    ("shell", "はじめに・統合画面", "app", "起動と終了・タブの切り替え・画面の色・ログ・版の見方。3つの機能に共通のこと"),
    ("details", "梱包明細", "details", "ロットを開いて重量を入れ、条番号を積んで明細表を出す。履歴からの作り直し・設定"),
    ("pena", "ペナラベル", "pena", "重量を反映して小ラベルを刷る・風袋計算・全サイズ・印刷の位置合わせ・設定"),
    ("material", "資材計算", "material", "ロットから資材の員数を出し、チェックリストに積んで発注票を作る・設定"),
];

pub fn is_path(path: &str) -> bool {
    path.strip_prefix("/manual/").is_some_and(|k| !k.contains('/'))
}

/// Jinja2(MarkupSafe)と同じ文字に置き換える
pub fn write_escaped(out: &mut Output, state: &State, value: &V) -> Result<(), minijinja::Error> {
    if value.is_safe() || state.auto_escape() == AutoEscape::None {
        return write!(out, "{value}").map_err(minijinja::Error::from);
    }
    for c in value.to_string().chars() {
        match c {
            '&' => out.write_str("&amp;")?,
            '<' => out.write_str("&lt;")?,
            '>' => out.write_str("&gt;")?,
            '"' => out.write_str("&#34;")?,
            '\'' => out.write_str("&#39;")?,
            c => out.write_char(c)?,
        }
    }
    Ok(())
}

/// `templates/` を読む。書き方の違いは2つだけ(minijinja の import は、いつも with context)
pub fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_loader(|name| {
        let path = config::app_root().join("templates").join(name);
        Ok(read_text(&path).ok().map(|t| t.replace(" with context", "")))
    });
    env.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback); // `images.get(名前)` など
    env.set_formatter(write_escaped);
    env.add_filter("striptags", |v: V| {
        static TAGS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)<!--.*?-->|<.*?>").unwrap());
        TAGS.replace_all(&v.to_string(), "").split_whitespace().collect::<Vec<_>>().join(" ")
    });
    env
}

pub fn page(req: &Req) -> Reply {
    static ENV: LazyLock<Environment<'static>> = LazyLock::new(environment);
    let key = req.path.trim_start_matches("/manual/");
    if !key.is_empty() && !MANUALS.iter().any(|m| m.0 == key) {
        return redirect("/manual/");
    }
    let versions = &req.facts["versions"];
    let list: Vec<Value> = MANUALS.iter().map(|(key, title, vkey, summary)| {
        json!({"key": key, "title": title, "version": versions[vkey].as_str().unwrap_or(""), "version_key": vkey, "summary": summary})
    }).collect();
    let item = list.iter().find(|m| m["key"] == key).cloned();
    let meta: Value = read_text(&config::app_root().join("static").join("manual").join("shots.json"))
        .ok().and_then(|t| serde_json::from_str(&t).ok()).filter(Value::is_object).unwrap_or(json!({}));
    // 写真を撮ったときの版と、いまの版の食い違い(この説明書の機能だけを比べる)
    let stale: Vec<Value> = item.iter().filter_map(|m| {
        let vkey = m["version_key"].as_str()?;
        let then = meta["versions"][vkey].as_str().filter(|t| !t.is_empty())?;
        (then != m["version"]).then(|| json!({"key": vkey, "then": then, "now": m["version"]}))
    }).collect();
    // 静的ファイルの URL は版と指紋が付く。要るのは CSS と、この冊の写真
    let statics = |name: &str| static_url(req, name);
    let mut urls = serde_json::Map::new();
    let photos = meta["images"].as_object().into_iter().flatten().map(|(n, _)| format!("manual/img/{n}.png"));
    for name in photos.chain(["css/manual.css".to_string()]) {
        urls.insert(name.clone(), json!(statics(&name)));
    }
    let url_for = V::from_function(move |to: String, args: Kwargs| -> Result<String, minijinja::Error> {
        let url = match to.as_str() {
            "static" => {
                let name: String = args.get("filename")?;
                urls.get(&name).and_then(Value::as_str).map_or(format!("/static/{name}"), str::to_string)
            }
            "shell.manual_index" => "/manual/".into(),
            "shell.manual_page" => format!("/manual/{}", args.get::<String>("key")?),
            other => return Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("知らない道: {other}"))),
        };
        args.assert_all_used()?;
        Ok(url)
    });
    let name = format!("manual/{}.html", if key.is_empty() { "index" } else { key });
    let body = ENV.get_template(&name).and_then(|t| t.render(context! {
        url_for, embed => req.arg("embed") == "1", display_name => req.fact("display_name"),
        app_version => versions["app"].as_str().unwrap_or(""), versions, manuals => list, manual => item,
        images => meta.get("images").cloned().unwrap_or(json!({})), taken => meta["taken"].as_str().unwrap_or(""), stale,
    }));
    match body {
        Ok(html) => html_reply(200, html),
        Err(e) => panic!("説明書を作れません: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 説明書のテンプレートを全部読める() {
        let env = environment();
        for name in ["index", "shell", "details", "pena", "material"] {
            if let Err(e) = env.get_template(&format!("manual/{name}.html")) {
                panic!("{name}: {e:#}");
            }
        }
    }
}
