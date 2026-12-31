//! 梱包明細の作業と帳票(明4。元: `app/routes/meisai.py`)。
//!
//! 操作のたびに「いま画面がどう見えるか」を丸ごと返す(画面側で組み立て直さない)。
//! 書く要求は1つずつ通す。作業の状態(`WORK`)はアプリに1つ。

use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard};

use chrono::NaiveDate;
use coil_biz::data_sync::stamps;
use coil_biz::local_db::{open, Done, Stop};
use coil_biz::pynum::strip;
use coil_biz::strand::{Board, JOUSU_MAX};
use coil_biz::work::{self, Session, Who, Written};
use coil_biz::{log, lot_repo::Lot, pyjson, report, vba};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::details_history::test_mode;
use super::details_import::{self, truthy};
use super::{html_reply, json_reply, refuse, text_of, Reply, Req};

const NAME: &str = "meisai.app.routes.meisai";
pub const LOT_NO_LENGTH: usize = 7;
const BAD_SLOT: &str = "スロット番号が不正です。";
const NO_LOT: &str = "ロット番号を入力してください。";

static WORK: LazyLock<Mutex<Session>> = LazyLock::new(Mutex::default);
/// 書く要求の順番待ち(取り込みのボタンも並ぶ)
static WRITE: Mutex<()> = Mutex::new(());

pub fn work() -> MutexGuard<'static, Session> {
    WORK.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn one_at_a_time() -> MutexGuard<'static, ()> {
    WRITE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn local(facts: &Value) -> Connection {
    must(open(Path::new(facts["details"]["db"].as_str().unwrap_or(""))))
}
/// 読めない・書けないを、止まった理由として出す
pub fn must<T>(got: Done<T>) -> T {
    got.unwrap_or_else(|why| panic!("手元のDBを使えません: {why:?}"))
}

fn error(status: u16, code: &str, message: &str, field: &str) -> Reply {
    if field.is_empty() {
        return refuse(status, code, message);
    }
    json_reply(status, &json!({"error": {"code": code, "message": message, "field": field}}))
}
fn answer(req: &Req, got: Done<Reply>) -> Reply {
    match got {
        Ok(reply) => reply,
        Err(Stop::Refused(r)) => refuse(400, r.reason, &r.message),
        Err(Stop::Write(why)) => {
            log::warn("meisai.app", &format!("書き込みに失敗: {} {why}", req.path));
            refuse(503, "write_failed", &why)
        }
        Err(Stop::Read(why)) => panic!("{why}"),
    }
}

/// ほかのロットの画面で押した操作は使わない(順番待ちのあいだにロットが変わった)
pub fn other_lot(req: &Req, now: &Session) -> Option<Reply> {
    let sent = req.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("x-screen-lot")).map(|(_, v)| v.as_str())?;
    let now = now.board.as_ref().map_or("", |b| &b.lot_no);
    if req.path.ends_with("/api/lot") || strip(sent).to_uppercase() == now {
        return None;
    }
    let or = |t: &str| if t.is_empty() { "(なし)".to_string() } else { t.to_string() };
    log::info(NAME, &format!("ほかのロットの画面の操作を断りました: {} (画面 {} / いま {})", req.path, or(sent), or(now)));
    Some(refuse(409, "lot_changed", &format!(
        "ロットが {} に変わったので、{} の画面で押した操作は使いませんでした。画面を確かめて、もう一度操作してください。", or(now), or(sent))))
}

/// 書く要求1つ
fn act(req: &Req, work_on: impl FnOnce(&Connection, &mut Session) -> Done<Reply>) -> Reply {
    let _turn = one_at_a_time();
    let mut now = work();
    if let Some(no) = other_lot(req, &now) {
        return no;
    }
    let conn = local(&req.facts);
    answer(req, work_on(&conn, &mut now))
}
/// 開いているロットの盤面が要る要求
fn with_board(req: &Req, work_on: impl FnOnce(&Connection, &mut Session) -> Done<Reply>) -> Reply {
    act(req, |conn, s| if s.board.is_none() { Ok(refuse(409, "no_lot", NO_LOT)) } else { work_on(conn, s) })
}
fn board(s: &mut Session) -> &mut Board {
    s.board.as_mut().expect("盤面")
}

// ------------------------------------------------------------------ 画面の状態
type Lock = (&'static str, &'static str, String, &'static str);

/// いま断る操作(操作, コード, 文, 欄)。断るときも、画面の止め方も、ここから
fn locks(s: &Session, started: bool) -> Vec<Lock> {
    let mut out: Vec<Lock> = vec![];
    let Some(board) = &s.board else { return out };
    if board.editing() {
        for (action, what) in [("lot", "ロットの開き直し"), ("clear_lot", "ロットを閉じること"), ("zen_kotei", "前工程実績数の変更"),
                               ("jou_su", "丈数の変更"), ("strands", "条番号の再表示"), ("edit_output", "もう1枚の修正")] {
            out.push((action, "editing", format!(
                "No{}を修正中です。{what}は、修正して出力するか「修正をやめる」を押してからにしてください。", board.edit_no), ""));
        }
    }
    if started {
        for (action, code, message, field) in [
            ("zen_kotei", "zen_kotei_locked", "積み上げを始めたロットは前工程実績数を変えられません。変えるときは「全クリア」してからにしてください。", "value"),
            ("jou_su", "jou_su_locked", "積み上げを始めたロットは丈数を変えられません。丈数を変えるときは「全クリア」してからにしてください。", "value"),
            ("strands", "strands_locked", "積み上げを始めたロットは「条番号表示」を押せません(条番号を配り直すと、\
              積んだコイル・出力済みの紙と食い違うため)。やり直すときは「全クリア」してからにしてください。", ""),
            ("weights", "weights_locked", "積み上げを始めたロットは重量を変えられません。重量を変えるときは「全クリア」してからにしてください。", "value"),
        ] {
            if !out.iter().any(|l| l.0 == action) {
                out.push((action, code, message.into(), field));
            }
        }
    }
    out
}
fn guard(conn: &Connection, s: &Session, action: &str) -> Done<Option<Reply>> {
    let found = locks(s, s.started(conn)?).into_iter().find(|l| l.0 == action);
    Ok(found.map(|(_, code, message, field)| error(409, code, &message, field)))
}
/// 断るならそこで返す
macro_rules! pass {
    ($guard:expr) => {
        if let Some(no) = $guard {
            return Ok(no);
        }
    };
}

fn jou_su_note(lot: &Lot) -> String {
    if lot.tate_wari > JOUSU_MAX {
        format!("BOX設計_縦割数({})が上限({})を超えています。丈数は手で入力してください。", lot.tate_wari, JOUSU_MAX)
    } else if lot.tate_wari < 1 {
        "このロットは梱包課共有の仕掛(LS4LOT)に無いため、前工程実績数が0です。「修正する」で入力してください。".into()
    } else {
        String::new()
    }
}

/// いま画面がどう見えるか
pub fn state(conn: &Connection, s: &Session) -> Done<Value> {
    let none = Board::default();
    let b = s.board.as_ref().unwrap_or(&none);
    let started = s.started(conn)?;
    let locks: Map<String, Value> = locks(s, started).into_iter().map(|(a, code, message, _)| (a.into(), json!({"code": code, "message": message}))).collect();
    let used = b.used();
    let look = |key: &String| if b.discarded.contains(key) { "discarded" } else if used.contains(key.as_str()) { "used" } else { "available" };
    let rows: Vec<Vec<Value>> = b.rows().iter().map(|row| {
        row.iter().map(|key| json!({"key": key, "state": look(key), "weight": b.weight_of(key)})).collect()
    }).collect();
    let outputs = if b.lot_no.is_empty() { vec![] } else { work::list_outputs(conn, &b.lot_no)? };
    let num = |v: f64, digits| vba::fmt_f(v, digits).unwrap_or_default();
    let lot = s.lot.as_ref().map(|l| json!({
        "yoto_code": l.yoto_code, "yoto_name": l.yoto_name, "zaishitsu": l.zaishitsu, "choshitsu": l.choshitsu,
        "odr_thickness": num(l.odr_thickness, 3), "odr_width": num(l.odr_width, 1),
        "seizou_thickness": num(l.seizou_thickness, 3), "seizou_width": num(l.seizou_width, 1),
        "sekkei_course": l.sekkei_course, "jisseki_course": l.jisseki_course, "tate_wari": l.tate_wari, "yoko_wari": l.yoko_wari,
        "jou_su_note": jou_su_note(l), "ledger_note": s.ledger_note(),
    }));
    Ok(json!({
        "lot_no": b.lot_no, "found": s.lot.is_some(), "restored": s.restored,
        "current_seq": work::current_seq(conn)?, "printed": work::is_printed(conn)?, "fuban_count": work::fuban_count(conn),
        "lot": lot,
        "orders": s.orders.iter().map(|o| json!({"order_no": o.order_no, "spec_no": o.spec_no, "customer": o.customer, "deliver_to": o.deliver_to}))
            .collect::<Vec<_>>(),
        "zen_kotei": b.zen_kotei, "jou_su": b.jou_su, "weights": b.weights, "strands": b.strands, "stack_max": b.stack_max,
        "stack_limit": b.stack_limit(), "slots": b.slots, "reversed": b.reversed_view, "complete": b.is_complete(),
        "jou_su_locked": started, "zen_kotei_locked": started,
        "edit": b.editing().then(|| json!({"no": b.edit_no, "keys": b.edit_keys})),
        "locks": locks, "rows": rows,
        "outputs": outputs.iter().map(|o| json!({"no": o.slip.no, "name": o.slip.name(), "count": o.slip.keys.len(), "at": o.at})).collect::<Vec<_>>(),
    }))
}

fn done(conn: &Connection, s: &Session, extra: Value) -> Done<Reply> {
    let mut body = json!({"ok": true, "state": state(conn, s)?});
    if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
        body.extend(extra);
    }
    Ok(json_reply(200, &body))
}
fn ask(kind: &str, message: String) -> Done<Reply> {
    Ok(json_reply(200, &json!({"ok": false, "confirm": kind, "message": message})))
}
fn yes(body: &Map<String, Value>, name: &str) -> bool {
    body.get(name).is_some_and(truthy)
}
/// 欄の整数(半角の数字だけ)
fn whole(req: &Req) -> Option<i64> {
    let raw = text_of(&req.json(), "value", "");
    let raw = strip(&raw);
    if raw.bytes().all(|b| b.is_ascii_digit()) { raw.parse().ok() } else { None }
}
fn record(req: &Req, kind: &str, payload: Value) {
    let _ = req.bridge.ask_owner("details.record", &json!({"kind": kind, "payload": payload}));
}

// ------------------------------------------------------------------ ロット
pub fn open_lot(req: &Req) -> Reply {
    act(req, |conn, s| {
        let body = req.json();
        let lot_no = strip(&text_of(&body, "lot_no", "")).to_uppercase();
        if lot_no.chars().count() != LOT_NO_LENGTH {
            return Ok(error(400, "bad_lot_no", &format!("ロット番号は{LOT_NO_LENGTH}桁です。"), "lot_no"));
        }
        if !yes(&body, "cancel_edit") {
            pass!(guard(conn, s, "lot")?);
        }
        if details_import::booting() && !yes(&body, "importing_ok") {
            // 起動時の取り込みが終わるまでは前の台帳。黙って引かせない
            let at: Vec<String> = stamps(conn, &details_import::sources(&req.facts), None).map_err(Stop::Read)?.iter()
                .filter(|s| s["imported"] == true)
                .map(|s| format!("{} {}", s["table"].as_str().unwrap_or(""), s["as_of_short"].as_str().unwrap_or(""))).collect();
            let at = if at.is_empty() { "まだ一度も取り込んでいません".into() } else { at.join("・") };
            return ask("importing", format!(
                "最新の台帳を取り込んでいる途中です。いま引くと、前に取り込んだ台帳の内容になります({at})。\n\
                 このまま引きますか？(「いいえ」なら、取り込み中の帯が消えてからもう一度入れてください)"));
        }
        let previous = work::current_lot(conn)?;
        if !previous.is_empty() && previous != lot_no {
            if !work::is_printed(conn)? && !yes(&body, "confirm") {
                return ask("unprinted", format!("前回の出力({previous})がまだ印刷されていません。\nシートを削除してよいですか？"));
            }
            work::close_lot(conn, &previous)?;
        }
        if let Some(b) = s.board.as_mut() {
            b.end_edit(false);
        }
        if let Err(why) = s.open(conn, &lot_no)? {
            // 前のロットはもう閉じた。画面も描き直せるよう、いまの状態を添える
            return Ok(json_reply(404, &json!({"error": {"code": "not_found", "message": why, "field": "lot_no"}, "state": state(conn, s)?})));
        }
        let message = if s.restored {
            let b = board(s);
            format!("前回の条番号情報を復元しました。（丈数:{} 合計:{}条）", b.jou_su, b.strands.iter().sum::<i64>()) + &s.ledger_note()
        } else {
            String::new()
        };
        done(conn, s, json!({"message": message}))
    })
}

pub fn clear_lot(req: &Req) -> Reply {
    act(req, |conn, s| {
        pass!(guard(conn, s, "clear_lot")?);
        s.clear();
        done(conn, s, json!({}))
    })
}

/// そのロットを初めからやり直す。履歴は消さずに「取り消し」の印を付ける
pub fn clear_all(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let lot = board(s).lot_no.clone();
        let nos: Vec<i64> = work::list_outputs(conn, &lot)?.iter().map(|o| o.slip.no).collect();
        if !yes(&req.json(), "confirm") {
            return ask("clear_all", format!(
                "ロット {lot} を初めからやり直します。\n出力済み({}枚)・副番履歴・連番・条番号と廃棄を消します。\n\
                 刷った紙は使えなくなります(明細の履歴には「取り消し」と残ります)。\nよろしいですか？", nos.len()));
        }
        let cancelled = work::clear_all(conn, &lot)?;
        let _ = s.open(conn, &lot)?;                  // 台帳から開き直す。台帳に無ければ空になる
        req.bridge.kick("details.history");
        log::info(NAME, &format!("clear_all: {lot} を全クリアしました (取り消し {cancelled}枚)"));
        record(req, "全クリア", json!({"lot": lot, "nos": nos, "cancelled": cancelled}));
        done(conn, s, json!({"message": format!("ロット {lot} を全クリアしました。初めからやり直してください。")}))
    })
}

// ------------------------------------------------------------------ 数と条番号
pub fn zen_kotei(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        pass!(guard(conn, s, "zen_kotei")?);
        let Some(value) = whole(req) else {
            return Ok(error(400, "bad_number", "前工程実績数は数値で入力してください。", "value"));
        };
        let b = board(s);
        b.zen_kotei = value;
        b.fit_stack_max();
        if b.redeal_differs() {
            b.strands.clear();                        // 配分が変わる。古い条番号に積ませない
        }
        log::info(NAME, &format!("set_zen_kotei: {} -> {value}", b.lot_no));
        done(conn, s, json!({}))
    })
}

/// 丈数が変わったら、重量・条番号・積み上げ・廃棄をすべて作り直す
pub fn jou_su(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        pass!(guard(conn, s, "jou_su")?);
        let Some(value) = whole(req) else { return Ok(error(400, "bad_number", "丈数を入力してください。", "value")) };
        if !(1..=JOUSU_MAX).contains(&value) {
            return Ok(error(400, "out_of_range", &format!("丈数は1〜{}です。", JOUSU_MAX), "value"));
        }
        let b = board(s);
        b.jou_su = value;
        b.weights = vec![0; value as usize];
        b.strands.clear();
        b.restored_used.clear();
        b.clear_slots();
        b.discarded.clear();
        s.restored = false;
        done(conn, s, json!({}))
    })
}

/// 画面の重量欄を読み直して盤面に入れる。読めなければ盤面は変えない
fn take_weights(conn: &Connection, s: &mut Session, values: Option<&Value>) -> Done<Option<Reply>> {
    let values = values.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let read = work::read_weights(values, board(s).jou_su)?;
    if read != board(s).weights {
        // 積み上げを始めたら変えさせない。同じ値なら通す
        if let Some(no) = guard(conn, s, "weights")? {
            return Ok(Some(no));
        }
    }
    board(s).weights = read;
    Ok(None)
}
pub fn weights(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        pass!(take_weights(conn, s, req.json().get("weights"))?);
        done(conn, s, json!({}))
    })
}

/// 条番号を作る。出力済みのコイルは使用済みのまま
pub fn strands(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        pass!(guard(conn, s, "strands")?);
        let body = req.json();
        if s.restored && !yes(&body, "confirm") {
            return ask("overwrite_restored", "前回の状態が復元されています。\n条番号を再表示すると、出力していない使用済みはリセットされます。\
                                              (出力済みのコイルと廃棄は維持)\n続行しますか？".into());
        }
        if board(s).jou_su < 1 {
            return Ok(refuse(400, "no_jou_su", "丈数を入力してください。"));
        }
        if board(s).zen_kotei <= 0 {
            return Ok(refuse(400, "bad_zen_kotei", "前工程実績数が0以下です。正しい値を入力してください。"));
        }
        if let Some(values) = body.get("weights") {
            pass!(take_weights(conn, s, Some(values))?);
        }
        let b = board(s);
        if let Some(i) = b.weights.iter().take(b.jou_su as usize).position(|w| *w <= 0) {
            return Ok(refuse(400, "no_weight", &format!("丈{}の重量が未入力です。", i + 1)));
        }
        b.build_strands();
        for key in work::output_keys(conn, &b.lot_no, 0)? {
            if b.knows(&key) {
                coil_biz::strand::add_once(&mut b.restored_used, &key);
            }
        }
        s.restored = false;
        s.save(conn)?;
        done(conn, s, json!({}))
    })
}

pub fn reverse(req: &Req) -> Reply {
    act(req, |conn, s| {
        let Some(b) = s.board.as_mut().filter(|b| !b.strands.is_empty()) else {
            return Ok(refuse(409, "no_strands", "条番号が表示されていません。"));
        };
        b.reversed_view = !b.reversed_view;
        done(conn, s, json!({}))
    })
}

// ------------------------------------------------------------------ 積み上げ
pub fn stack_max(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let Some(value) = whole(req) else { return Ok(error(400, "bad_number", "積み条数を入力してください。", "value")) };
        match board(s).set_stack_max(value) {
            Err(r) if r.reason == "out_of_range" => Ok(error(400, r.reason, &r.message, "value")),
            Err(r) => Ok(refuse(409, r.reason, &r.message)),
            Ok(()) => done(conn, s, json!({})),
        }
    })
}
fn key_of(req: &Req) -> String {
    strip(&text_of(&req.json(), "key", "")).to_string()
}
/// 使用済み・廃棄済みを押したときは、VBA と同じく黙って何もしない(状態だけ返す)
pub fn stack(req: &Req) -> Reply {
    with_board(req, |conn, s| match board(s).stack(&key_of(req)) {
        Ok(no) => done(conn, s, json!({"slot_no": no})),
        Err(r) if ["used", "discarded"].contains(&r.reason) => done(conn, s, json!({"ignored": r.reason})),
        Err(r) => Err(r.into()),
    })
}
pub fn unstack(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let Some(no) = req.json().get("slot_no").and_then(number) else { return Ok(refuse(400, "bad_slot", BAD_SLOT)) };
        match board(s).unstack(no) {
            Ok(key) => done(conn, s, json!({"released": key})),
            // 元の注釈は「空のスロットは何も起きない」だが、Python の実際の動きは 400(台帳7章)
            Err(_) => Ok(refuse(400, "bad_slot", BAD_SLOT)),
        }
    })
}
pub fn discard(req: &Req) -> Reply {
    with_board(req, |conn, s| match board(s).toggle_discard(&key_of(req)) {
        Ok(now) => {
            s.save(conn)?;
            done(conn, s, json!({"discarded": now}))
        }
        Err(r) if r.reason == "used" => done(conn, s, json!({"ignored": r.reason})),
        Err(r) => Err(r.into()),
    })
}
/// Python の `int(値)`
fn number(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(t) => work::py_int(t),
        _ => None,
    }
}

// ------------------------------------------------------------------ 出力と修正
/// 修正を終えると重量は入る前の値に戻る。違っていれば知らせる
fn weights_note(b: &Board) -> &'static str {
    if !b.edit_weights_before.is_empty() && b.weights != b.edit_weights_before { "重量は修正に入る前の値に戻しました。" } else { "" }
}

pub fn output(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let body = req.json();
        if let Some(values) = body.get("weights") {
            pass!(take_weights(conn, s, Some(values))?);
        }
        let known = |k: &str| req.facts["details"][k].as_str().unwrap_or("").to_string();
        let who = Who { pc: known("pc"), login: known("login"), version: known("version"), test_mode: test_mode(req) };
        let (no, mut message) = match s.output(conn, &who, yes(&body, "confirm"))? {
            Written::Ask { kind, message, detail } => {
                return Ok(json_reply(200, &json!({"ok": false, "confirm": "output",
                                                  "confirms": [{"kind": kind, "message": message, "detail": detail}]})));
            }
            Written::Done { no, message } => (no, message),
        };
        // 紙はもう書けている。盤面を先に「出したあと」へ進めてから途中経過を書く
        let b = board(s);
        let editing = b.editing();
        if editing {
            message += weights_note(b);
            b.end_edit(true);
        } else {
            b.reset_stack();
        }
        let lot = b.lot_no.clone();
        match s.save(conn) {
            Err(Stop::Write(why)) => {
                // 出したコイルは、開き直しても明細出力から使用済みに戻す
                log::warn(NAME, &format!("output: No{no} は出力しましたが、途中経過を保存できませんでした: {why}"));
                message += "(途中経過の保存に失敗しました。次の操作で保存し直します)";
            }
            other => other?,
        }
        req.bridge.kick("details.history");
        let mut payload = json!({"lot": lot, "no": no});
        if let Some(o) = work::find_output(conn, &lot, no) {
            payload["coils"] = json!(o.slip.keys);
            payload["weights"] = json!(o.weights);
            payload["historyId"] = json!(o.history_id);
        }
        record(req, if editing { "出力し直し" } else { "出力" }, payload);
        done(conn, s, json!({"seq_no": no, "message": message}))
    })
}

pub fn edit_output(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let Some(no) = req.json().get("no").and_then(number) else { return Ok(refuse(400, "bad_no", "修正する出力済みを1つ選んでください。")) };
        pass!(guard(conn, s, "edit_output")?);
        s.begin_edit(conn, no)?;
        record(req, "修正を始めた", json!({"lot": board(s).lot_no, "no": no}));
        done(conn, s, json!({"message": format!("No{no}を修正します。積み直して「修正して出力」を押してください。")}))
    })
}
pub fn edit_cancel(req: &Req) -> Reply {
    with_board(req, |conn, s| {
        let b = board(s);
        let no = b.edit_no;
        let mut message = String::new();
        if no > 0 {
            message = format!("No{no}の修正をやめました。{}", weights_note(b));
            b.end_edit(false);
            record(req, "修正の取り消し", json!({"lot": b.lot_no, "no": no}));
        }
        done(conn, s, json!({"message": message}))
    })
}

/// 印刷の画面を開いた(刷った証拠ではない)
pub fn printed(req: &Req) -> Reply {
    act(req, |conn, s| {
        work::set_printed(conn, true)?;
        let body = req.json();
        let lot = body.get("lot").filter(|v| truthy(v)).map_or_else(|| s.board.as_ref().map_or(String::new(), |b| b.lot_no.clone()), pyjson::py_str);
        let nos: Vec<&Value> = body.get("nos").and_then(Value::as_array).into_iter().flatten().filter(|n| n.is_i64() || n.is_boolean()).collect();
        record(req, "印刷画面", json!({"lot": lot, "nos": nos}));
        done(conn, s, json!({}))
    })
}

// ------------------------------------------------------------------ 帳票
const REPORT: &str = "/details/report/";

/// `/report/<lot>/<no>`
fn sheet_of(path: &str) -> Option<(&str, i64)> {
    let (lot, no) = path.strip_prefix(REPORT)?.split_once('/')?;
    (!lot.is_empty() && no.bytes().all(|b| b.is_ascii_digit())).then(|| no.parse().ok()).flatten().map(|no| (lot, no))
}
fn lot_of(path: &str) -> Option<&str> {
    path.strip_prefix(REPORT).filter(|t| !t.is_empty() && !t.contains('/'))
}
fn edits_of(path: &str) -> Option<&str> {
    path.strip_prefix(REPORT)?.strip_suffix("/edits").filter(|t| !t.is_empty() && !t.contains('/'))
}
pub fn is_sheet(path: &str) -> bool {
    sheet_of(path).is_some()
}
pub fn is_sheets(path: &str) -> bool {
    lot_of(path).is_some()
}
pub fn is_edits(path: &str) -> bool {
    edits_of(path).is_some()
}

pub fn sheet(req: &Req) -> Reply {
    let (lot, no) = sheet_of(&req.path).expect("道");
    let conn = local(&req.facts);
    match work::find_output(&conn, &lot.to_uppercase(), no) {
        None => refuse(404, "not_found", "その出力はありません。"),
        Some(found) => paper(req, &conn, &[found], lot),
    }
}

/// まとめて刷る。1枚ずつ別の用紙・No の順
pub fn sheets(req: &Req) -> Reply {
    let lot = lot_of(&req.path).expect("道");
    let conn = local(&req.facts);
    let mut nos: Vec<i64> = vec![];
    for part in req.arg("nos").split(',').map(strip).filter(|p| !p.is_empty()) {
        match work::py_int(part) {
            Some(no) => nos.push(no),
            None => return refuse(400, "bad_no", &format!("Noが不正です: {part}")),
        }
    }
    nos.sort_unstable();
    nos.dedup();
    if nos.is_empty() {
        return refuse(400, "bad_no", "印刷するNoを指定してください。");
    }
    let mut found = vec![];
    for no in nos {
        match work::find_output(&conn, &lot.to_uppercase(), no) {
            Some(o) => found.push(o),
            None => return refuse(404, "not_found", &format!("No{no}の出力はありません。")),
        }
    }
    paper(req, &conn, &found, lot)
}

/// 紙面を組む。開いたことと、そのとき刷られる右上の文字を履歴に残す
fn paper(req: &Req, conn: &Connection, found: &[work::Output], lot: &str) -> Reply {
    let lot = lot.to_uppercase();
    let token = req.arg("t");
    let edit_url = format!("{REPORT}{}/edits{}", quote(&lot), if token.is_empty() { String::new() } else { format!("?t={}", quote(token)) });
    let (qa, notice) = qa_mark(req);
    let slips: Vec<_> = found.iter().map(|o| (o.row_id, o.slip.clone(), o.identity())).collect();
    let html = report::output_page(&slips, &qa, &notice, report::test_mode_badge(test_mode(req)), &edit_url);
    let ids: Vec<String> = found.iter().map(|o| o.history_id.clone()).filter(|i| !i.is_empty()).collect();
    if !ids.is_empty() {
        if let Err(why) = work::note_opened(conn, &ids, &qa) {
            return answer(req, Err(why));
        }
        req.bridge.kick("details.history");
    }
    record(req, "紙面を開いた", json!({"lot": lot, "nos": found.iter().map(|o| o.slip.no).collect::<Vec<_>>(), "qa": qa}));
    html_reply(200, html)
}

/// いま刷る右上の文字と、画面に出す断り書き
fn qa_mark(req: &Req) -> (String, String) {
    let said = req.bridge.ask_owner("details.qa", &json!({})).unwrap_or_else(|e| panic!("右上の文字を読めません: {e}"));
    let of = |k: &str| said[k].as_str().unwrap_or("").to_string();
    (of("qa"), of("notice"))
}

/// Python の `urllib.parse.quote`
fn quote(t: &str) -> String {
    t.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b'/' => (b as char).to_string(),
        b => format!("%{b:02X}"),
    }).collect()
}

fn slips_state(req: &Req) -> Value {
    must(work::check_slips(&local(&req.facts), &req.arg("slips").split(',').collect::<Vec<_>>()))
}
/// 開いたままの紙面が、前に戻ったときに聞き直す(右上の文字・その紙がまだ使えるか)
pub fn qa(req: &Req) -> Reply {
    let (value, notice) = qa_mark(req);
    let mut body = json!({"qa_mark": value, "notice": notice});
    if !req.arg("slips").is_empty() {
        body["slips"] = slips_state(req);
    }
    json_reply(200, &body)
}
/// 刷る直前に聞く。手元DB だけを見る
pub fn slip_check(req: &Req) -> Reply {
    json_reply(200, &slips_state(req))
}

/// 紙面で書き足したサイズ・LOTNO を覚える
pub fn edits(req: &Req) -> Reply {
    let lot = edits_of(&req.path).expect("道").to_uppercase();
    act(req, |conn, _| {
        let body = req.json();
        match work::save_hand_edits(conn, &lot, body.get("edits"))? {
            Err((status, why)) => Ok(refuse(status, "bad_edit", &why)),
            Ok(n) => {
                req.bridge.kick("details.history");
                Ok(json_reply(200, &json!({"ok": true, "saved": n})))
            }
        }
    })
}

// ------------------------------------------------------------------ 履歴・取り込みから
/// 共有へ送れた紙に印を付ける
pub fn mark_sent(facts: &Value, rows: &[(String, i64)]) -> Result<(), String> {
    static PURGED: Mutex<Option<NaiveDate>> = Mutex::new(None);
    let mut on = PURGED.lock().unwrap_or_else(|e| e.into_inner());
    let conn = open(Path::new(facts["details"]["db"].as_str().unwrap_or(""))).map_err(|e| format!("{e:?}"))?;
    work::mark_sent(&conn, rows, chrono::Local::now().date_naive(), &mut on).map_err(|why| match why {
        Stop::Write(t) | Stop::Read(t) => t,
        Stop::Refused(r) => r.message,
    })
}
