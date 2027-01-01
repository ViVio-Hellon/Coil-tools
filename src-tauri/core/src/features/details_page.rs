//! 梱包明細の画面(明4。元: `app/routes/meisai.page`)。テンプレートは Python と同じ `meisai.html` を使う。
//!
//! 2枚目かどうかはここでは決められない(再読込と見分けがつかない)。名乗りは画面が開いたあとにさせる。

use std::sync::LazyLock;

use coil_biz::data_sync::{has_lot_data, stamps};
use coil_biz::local_db::Stop;
use coil_biz::strand::{JOUSU_MAX, STACK_LIMIT};
use coil_biz::{pyjson, work::SHEET_ROWS};
use minijinja::value::{Kwargs, Value as V};
use minijinja::{context, Environment};
use serde_json::Value;

use super::details_history::test_mode;
use super::details_work::{local, must, state, work};
use super::{details_import, html, html_reply, manual, static_of, Reply, Req};
use crate::config;

const BASE: &str = "/details";

/// Flask の `tojson`(並びは名前順・ASCII だけ・HTML の中に置ける形)
pub fn to_json(value: V) -> Result<V, minijinja::Error> {
    let value: Value = serde_json::to_value(value)
        .map_err(|e| minijinja::Error::new(minijinja::ErrorKind::BadSerialization, e.to_string()))?;
    let mut out = String::new();
    for c in pyjson::dumps_sorted(&value).chars() {
        match c {
            '<' | '>' | '&' | '\'' => out += &format!("\\u{:04x}", c as u32),
            '\u{20}'..='\u{7e}' => out.push(c),
            c => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out += &format!("\\u{u:04x}")),
        }
    }
    Ok(V::from_safe_string(out))
}

/// その機能のテンプレート(Python と同じもの)を読む
pub fn environment(module: &str) -> Environment<'static> {
    let mut env = Environment::new();
    let folder = config::app_root().join("modules").join(module).join("app/templates");
    env.set_loader(move |name| Ok(coil_biz::pyos::read_text(&folder.join(name)).ok()));
    env.set_formatter(manual::write_escaped);
    env.add_filter("tojson", to_json);
    env
}

pub fn page(req: &Req) -> Reply {
    static ENV: LazyLock<Environment<'static>> = LazyLock::new(|| environment("packing_details"));
    let conn = local(&req.facts);
    let known = &req.facts["details"];
    let fact = |k: &str| known[k].as_str().unwrap_or("").to_string();
    let read = |why: String| Stop::Read(why);
    let version = fact("version");
    let urls: Vec<(&str, String)> = ["css/meisai.css", "js/meisai.js"].into_iter()
        .map(|n| (n, static_of(BASE, "modules/packing_details/app/static", &version, n))).collect();
    let url_for = V::from_function(move |to: String, args: Kwargs| -> Result<String, minijinja::Error> {
        let name: String = args.get("filename")?;
        args.assert_all_used()?;
        urls.iter().find(|u| to == "details.static" && u.0 == name).map(|u| u.1.clone())
            .ok_or_else(|| minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("知らない道: {to} {name}")))
    });
    let now = must(state(&conn, &work()));
    let body = ENV.get_template("meisai.html").and_then(|t| t.render(context! {
        url_for, base => BASE, display_name => fact("display_name"), version,
        token => req.bridge.token(), alive_poll_ms => html::HEARTBEAT_MS, server_pid => std::process::id(), health_poll_ms => 15_000,
        jousu_max => JOUSU_MAX, stack_limit => STACK_LIMIT, sheet_rows => SHEET_ROWS, lot_no_length => super::details_work::LOT_NO_LENGTH,
        hoso_url => fact("hoso_url"), has_data => must(has_lot_data(&conn).map_err(read)),
        stamps => must(stamps(&conn, &details_import::sources(&req.facts), None).map_err(read)),
        state => now, test_mode => test_mode(req),
    }));
    html_reply(200, body.unwrap_or_else(|e| panic!("画面を作れません: {e:#}")))
}
