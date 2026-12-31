//! 梱包明細の設定(明5。元: `app/routes/settings.py`)。この PC の設定に書くのはここだけ。
//!
//! 右上の文字・作業の記録を使うほかの道も、ここを通す(明5 を Python に戻したときは、持ち主に頼む)

use std::path::Path;
use std::sync::{mpsc, Arc, Weak};
use std::time::Duration;

use coil_biz::admin_password::{self, MIN_LENGTH};
use coil_biz::data_sync::{second_missing_columns, stamps, Found};
use coil_biz::details::{Details, No, NEED_PASSWORD, SHARED};
use coil_biz::distribution::{self, file_name_problem, Distribution};
use coil_biz::log;
use coil_biz::pyjson::py_str;
use coil_biz::pynum::strip;
use coil_biz::pyos::{inside, os_error, resolve_dir, tidy};
use coil_biz::qa_mark;
use coil_biz::record_file::Format;
use coil_biz::shared_settings::{Snapshot, FILE_NAME, MASTER_TABLE};
use coil_biz::source_db::find_named;
use serde_json::{json, Map, Value};

use super::details_import::{sources, truthy};
use super::details_work::{local, one_at_a_time};
use super::{json_reply, ours, refuse, text_of, Reply, Req};
use crate::bridge::Bridge;
use crate::config;

const NAME: &str = "meisai.app.routes.settings";
const ROOT: &str = "/details/api/settings";
/// 取り込み元が届くかを確かめるのを待つ上限。画面は先に出してある
const REACH_WAIT: Duration = Duration::from_secs(5);
const LINE_NAME_MAX: usize = 40;
const UNWRITTEN: &str = "設定ファイルに書けませんでした。";
const INSIDE_APP: &str = "ツールのフォルダの中には書けません(更新のたびに丸ごと上書きされ、書いたものが消えます)。ツールのフォルダの外を指定してください";
/// 第2パスで、表ごとのファイル名の設定の鍵
const SECOND_FILES: [(&str, &str); 4] = [("仕掛ロット", "lot_db2_file_lot"), ("仕掛引当", "lot_db2_file_hiki"),
                                         ("仕掛受注", "lot_db2_file_odr"), ("仕掛当工程", "lot_db2_file_ls4")];

/// 断るときは Err
type Said = Result<Value, Reply>;

fn no(status: u16, code: &str, message: impl AsRef<str>, field: &str) -> Reply {
    if field.is_empty() {
        return refuse(status, code, message.as_ref());
    }
    json_reply(status, &json!({"error": {"code": code, "message": message.as_ref(), "field": field}}))
}
fn ok(message: &str, more: impl IntoIterator<Item = Value>) -> Value {
    merge([json!({"ok": true, "message": message})].into_iter().chain(more))
}
fn merge(parts: impl IntoIterator<Item = Value>) -> Value {
    let mut out = Map::new();
    parts.into_iter().for_each(|p| if let Value::Object(o) = p { out.extend(o) });
    out.into()
}

// ------------------------------------------------------------------ ほかの道からも使う
pub fn details(bridge: &Arc<Bridge>, facts: &Value) -> Details {
    let known = &facts["details"];
    let of = |k: &str| known[k].as_str().unwrap_or("").to_string();
    let owner = Arc::downgrade(bridge);
    Details {
        shared_default: of("shared_dir").into(), master_db: of("master_db"), pc: of("pc"), login: of("login"), version: of("version"),
        app_version: facts["versions"]["app"].as_str().unwrap_or("").into(), records: of("records").into(),
        is_default_password: Box::new(move |given| {
            let said = owner.upgrade().map(|b| b.ask_owner("details.default_password", &json!({"password": given})));
            matches!(said, Some(Ok(v)) if v["ok"] == true)
        }),
        ..Details::new(of("user_config").into(), config::app_root().into())
    }
}
fn mine(req: &Req) -> Details {
    details(req.bridge, &req.facts)
}
/// いま刷る右上の文字と、画面に出す断り書き
pub fn qa_mark(req: &Req) -> (String, String) {
    if ours(&req.facts, "明5") {
        let snap = mine(req).shared();
        return (qa_mark::value_of(&snap), qa_mark::notice(&snap));
    }
    let said = req.bridge.ask_owner("details.qa", &json!({})).unwrap_or_else(|e| panic!("右上の文字を読めません: {e}"));
    let of = |k: &str| said[k].as_str().unwrap_or("").to_string();
    (of("qa"), of("notice"))
}
/// 作業の記録を1件足す
pub fn record(req: &Req, kind: &str, payload: &Value) {
    if ours(&req.facts, "明5") {
        mine(req).record(kind, payload);
    } else {
        let _ = req.bridge.ask_owner("details.record", &json!({"kind": kind, "payload": payload}));
    }
}
pub fn record_status(req: &Req) -> Value {
    if ours(&req.facts, "明5") {
        return mine(req).record_status();
    }
    req.bridge.ask_owner("details.record_status", &json!({})).unwrap_or(Value::Null)
}

fn distribution(facts: &Value) -> Distribution {
    let of = |k: &str| facts["details"][k].as_str().unwrap_or("").to_string();
    Distribution { dir: of("distribution").into(), shown: of("distribution_shown"), display_name: of("display_name"), node: of("node") }
}

/// 起動のとき、配布設定を読む。**終わったことは必ず知らせる**(Python が待っている)
pub fn boot(bridge: &Weak<Bridge>) {
    let bridge = bridge.clone();
    std::thread::spawn(move || {
        let Some(bridge) = bridge.upgrade() else { return };
        let facts = bridge.facts().unwrap_or_default();
        let work = std::panic::AssertUnwindSafe(|| distribution(&facts).apply_on_start(&details(&bridge, &facts)));
        if std::panic::catch_unwind(work).is_err() {
            log::warn("meisai.launcher", "配布設定を読み込めませんでした: 思わぬ失敗");
        }
        let _ = bridge.ask_owner("done", &json!({"what": "details.distribution"}));
    });
}

// ------------------------------------------------------------------ 画面の口
type Act = fn(&Req, &Details, &Map<String, Value>) -> Said;
static POSTS: [(&str, Act); 13] = [
    ("", write), ("/qa-mark", set_qa), ("/admin-password", set_password), ("/shared-dir", set_shared_dir), ("/lot2", write_second),
    ("/distribution/export", |r, d, b| distribute(r, d, b, "export")), ("/distribution/remove", |r, d, b| distribute(r, d, b, "remove")),
    ("/distribution/reapply", |r, d, b| distribute(r, d, b, "reapply")), ("/record-dir", set_record_dir), ("/line-name", set_line_name),
    ("/record-format", set_record_format), ("/test-mode", set_test_mode), ("/auto-import", set_auto_import),
];
fn tail<'a>(req: &'a Req) -> &'a str {
    &req.path[ROOT.len()..]
}
pub fn known(req: &Req) -> bool {
    if req.post { POSTS.iter().any(|p| p.0 == tail(req)) } else { ["", "/share", "/lot2"].contains(&tail(req)) }
}

pub fn get(req: &Req) -> Reply {
    let d = mine(req);
    json_reply(200, &match tail(req) {
        "/share" => share_state(req, &d),
        "/lot2" => second_state(req),
        _ => local_state(req, &d),
    })
}
pub fn post(req: &Req) -> Reply {
    let _turn = one_at_a_time();
    let (_, act) = POSTS.iter().find(|p| p.0 == tail(req)).expect("設定の口");
    act(req, &mine(req), &req.json()).map_or_else(|no| no, |body| json_reply(200, &body))
}

// ------------------------------------------------------------------ いまの状態
/// この端末の設定と、取り込んである台帳の鮮度。**共有・取り込み元を見に行かない**(すぐ返す)
fn local_state(req: &Req, d: &Details) -> Value {
    let (own, src, known) = (d.own.load(), sources(&req.facts), &req.facts["details"]);
    let raw = |k: &str| own.get(k).cloned().unwrap_or_else(|| json!(""));
    let or_empty = |k: &str| own.get(k).filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(""));
    let first = |k: &str| known[k].as_array().into_iter().flatten().map(|p| p[0].clone()).collect::<Vec<_>>();
    let plain = |k: &str| json!(tidy(Path::new(known[k].as_str().unwrap_or(""))));
    let names: Map<String, Value> = src.files().map(|(t, n)| (t.into(), json!(n))).collect();
    let owner = places(req);
    merge([json!({
        "lot_db_dir": src.lot_dir, "lot_db_dir_setting": raw("lot_db_dir"), "lot_db_dir_default": plain("lot_dir"),
        "konpo_db_dir": src.konpo_dir, "konpo_db_dir_setting": raw("konpo_db_dir"), "konpo_db_dir_default": plain("konpo_dir"),
        "auto_import": auto_import(d),
        "export_dir": owner["export_dir"], "export_dir_setting": or_empty("export_dir"), "export_dir_default": known["export_dir"],
        "db_path": known["db"], "log_dir": owner["log_dir"],
        "lot_files": src.lot.iter().map(|f| &f.1).collect::<Vec<_>>(), "konpo_files": src.konpo.iter().map(|f| &f.1).collect::<Vec<_>>(),
        "lot_tables": first("lot_files"), "konpo_tables": first("konpo_files"), "files": names,
        "lot_db_dir2": src.second_dir.clone().unwrap_or_default(), "lot_db_dir2_setting": or_empty("lot_db_dir_2"),
        "lot_files2": SECOND_FILES.iter().map(|(t, k)| json!({"table": t, "first": names[*t], "name": or_empty(k)})).collect::<Vec<_>>(),
        "konpo_file_setting": or_empty("konpo_db_file"), "konpo_file_default": known["konpo_files"][0][1],
        "stamps": fresh(req, None),
        "master_db_name": known["master_db"], "history_db_name": known["history_db"],
        "history_dir": d.history_dir(), "history_setting": or_empty("history_dir"),
        "json_dir": d.json_dir(), "json_setting": or_empty("shared_json_dir"),
        "distribution": distribution(&req.facts).summary(d),
    }), share_places(d), storage(req, d, &owner), record_state(d)])
}
fn share_places(d: &Details) -> Value {
    let setting = d.get("shared_dir");
    json!({"qa_mark_default": qa_mark::DEFAULT, "qa_mark_max": qa_mark::MAX_LEN, "admin_min_length": MIN_LENGTH,
           "share_default": tidy(&d.shared_default), "share_setting": if truthy(&setting) { setting } else { json!("") },
           "share_dir": d.shared_dir(), "share_file": FILE_NAME})
}
/// 場所のうち、持ち主が Python のもの(CSV の書き出し先・ログ)
fn places(req: &Req) -> Value {
    req.bridge.ask_owner("details.places", &json!({})).unwrap_or_else(|e| panic!("置き場所を確かめられません: {e}"))
}
fn auto_import(d: &Details) -> bool {
    let set = d.get("auto_import_on_start");
    set.is_null() || truthy(&set)
}
fn fresh(req: &Req, found: Option<&Found>) -> Vec<Value> {
    stamps(&local(&req.facts), &sources(&req.facts), found).unwrap_or_else(|why| panic!("手元のDBを使えません: {why}"))
}

/// 作業の記録の設定と、控えをどこに書いているか
fn record_state(d: &Details) -> Value {
    let st = d.record_status();
    let problems: Vec<&str> = [&st["local_problem"], &st["shared_problem"]].iter().filter_map(|p| p.as_str()).filter(|p| !p.is_empty()).collect();
    json!({
        "record_dir_setting": st["shared_setting"], "record_dir": st["shared"], "records_local": st["local"], "record_problem": problems.join(" / "),
        "line_name": d.text("line_name"), "line_name_max": LINE_NAME_MAX, "test_mode": d.test_mode(),
        "record_format": st["format"], "record_format_label": st["format_label"], "record_files": st["files"],
        "record_format_choices": ([Format::Csv, Format::Jsonl, Format::Both].map(|f| [f.value(), f.label()])),
    })
}

/// 設定・データの保存先。**この PC に残るもの**と**複数の PC で共有するもの**を分けて出す
fn storage(req: &Req, d: &Details, owner: &Value) -> Value {
    let (known, src) = (&req.facts["details"], sources(&req.facts));
    let of = |k: &str| known[k].as_str().unwrap_or("").to_string();
    let row = |name: &str, path: String, holds: &str, note: &str| json!({"name": name, "path": path, "holds": holds, "note": note});
    let at = |p: &Path| p.display().to_string();
    let list = |files: &[(String, String)]| format!("取り込み元（{}）", files.iter().map(|f| f.1.as_str()).collect::<Vec<_>>().join(" / "));
    let read_only = "読むだけ（このツールは書き換えません）";
    let user_config = of("user_config");
    let made = if Path::new(&user_config).exists() { "" } else { "まだありません（設定を保存すると作ります）" };
    let mut shared = vec![
        row("紙面の右上の文字", at(&d.shared_dir().join(&d.master_db)), "表「梱包明細打ち出し」の右上の文字。「紙面の右上の文字」の面で変える", ""),
        row("管理者パスワード", at(&d.json_dir().join(FILE_NAME)),
            "管理者パスワード（撹拌した値）と右上の文字の控え。「管理者パスワード」の面で変える", ""),
        row("明細の履歴", at(&d.history_dir().join(of("history_db"))), "出力した明細の履歴（全ライン・3年）。出力するたびにこのPCから送る", ""),
        row("仕掛台帳(第1パス)", at(&src.lot_dir), &list(&src.lot), read_only),
        row("梱包課共有の仕掛(第1パス)", at(&src.konpo_dir), &list(&src.konpo), read_only),
    ];
    let records = d.record_status()["shared"].as_str().unwrap_or("").to_string();
    if !records.is_empty() {
        shared.push(row("作業の記録（設定の保存先）", records, "作業の記録の控え（この PC の名前のフォルダに、月ごとのファイル）", ""));
    }
    let dist = format!("「配布設定」の面で書き出した値（{}）", distribution::labels().collect::<Vec<_>>().join("・"));
    json!({"storage": {
        "title": "保存先（このPC／複数のPCで共有）",
        "intro": "設定とデータには、このPCに残して引き継ぐものと、複数のPCで共有するものがあります。\
                  どちらに入っているかで、変えたときに効く範囲が違います。",
        "badge": {"local": "このPCに保存", "shared": "全ラインで共有", "dist": "アプリのフォルダ"},
        "groups": [
            {"kind": "local", "title": "このPCに保存（このPCで引き継ぐ）", "note": "",
             "lead": "このPCの中だけにあります。ツールを閉じても、新しい版に入れ替えても（アプリのフォルダを置き換えても）残り、\
                      次に起動したときにそのまま引き継ぎます。ほかのPCへは移りません（Windows の利用者ごとに別です）。\
                      ほかのPCにも同じ設定を入れたいときは「配布設定」を使います。",
             "rows": [
                row("設定ファイル", user_config,
                    "「置き場所・取り込み」の値（仕掛台帳・梱包課共有の仕掛・CSVの出力先・梱包資材マスタのフォルダをどこにするか）・\
                     起動時の自動取り込み・右上の文字と管理者パスワードの控え（共有に届かないときに使う）", made),
                row("手元のDB", of("db"), "取り込んだ台帳の写し・副番履歴・作業の途中（直近5ロット）・出力した明細・\
                                           共有へ送る前の明細の履歴（届かないときはここに残して、あとで送る）", ""),
                owner["log"],
                row("作業の記録", of("records"), "出力・出力し直し・全クリア・印刷画面などの記録（月ごとのファイル。足すだけで消さない）。\
                                                   「作業の記録」の画面で見られます", ""),
             ]},
            {"kind": "shared", "title": "複数のPCで共有（全ライン）", "rows": shared,
             "lead": "共有フォルダにあり、全ラインのPCが同じものを見ます。ここを変えると、ほかのPCにもすぐ効きます。",
             "note": "共有フォルダの場所（どこを見るか）は、このPCの設定ファイルに入っています。「置き場所・取り込み」で変えても、\
                      ほかのPCは変わりません（ほかのPCもそろえるときは配布設定）。"},
            {"kind": "dist", "title": "配布設定（アプリのフォルダ）", "note": "",
             "lead": "1台で書き出し、アプリのフォルダごと配ります。配った先は起動したときに、そのPCにまだ無い項目だけを\
                      「このPCに保存」へ写し、以後はそのPCの設定として引き継ぎます（すでにある値は上書きしません）。",
             "rows": [row("配布設定", at(&distribution(&req.facts).settings_file()), &dist, ""), owner["log_dist"]]},
        ],
    }})
}

/// 取り込み元が届くか・共有の様子。**待つのは `REACH_WAIT` まで**
fn share_state(req: &Req, d: &Details) -> Value {
    let (tx, rx) = mpsc::channel();
    let src = sources(&req.facts);
    let until = std::time::Instant::now() + REACH_WAIT;
    std::thread::spawn(move || tx.send(src.find()));
    let state = shared_state(d);
    let found = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).ok();
    let problem = if found.is_some() { String::new() } else {
        format!("取り込み元のフォルダが{}秒以内に応えません（届くかどうかを確かめきれませんでした）。", REACH_WAIT.as_secs())
    };
    merge([json!({"stamps": fresh(req, found.as_ref()), "reach_problem": problem}), state])
}

/// 右上の文字と、管理者パスワード・共有の様子。**パスワードの値は出さない**
fn shared_state(d: &Details) -> Value {
    let snap = d.shared();
    let value = qa_mark::value_of(&snap);
    merge([share_places(d), json!({"qa_mark": value, "qa_mark_custom": value != qa_mark::DEFAULT,
                                   "admin_custom": admin_password::stored(&snap).is_some()}), snapshot(d, &snap)])
}
fn snapshot(d: &Details, snap: &Snapshot) -> Value {
    let of = |k: &str| snap.values.get(k).filter(|v| truthy(v)).map_or(String::new(), py_str);
    let origin = Some(of("qa_origin")).filter(|o| !o.is_empty()).unwrap_or_else(|| "default".into());
    json!({
        "share_path": d.shared_dir(), "share_source": snap.source, "share_problem": snap.problem, "share_read_at": snap.read_at,
        "share_updated_at": of("updated_at"), "share_updated_by": of("updated_by"), "share_json": d.json_dir().join(FILE_NAME),
        "share_json_problem": snap.json_problem, "share_master": snap.master.path.clone().unwrap_or_default(),
        "share_master_state": if snap.source == "shared" { snap.master.state() } else { "" }, "share_master_problem": snap.master.problem,
        "share_master_note": snap.master.note, "share_master_table": MASTER_TABLE, "qa_origin": origin,
    })
}

/// 第2パスの、表ごとに見つかった場所と足りない列(名前は変えても、中身の要る列はそろえる約束)
fn second_state(req: &Req) -> Value {
    let src = sources(&req.facts);
    let Some(folder) = &src.second_dir else { return json!({"lot_db_dir2": "", "lot_second": []}) };
    let found = src.find_second();
    let rows: Vec<Value> = src.second_files().into_iter().map(|(table, name)| {
        let path = found.iter().find(|f| f.0 == table).map(|f| &f.1);
        json!({"table": table, "name": name, "found": path.map_or(String::new(), |p| p.display().to_string()),
               "same_as_first": path.is_none() && find_named(folder, name).is_some(),
               "missing_columns": path.map_or(vec![], |p| second_missing_columns(p, table))})
    }).collect();
    json!({"lot_db_dir2": folder, "lot_second": rows})
}

// ------------------------------------------------------------------ 変える
fn field(body: &Map<String, Value>, name: &str) -> String {
    strip(&text_of(body, name, "")).to_string()
}
fn save(d: &Details, pairs: &[(&str, Value)]) -> Result<(), Reply> {
    if d.own.save(pairs) { Ok(()) } else { Err(no(500, "write_failed", UNWRITTEN, "")) }
}
/// 打たれた置き場所。空なら None(既定)
fn typed_dir(value: &str, name: &str) -> Result<Option<std::path::PathBuf>, Reply> {
    if value.is_empty() {
        return Ok(None);
    }
    resolve_dir(value, config::app_root()).map(Some).ok_or_else(|| no(400, "bad_path", "道が空です", name))
}
/// 相対で書かれていたら、どこと読んだかを言う
fn relative_note(value: &str, resolved: &Path) -> String {
    let mark = Path::new("相対");
    if resolve_dir(value, mark).is_some_and(|p| p.starts_with(mark)) {
        format!("アプリのフォルダからの相対として読みました: {}", resolved.display())
    } else {
        String::new()
    }
}
/// 管理者パスワードが違えば断る
fn gate(d: &Details, body: &Map<String, Value>, logged: &str, message: &str) -> Result<(), Reply> {
    if d.verify(&text_of(body, "password", "")) {
        return Ok(());
    }
    log::warn(NAME, logged);
    Err(no(403, NEED_PASSWORD, message, "password"))
}
/// 断りの種類から番号と欄
fn refused(why: No, password: &str, else_field: &str) -> Reply {
    let status = match why.reason {
        NEED_PASSWORD | admin_password::WRONG => 403,
        SHARED => 503,                                   // 共有に届かない。時間を置けば通る
        "failed" => 500,
        _ => 400,
    };
    no(status, why.reason, why.message, if status == 403 { password } else { else_field })
}
/// そのフォルダに書けるか。書けなければ理由(無ければ作ってみる)
fn unwritable(folder: &Path) -> String {
    if inside(config::app_root(), folder) {
        return format!("{INSIDE_APP}: {}", folder.display());
    }
    let probe = folder.join(".write-test");
    let said = |e: std::io::Error, at: &Path| format!("そのフォルダには書けません: {}({})", folder.display(), os_error(&e, at));
    let tried = std::fs::create_dir_all(folder).map_err(|e| said(e, folder))
        .and_then(|()| std::fs::write(&probe, "ok").and_then(|()| std::fs::remove_file(&probe)).map_err(|e| said(e, &probe)));
    tried.err().unwrap_or_default()
}

fn write(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let key = text_of(body, "key", "");
    if !["lot_db_dir", "konpo_db_dir", "export_dir"].contains(&key.as_str()) {
        return Err(no(400, "not_listed", "その設定は変えられません。", "key"));
    }
    let value = field(body, "value");
    let resolved = typed_dir(&value, "value")?;
    let note = resolved.as_ref().map_or("既定の置き場所に戻しました。".into(), |r| relative_note(&value, r));
    if key == "export_dir" {
        // **書く場所**なので、書けるかをその場で確かめる
        let target = resolved.unwrap_or_else(|| req.facts["details"]["export_dir"].as_str().unwrap_or("").into());
        let problem = unwritable(&target);
        if !problem.is_empty() {
            return Err(no(400, "not_writable", problem, "value"));
        }
        save(d, &[(&key, json!(value))])?;
        let note = if note.is_empty() { note } else { note + "\n" };
        return Ok(json!({"ok": true, "note": format!("{note}CSV はここに書き出します: {}", target.display()), "resolved": target}));
    }
    let mut pairs = vec![(key.as_str(), json!(value))];
    if let Some(file) = body.get("file").filter(|_| key == "konpo_db_dir") {
        let file = if truthy(file) { strip(&py_str(file)).to_string() } else { String::new() };
        if let Some(problem) = file_name_problem(&file) {
            return Err(no(400, "bad_name", problem, "file"));
        }
        pairs.push(("konpo_db_file", json!(file)));
    }
    for pair in pairs {
        save(d, &[pair])?;
    }
    let src = sources(&req.facts);
    let found = src.find();
    Ok(json!({"ok": true, "note": note, "resolved": resolved.unwrap_or_default(), "missing": src.missing(&found),
              "stamps": fresh(req, Some(&src.find()))}))
}

/// 第2パスのフォルダと、表ごとのファイル名。フォルダが空なら使わない。名前が空なら第1パスと同じ
fn write_second(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let folder = field(body, "dir");
    let none = json!({});
    let names = body.get("files").filter(|v| truthy(v)).unwrap_or(&none);
    if !names.is_object() {
        return Err(no(400, "bad_files", "ファイル名の形が違います。", "files"));
    }
    let resolved = typed_dir(&folder, "dir")?;
    let mut pairs = vec![("lot_db_dir_2", json!(folder))];
    for (table, key) in SECOND_FILES {
        let name = names.get(table).filter(|v| truthy(v)).map_or(String::new(), |v| strip(&py_str(v)).to_string());
        if let Some(problem) = file_name_problem(&name) {
            return Err(no(400, "bad_name", format!("{table}: {problem}"), "files"));
        }
        pairs.push((key, json!(name)));
    }
    let failed = pairs.into_iter().filter(|p| !d.own.save(std::slice::from_ref(p))).count();
    if failed > 0 {
        return Err(no(500, "write_failed", UNWRITTEN, ""));
    }
    let note = resolved.map_or("第2パスは使いません(第1パスだけを見ます)。".into(), |r| relative_note(&folder, &r));
    Ok(merge([json!({"ok": true, "note": note}), second_state(req), local_state(req, d)]))
}

/// 右上の文字を変える・既定に戻す。**次に開く紙面から効く**
fn set_qa(_: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let password = text_of(body, "password", "");
    let done = if body.get("reset").is_some_and(truthy) {
        d.reset_qa(&password)
    } else {
        d.change_qa(&given(body), &password)
    };
    done.map(|message| ok(&message, [shared_state(d)])).map_err(|why| refused(why, "password", "value"))
}
/// `value`。null は空
fn given(body: &Map<String, Value>) -> String {
    body.get("value").filter(|v| !v.is_null()).map_or(String::new(), py_str)
}

fn set_password(_: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let of = |k: &str| text_of(body, k, "");
    let done = if body.get("reset").is_some_and(truthy) {
        d.reset_password(&of("current"))
    } else {
        d.change_password(&of("current"), &of("new"), &of("confirm"))
    };
    done.map(|message| ok(&message, [shared_state(d)])).map_err(|why| refused(why, "current", "new"))
}

/// 共有の置き場所を、**この端末だけ**差し替える。照合はいまの共有(届かなければ写し)のパスワードで
fn set_shared_dir(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let which = body.get("which").filter(|v| truthy(v)).map_or("share".into(), py_str);
    let history_db = req.facts["details"]["history_db"].as_str().unwrap_or("");
    let (key, label, file) = match which.as_str() {
        "share" => ("shared_dir", "梱包資材マスタのフォルダ（共有）", d.master_db.as_str()),
        "history" => ("history_dir", "明細の履歴のフォルダ", history_db),
        "json" => ("shared_json_dir", "管理者パスワード・控えのフォルダ", FILE_NAME),
        _ => return Err(no(400, "not_listed", "その置き場所は変えられません。", "which")),
    };
    gate(d, body, &format!("共有の置き場所の変更を断りました(管理者パスワード): {label}"), &format!("{label}を変えるには管理者パスワードが要ります。"))?;
    let value = field(body, "value");
    typed_dir(&value, "value")?;
    save(d, &[(key, json!(value))])?;
    let everyone = if value.is_empty() { "" } else { "ほかのラインも同じ場所にしないと、共有になりません。" };
    if which == "share" {
        let at = d.shared_dir().display().to_string();
        log::info(NAME, &format!("共有の置き場所を変えました(この端末): {at}"));
        let state = shared_state(d);
        let how = if state["share_source"] == "shared" {
            "にしました。右上の文字・「マスタ管理」・「履歴」は、いまからこの場所を見ます。".into()
        } else {
            format!("にしましたが、届きません（{}）。", state["share_problem"].as_str().unwrap_or(""))
        };
        return Ok(ok(&format!("梱包資材マスタのフォルダを {at} {how}{everyone}"), [state]));
    }
    // 明細の履歴・控えの置き場所。**そこに何があるか**を言う(無いと、履歴は作られ、パスワードは既定に戻る)
    let folder = if which == "history" { d.history_dir() } else { d.json_dir() };
    let shown = folder.display().to_string();
    log::info(NAME, &format!("{label}を変えました(この端末): {shown}"));
    let note = match (folder.is_dir(), folder.join(file).exists(), which == "history") {
        (false, _, true) => format!("{shown} に届きません(フォルダが無いか、共有に届いていません)。届くまで、出力した明細の履歴はこのPCに残して、あとで送ります。"),
        (false, _, false) => format!("{shown} に届きません(フォルダが無いか、共有に届いていません)。届くまで、右上の文字はこのPCの写しで刷ります。"),
        (_, true, _) => format!("{file} があります。いまからこれを使います。"),
        (_, _, true) => format!("まだ {file} がありません。次に出力したとき(または履歴を開いたとき)に作ります。前の場所の履歴は前の場所に残ります。"),
        _ => format!("まだ {file} がありません。管理者パスワードは既定に戻り、右上の文字は梱包資材マスタの値を使います。前の場所のファイルを写すと引き継げます。"),
    };
    let place = if value.is_empty() && folder == d.shared_dir() { "梱包資材マスタのフォルダと同じ場所" } else { &shown };
    Ok(ok(&format!("{label}を {place} にしました。{note}{everyone}"), [shared_state(d), local_state(req, d)]))
}

/// 配布設定の3つのボタン。どれも管理者パスワードが要る
fn distribute(req: &Req, d: &Details, body: &Map<String, Value>, what: &str) -> Said {
    let (dist, password) = (distribution(&req.facts), text_of(body, "password", ""));
    let done = match what {
        "export" => {
            let items = body.get("items").and_then(Value::as_array)
                .and_then(|a| a.iter().map(|x| x.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
                .ok_or_else(|| no(400, "bad_input", "入れる項目の形が違います。", ""))?;
            dist.export(d, &password, &items)
        }
        "remove" => dist.remove(d, &password),
        _ => dist.reapply(d, &password),
    };
    done.map(|message| ok(&message, [local_state(req, d)])).map_err(|why| refused(why, "password", ""))
}

// ------------------------------------------------------------------ 作業の記録
fn record_reply(req: &Req, d: &Details, message: &str) -> Value {
    ok(message, [record_state(d), storage(req, d, &places(req))])
}

/// 記録の保存先フォルダー。いま書けなくても保存する(共有が届かないだけのことがある)
fn set_record_dir(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    gate(d, body, "記録の保存先フォルダーの変更を断りました(管理者パスワード)", "記録の保存先フォルダーを変えるには管理者パスワードが要ります。")?;
    let value = field(body, "value");
    let target = typed_dir(&value, "value")?.map(|p| p.join(d.pc_folder()));
    if let Some(at) = target.as_ref().filter(|t| inside(config::app_root(), t)) {
        return Err(no(400, "inside_app", format!("{INSIDE_APP}: {}", at.display()), "value"));
    }
    save(d, &[("record_dir", json!(value))])?;
    let message = match &target {
        None => "記録の保存先フォルダーを空にしました。記録はこの PC の records にだけ書きます。".into(),
        Some(at) => {
            let problem = unwritable(at);
            let but = if problem.is_empty() { problem } else { format!("\nただし、いまは書けません({problem})。届くようになれば書きます。") };
            format!("記録の保存先フォルダーを保存しました。この PC の記録は {} にも書きます。{but}", at.display())
        }
    };
    d.record("設定", &json!({"what": "記録の保存先フォルダー", "value": value}));
    Ok(record_reply(req, d, &message))
}

fn set_line_name(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let value = qa_mark::clean(&given(body));
    let n = value.chars().count();
    if n > LINE_NAME_MAX {
        return Err(no(400, "too_long", format!("ライン名は{LINE_NAME_MAX}文字までです(いま{n}文字)。"), "value"));
    }
    save(d, &[("line_name", json!(value))])?;
    let message = if n > 0 { format!("ライン名を「{value}」にしました。") } else { "ライン名を空にしました(記録には PC 名だけを残します)。".into() };
    Ok(record_reply(req, d, &message))
}

fn set_record_format(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    let value = field(body, "value").to_lowercase();
    let format = Format::from_setting(&value);
    if format.value() != value {
        return Err(no(400, "bad_format", "形式は CSV・JSONL・両方 のどれかを選んでください。", "value"));
    }
    let before = d.record_format();
    save(d, &[("record_format", json!(value))])?;
    if format != before {
        d.record("設定", &json!({"what": "記録ファイルの形式", "value": value}));
    }
    Ok(record_reply(req, d, &format!("記録ファイルの形式を「{}」にしました。これからの記録をこの形式で書きます(前のファイルはそのまま残ります)。", format.label())))
}

/// テストモード。入れるにも切るにも管理者パスワードが要る。`true` のときだけ入
fn set_test_mode(req: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    gate(d, body, "テストモードの切り替えを断りました(管理者パスワード)", "テストモードを切り替えるには管理者パスワードが要ります。")?;
    let on = body.get("enabled") == Some(&Value::Bool(true));
    let before = d.test_mode();
    save(d, &[("test_mode", json!(on))])?;
    if on != before {
        log::info(NAME, &format!("テストモードを{}ました", if on { "入れ" } else { "切り" }));
        d.record("設定", &json!({"what": "テストモード", "value": if on { "入" } else { "切" }}));
    }
    Ok(record_reply(req, d, if on { "テストモードを入れました。記録と明細の履歴に「テストモード」と残します。試験が終わったら必ず切ってください。" }
                            else { "テストモードを切りました(本番)。" }))
}

fn set_auto_import(_: &Req, d: &Details, body: &Map<String, Value>) -> Said {
    d.own.save(&[("auto_import_on_start", json!(body.get("enabled").is_some_and(truthy)))]);
    Ok(json!({"ok": true, "auto_import": auto_import(d)}))
}
