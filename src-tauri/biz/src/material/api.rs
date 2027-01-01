//! 資材計算の口(元: `app/routes/`)。作業状態は**プロセスに1つ**で、計算・チェックリスト・発注票の要求は1つずつ通す。
//!
//! 断りは HTTP の番号と `reason` で返す(400 形が違う / 409 先を越された・途中 / 422 業務として断る)

use std::sync::{Mutex, MutexGuard};

use rusqlite::Connection;
use serde_json::{json, Map, Value as J};

use super::admin_session::Session;
use super::calc_service::CalcResult;
use super::config::{Config, LINES, ROWS};
use super::data_sync::{all_ok, Sync};
use super::door::Door;
use super::master_admin::{Admin, Ask, No};
use super::models::{blank, CalcState};
use super::order_sheet::{self, Sheet};
use super::ripla_service::{ripla_size_label, shape_view, ShapeView};
use super::{burr_split, calc_service, checklist, lot, must, reports, staff};
use crate::log;
use crate::lot_lookup::Lookup;
use crate::pena::{to_value, truthy};
use crate::pyjson::py_str;
use crate::pynum::{strip, trunc};
use crate::vba::{self, is_numeric_str, val_str};
use crate::work::py_int;

pub(super) type Body = Map<String, J>;
/// (番号, 本文)
pub type Out = (u16, J);

/// この部品の外にあるもの
pub trait Outside: Send + std::marker::Sync {
    fn password_ok(&self, given: &str) -> bool;
    /// 全ラインで変えてあるか
    fn password_custom(&self) -> bool;
    /// Err は (種類, 文)
    fn change_password(&self, current: &str, new: &str, confirm: &str) -> Result<String, (String, String)>;
    /// パスワードの控えの場所(値ではない)
    fn password_place(&self) -> String;
    /// ログの場所: `log_dir` と、保存先の表に出す `log`・`log_dist`
    fn log_places(&self) -> J;
    /// 仕掛(梱包明細の台帳)からコイル外径を引く
    fn find_lot(&self, lot: &str) -> Lookup;
    /// 作業状態が変わった(強制で止めるときの控えのため)
    fn state_changed(&self, state: &J);
}

/// 組み立てた発注票。確認のあいだだけ持つ
#[derive(Default)]
struct Pending {
    sheets: Vec<Sheet>,
    worker: String,
    /// 記録した件数(同じ票を2度記録しない)
    committed: i64,
    /// 票を作ったときのチェックリスト
    from: String,
}
#[derive(Default)]
struct Work {
    state: CalcState,
    pending: Pending,
}

pub struct Material {
    pub sync: Sync,
    pub door: Door,
    pub(super) session: Session,
    pub(super) about: J,
    pub(super) out: Box<dyn Outside>,
    work: Mutex<Work>,
}

const IMPORTING: &str = "取り込み中です。取り込みの途中は表の間で新旧が混ざるので、終わってから「計算Start」を押してください(上の帯の「取り込み中」が消えたら)";
const CHECKLIST_CHANGED: &str = "発注票を作ったあとにチェックリストが変わりました。「発注票を作る」で作り直してください";
const NO_WORKER: &str = "担当者を選んでください(帯の担当者欄)";
const ORDER_LOG: &str = "coil_tool.app.routes.order";

pub(super) fn no(status: u16, reason: &str, message: impl Into<String>) -> Out {
    (status, json!({"ok": false, "reason": reason, "message": message.into()}))
}
pub(super) fn with(mut out: Out, more: J) -> Out {
    if let (J::Object(all), J::Object(more)) = (&mut out.1, more) {
        all.extend(more);
    }
    out
}
fn text(body: &Body, key: &str) -> String {
    body.get(key).map_or(String::new(), py_str)
}
/// Python の `int(値)`。読めなければ None
fn int_of(v: &J) -> Option<i64> {
    match v {
        J::Bool(b) => Some(*b as i64),
        J::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        J::String(s) => py_int(s),
        _ => None,
    }
}

/// 値として変わったか(900 と 900.00 は同じ)
fn changed(old: &str, new: &str) -> bool {
    if is_numeric_str(old) && is_numeric_str(new) { val_str(old) != val_str(new) } else { strip(old) != strip(new) }
}
/// 今のチェックリストの指紋
fn mark_of(conn: &Connection) -> String {
    format!("{:?}", checklist::load_all(conn))
}
fn sheets_json(sheets: &[Sheet]) -> J {
    sheets.iter().map(|s| json!({
        "種類": s.kind, "角サイズ": s.size, "ロット": s.lot, "提出日付": s.day, "依頼者": s.worker,
        "rows": s.rows.iter().map(|r| json!({"長さ": r.length, "LotNo": r.lots, "数量": r.count})).collect::<Vec<_>>(),
    })).collect()
}

impl Material {
    pub fn new(sync: Sync, door: Door, session: Session, about: J, out: Box<dyn Outside>) -> Self {
        Self { sync, door, session, about, out, work: Mutex::default() }
    }
    pub(super) fn cfg(&self) -> &Config {
        &self.sync.cfg
    }
    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// いまの作業(強制で止めるときの控え)
    pub fn work_now(&self) -> J {
        self.work().state.to_json()
    }
    /// 控えから作業を戻す。いま別の作業があれば戻さない
    pub fn put_back(&self, state: &J) -> bool {
        let mut work = self.work();
        let free = strip(&work.state.LOT).is_empty();
        if free {
            work.state = CalcState::from_json(state);
        }
        free
    }
    /// 前に止めたときの控えから、作業を戻す
    pub fn restore(&self, state: &J) {
        self.work().state = CalcState::from_json(state);
    }

    /// 道と受け方が合うか(合わないものは Python が 404・405 を返す)
    pub fn known(post: bool, path: &str) -> bool {
        const GET: [&str; 11] = ["api/calc", "api/checklist", "api/order", "api/order/history", "api/ribbon", "api/settings", "api/master/browse",
                                 "api/master/auth/state", "api/screen", "report/checklist", "report/order"];
        const POST: [&str; 33] = [
            "api/calc/clear", "api/calc/lot", "api/calc/order", "api/calc/input", "api/calc/run", "api/calc/restack", "api/calc/weight", "api/calc/burr",
            "api/calc/burr/transfer", "api/checklist/add", "api/checklist/clear-row", "api/checklist/clear", "api/order/build", "api/order/commit",
            "api/ribbon/import-lot", "api/settings", "api/settings/probe", "api/settings/group", "api/settings/group/reset", "api/settings/reset",
            "api/settings/import", "api/settings/distribution/export", "api/settings/distribution/reapply", "api/settings/distribution/remove",
            "api/master/row/save", "api/master/row/add", "api/master/row/delete", "api/master/table/create", "api/master/auth", "api/master/password",
            "api/screen/claim", "api/screen/release", "api/alive",
        ];
        if post { POST.contains(&path) } else { GET.contains(&path) }
    }

    /// `path` は入口(`/material/`)を除いた道。`arg` は `?名前=値`
    pub fn api(&self, post: bool, path: &str, arg: &dyn Fn(&str) -> String, body: &Body) -> Out {
        match path {
            "api/screen" => return (200, self.door.state(&arg("screen"))),
            "api/screen/claim" => return self.door.claim(&text(body, "screen"), body.get("takeover").is_some_and(truthy)),
            "api/screen/release" => {
                self.door.release(&text(body, "screen"));
                return (200, json!({"ok": true}));
            }
            _ => {}
        }
        let conn = self.sync.db();
        if ["api/calc", "api/checklist", "api/order"].iter().any(|p| path.starts_with(p)) {
            let mut work = self.work();
            let before = work.state.clone();
            let out = self.on_work(&conn, &mut work, path, body);
            if work.state != before {
                self.out.state_changed(&work.state.to_json());
            }
            return out;
        }
        match path.strip_prefix("api/master/") {
            Some(path) => self.master(&conn, path, arg, body),
            None => self.settings_api(&conn, post, path.trim_start_matches("api/"), body),
        }
    }

    fn on_work(&self, conn: &Connection, work: &mut Work, path: &str, body: &Body) -> Out {
        let state = &mut work.state;
        match path.trim_start_matches("api/") {
            "calc" => self.ok(state),
            "calc/clear" => {
                *state = CalcState::default();
                self.ok(state)
            }
            "calc/lot" => self.find_lot(conn, state, body),
            "calc/order" => self.load_order(conn, state, body),
            "calc/input" => self.set_input(state, body),
            "calc/run" => self.run(conn, state, |conn, state| must(calc_service::calculate(conn, state))),
            "calc/restack" => self.run(conn, state, |conn, state| must(calc_service::recalculate_from_stack(conn, state, None))),
            "calc/weight" => match lot::coil_weight(state) {
                Ok(kg) => {
                    state.単重再計算 = kg;
                    self.ok(state)
                }
                Err(missing) => self.refused(state, "missing_values", format!("指定項目に入力がありません({})", missing.join("、"))),
            },
            "calc/burr" => self.burr(conn, state, body, false),
            "calc/burr/transfer" => self.burr(conn, state, body, true),
            "checklist" => self.checklist(conn),
            "checklist/add" => self.add(conn, work, body),
            "checklist/clear-row" => match body.get("行番号").and_then(int_of) {
                None => no(400, "bad_row_no", "行番号が数字ではありません"),
                Some(n) => self.clear(conn, work, Some(n)),
            },
            "checklist/clear" => self.clear(conn, work, None),
            "order" => {
                let notice = if self.outdated(conn, &mut work.pending) { CHECKLIST_CHANGED } else { "" };
                let p = &work.pending;
                (200, json!({"ok": true, "sheets": sheets_json(&p.sheets), "worker": p.worker, "committed": p.committed, "notice": notice,
                             "by_lot": self.by_lot()}))
            }
            "order/build" => self.build(conn, &mut work.pending, body),
            "order/commit" => self.commit(conn, &mut work.pending),
            _ => (200, json!({"ok": true, "rows": order_sheet::recent(conn).iter().map(checklist::row_json).collect::<Vec<_>>()})),
        }
    }

    // -------------------------------------------------------------- 計算
    /// 画面に出すもの全部(差分ではない)
    fn view_of(&self, s: &CalcState, shape: Option<&ShapeView>) -> J {
        let texts = |all: Vec<(&'static str, &str)>, but: &[&str]| {
            all.into_iter().filter(|(k, _)| !but.contains(k)).map(|(k, v)| (k.to_string(), J::from(v))).collect::<Body>()
        };
        let mut result = texts(s.r.fields(), &["Re_積数_割"]);
        result.insert("リプラサイズ表示".into(), json!(must(ripla_size_label(&s.r.リプラサイズ))));
        result.insert("単重再計算".into(), json!(s.単重再計算));
        let made;
        let shape = match shape {
            Some(v) => v,
            None => {
                made = shape_view(&s.r.パレット種類, must(trunc(val_str(&s.r.最下部本数))));
                &made
            }
        };
        json!({
            "input": {"LOT": s.LOT, "検入数": s.検入数, "外径": s.外径, "積数": s.r.積数},
            "candidates": s.候補, "order": texts(s.order.fields(), &["出荷日"]), "result": result, "flags": s.flags, "messages": s.messages,
            "shape": {"kind": shape.kind, "bars": shape.bars}, "worker": self.cfg().worker(),
        })
    }
    fn ok(&self, s: &CalcState) -> Out {
        (200, json!({"ok": true, "view": self.view_of(s, None)}))
    }
    fn refused(&self, s: &CalcState, reason: &str, message: impl Into<String>) -> Out {
        with(no(422, reason, message), json!({"view": self.view_of(s, None)}))
    }

    /// ロットから受注番号の候補。打ち直したら前の結果は全部消す
    fn find_lot(&self, conn: &Connection, s: &mut CalcState, body: &Body) -> Out {
        let lot = lot::normalize_lot_no(&text(body, "LOT"));
        s.form_clear();
        s.LOT = lot;
        s.候補 = lot::find_order_numbers(conn, &s.LOT);
        let mut out = with(self.ok(s), json!({"candidates": s.候補}));
        if s.候補.is_empty() {
            out.1["message"] = json!(if s.LOT.is_empty() { "" } else { "そのロットに紐づく受注がありません" });
        }
        out
    }

    fn load_order(&self, conn: &Connection, s: &mut CalcState, body: &Body) -> Out {
        let given = text(body, "受注番号");
        let order_no = strip(&given);
        if order_no.is_empty() {
            return no(400, "no_order_no", "受注番号を選んでください");
        }
        s.soft_clear();
        let wanted = super::coil_results::wanted(&self.cfg().places());
        if !must(lot::load_into(conn, s, order_no, wanted, &|lot| self.out.find_lot(lot))) {
            return no(422, "order_not_found", format!("受注番号 {order_no} が仕掛受注にありません"));
        }
        self.ok(s)
    }

    /// 検入数・外径・積数。書式はここで整える(画面の側ではしない)
    fn set_input(&self, s: &mut CalcState, body: &Body) -> Out {
        let given = |key: &str| body.get(key).map(|v| strip(&py_str(v)).to_string());
        let (count, outer, stack) = (given("検入数"), given("外径"), given("積数"));
        for (key, raw) in [("検入数", &count), ("積数", &stack)] {
            // 小数は黙って切り捨てずに断る
            if let Some(raw) = raw.as_ref().filter(|r| is_numeric_str(r) && val_str(r).fract() != 0.0) {
                return self.refused(s, "not_integer", format!("{key}は整数で入力してください: {raw}"));
            }
        }
        if let Some(raw) = count.as_ref().filter(|r| is_numeric_str(r) && val_str(r) < 1.0) {
            return self.refused(s, "not_positive", format!("検入数には1以上を入れてください: {raw}"));
        }
        let whole = |raw: String| if is_numeric_str(&raw) { must(vba::int_text(val_str(&raw))) } else { String::new() };
        let before = (s.検入数.clone(), s.外径.clone());
        if let Some(raw) = count {
            s.検入数 = whole(raw);
        }
        if let Some(raw) = outer {
            s.外径 = if is_numeric_str(&raw) { must(vba::fmt_f(val_str(&raw), 2)) } else { String::new() };
        }
        // 変わったら前の結果は使えない。計算し直すまで積めないようにする
        if changed(&before.0, &s.検入数) || changed(&before.1, &s.外径) {
            let had = !blank(&s.r.台数) || !s.r.パレット種類.is_empty();
            s.clear_results(false);
            if had {
                s.note("検入数・外径が変わったので前の計算結果を消しました。「計算Start」で出し直してください");
            }
        }
        if let Some(raw) = stack {
            s.r.積数 = whole(raw);
        }
        self.ok(s)
    }

    /// 計算の前に、取り込み元と受注を確かめる。Ok は (知らせ, 世代)
    fn before_calc(&self, conn: &Connection, s: &mut CalcState) -> Result<(Vec<String>, String), Out> {
        let importing = |s: &CalcState| with(no(409, "importing", IMPORTING), json!({"view": self.view_of(s, None)}));
        if self.sync.is_importing() {
            return Err(importing(s));
        }
        let fresh = self.sync.freshness(conn);
        if fresh.importing {
            return Err(importing(s));
        }
        let mut notes = vec![];
        if !fresh.refreshed.is_empty() {
            notes.push(format!("{}。新しい値で計算しました", fresh.refreshed_note()));
        }
        if fresh.lot_changed() {
            notes.push("共有の仕掛台帳が更新されています。上の帯の「いま取り込む」で取り込めます".into());
        }
        match must(lot::refresh_order(conn, s)) {
            None => {
                s.clear_results(false);
                let message = format!("受注番号 {} が仕掛受注にありません(取り込み直しで無くなったようです)。LotNo から選び直してください", s.order.受注番号);
                s.note(message.clone());
                return Err(self.refused(s, "order_not_found", message));
            }
            Some(changed) if !changed.is_empty() => notes.push(changed),
            _ => {}
        }
        Ok((notes, self.sync.generation(conn)))
    }

    fn run(&self, conn: &Connection, s: &mut CalcState, calc: impl FnOnce(&Connection, &mut CalcState) -> CalcResult) -> Out {
        let (notes, generation) = match self.before_calc(conn, s) {
            Ok(v) => v,
            Err(refused) => return refused,
        };
        let done = calc(conn, s);
        // 知らせは断りの**前**に入れる(最後の断りが画面の見出しになる)
        for note in notes.into_iter().rev() {
            if !s.messages.contains(&note) {
                s.messages.insert(0, note);
            }
        }
        self.finish(s, done, generation, true)
    }

    fn finish(&self, s: &mut CalcState, done: CalcResult, generation: String, shaped: bool) -> Out {
        if !done.ok {
            let message = s.messages.last().cloned().unwrap_or_default();
            return with(no(422, &done.reason, message), json!({"view": self.view_of(s, shaped.then_some(&done.shape))}));
        }
        s.世代 = generation;
        (200, json!({"ok": true, "view": self.view_of(s, Some(&done.shape)), "total_ripla": done.total_ripla as i64}))
    }

    /// バリ揃え。`send` なら、出した積数と台数を本体へ送って計算し直す
    fn burr(&self, conn: &Connection, s: &mut CalcState, body: &Body, send: bool) -> Out {
        let count = |key: &str| must(trunc(body.get(key).map_or(0.0, |v| vba::val(&to_value(v))))) as i64;
        let got = must(burr_split::calculate(conn, s, count("上本数"), count("下本数")));
        if !got.ok {
            let why = if send { "上下の台数を出せません" } else { "上下の台数を出せません(単重・検入数・包装仕様を確認してください)" };
            return self.refused(s, &got.reason, why);
        }
        if send {
            must(burr_split::transfer(s, &got));
            let generation = self.sync.generation(conn);
            let done = must(calc_service::recalculate_from_stack(conn, s, Some(got.台数)));
            return self.finish(s, done, generation, false);
        }
        let n = |v: f64| json!(v as i64);
        with(self.ok(s), json!({"burr": {"上本数": n(got.上本数), "下本数": n(got.下本数), "残り検入数": n(got.残り検入数), "積数": n(got.積数),
                                         "上台数": n(got.上台数), "下台数": n(got.下台数), "台数": n(got.台数)}}))
    }

    // -------------------------------------------------------------- チェックリスト
    fn checklist(&self, conn: &Connection) -> Out {
        let rows = checklist::load_all(conn);
        let mut used: Vec<i64> = rows.iter().map(checklist::row_no).collect();
        used.sort_unstable();
        used.dedup();
        let line = self.cfg().line();
        (200, json!({"ok": true, "view": {
            "rows": rows.iter().map(checklist::row_json).collect::<Vec<_>>(), "used": used, "next_free": checklist::next_free(&rows), "max_rows": ROWS,
            "title": reports::checklist_title(&line), "line": line,
        }}))
    }

    /// いまの計算結果を1行として積む
    fn add(&self, conn: &Connection, work: &mut Work, body: &Body) -> Out {
        let s = &mut work.state;
        if blank(&s.r.台数) || s.台数値() < 1.0 {
            return no(422, "not_calculated", "先に計算してください");
        }
        // 計算のあとにマスタ・台帳が変わっていたら積まない
        if s.世代 != self.sync.generation(conn) {
            return no(409, "master_changed", "マスタ・台帳が計算のあとに変わりました。「計算Start」で計算し直してください");
        }
        let worker = self.cfg().worker();
        if worker.is_empty() {
            return no(422, "no_worker", NO_WORKER);
        }
        let row_no = match body.get("行番号").filter(|v| !v.is_null()) {
            Some(given) => match int_of(given) {
                Some(n) => n,
                None => return no(400, "bad_row_no", "行番号が数字ではありません"),
            },
            None => match checklist::next_free(&checklist::load_all(conn)) {
                Some(n) => n,
                None => return no(422, "checklist_full", format!("チェックリストが{ROWS}行埋まっています。発注票を作るか、行を消してください")),
            },
        };
        let rows = must(checklist::build_rows(s, &worker));
        if !(1..=ROWS).contains(&row_no) {
            return no(422, "row_out_of_range", format!("行番号は 1〜{ROWS} です: {row_no}"));
        }
        must(checklist::save_rows(conn, row_no, &rows, body.get("サイズ確定").is_some_and(truthy)));
        work.pending = Pending::default();
        with(self.checklist(conn), json!({"行番号": row_no}))
    }

    fn clear(&self, conn: &Connection, work: &mut Work, row_no: Option<i64>) -> Out {
        must(checklist::clear(conn, row_no));
        work.pending = Pending::default();
        self.checklist(conn)
    }

    // -------------------------------------------------------------- 発注票
    fn by_lot(&self) -> bool {
        self.cfg().own.load().get("order_by_lot") == Some(&J::Bool(true))
    }
    /// 作ってある票が、今のチェックリストから作ったものでなければ捨てて true
    fn outdated(&self, conn: &Connection, p: &mut Pending) -> bool {
        if p.sheets.is_empty() || p.from == mark_of(conn) {
            return false;
        }
        log::info(ORDER_LOG, "発注票を作ったあとにチェックリストが変わったので、票を捨てました");
        *p = Pending::default();
        true
    }

    /// チェックリストから発注票を組む。履歴の重なりは知らせるだけ
    fn build(&self, conn: &Connection, p: &mut Pending, body: &Body) -> Out {
        let worker = self.cfg().worker();
        if worker.is_empty() {
            return no(422, "no_worker", NO_WORKER);
        }
        let check = !body.get("確認済み").is_some_and(truthy);
        let before = self.by_lot();
        let by_lot = body.get("LOTで分ける").map_or(before, truthy);
        if by_lot != before {
            self.cfg().own.save(&[("order_by_lot", json!(by_lot))]);
        }
        let from = mark_of(conn);
        let got = must(order_sheet::build(conn, &self.cfg().own, &worker, check, by_lot));
        if !got.reason.is_empty() {
            let message = match got.reason {
                order_sheet::REASON_EMPTY => "チェックリストに、発注票にできる行がありません(コイル間がリプラ / LVS の行だけが対象です)",
                _ => "発注リストにないサイズが多すぎます(書き足せるのは4件までです)",
            };
            return with(no(422, got.reason, message), json!({"extra_lengths": got.extra}));
        }
        let out = json!({
            "ok": true, "sheets": sheets_json(&got.sheets), "extra_lengths": got.extra, "by_lot": by_lot, "history_unchecked": got.unchecked,
            "history_message": if got.unchecked { "発注の履歴を確かめられませんでした(2週間以内の重複を見ていません)" } else { "" },
            "duplicates": got.duplicates.iter().map(|d| json!({"LotNo": d.lot, "処理日": d.day, "担当者": d.worker, "サイズ": d.size, "数量": d.count,
                                                               "日数表示": d.when(), "message": d.message()})).collect::<Vec<_>>(),
        });
        *p = Pending { sheets: got.sheets, worker, committed: 0, from };
        (200, out)
    }

    /// 出した内容を履歴へ残す
    fn commit(&self, conn: &Connection, p: &mut Pending) -> Out {
        if self.outdated(conn, p) {
            return no(409, "checklist_changed", CHECKLIST_CHANGED);
        }
        if p.sheets.is_empty() {
            return no(422, "nothing_pending", "先に発注票を作ってください");
        }
        if p.committed != 0 {
            let message = format!("この発注票は記録済みです({} 件)。もう一度記録するときは、発注票を作り直してください", p.committed);
            return with(no(409, "already_committed", message), json!({"committed": p.committed}));
        }
        let n = must(order_sheet::commit(conn, &p.sheets, &p.worker)) as i64;
        p.committed = if n == 0 { -1 } else { n };
        (200, json!({"ok": true, "saved": n, "committed": p.committed}))
    }

    // -------------------------------------------------------------- 紙面
    pub fn report(&self, path: &str) -> (u16, String) {
        let conn = self.sync.db();
        if path == "report/checklist" {
            return (200, reports::checklist(&checklist::load_all(&conn), &self.cfg().line()));
        }
        let p = &mut self.work().pending;
        if self.outdated(&conn, p) {
            return (409, format!("<p>{CHECKLIST_CHANGED}</p>"));
        }
        if p.sheets.is_empty() {
            return (404, "<p>発注票がまだ作られていません。</p>".into());
        }
        (200, reports::order_sheets(&p.sheets))
    }

    // -------------------------------------------------------------- 帯
    /// 帯に出す事実。開くたびに取り込み元を軽く確かめる(担当者の名簿より先に。名簿も取り込み直すことがある)
    pub fn ribbon(&self, conn: &Connection) -> J {
        let fresh = self.sync.freshness(conn);
        let importing = fresh.reason == "importing";
        let worker = self.cfg().worker();
        json!({
            "display_name": self.about["display_name"], "version_label": self.about["version_label"], "line": self.cfg().line(), "lines": LINES,
            "workers": staff::choices(conn, &self.cfg().known.workers, &worker), "worker": worker,
            "imported_at": self.sync.imported_at(conn), "checked_at": self.sync.checked_at(conn),
            "stale": !fresh.reason.is_empty() && !importing, "stale_why": if importing { "" } else { fresh.message() }, "importing": fresh.importing,
            "lot_changed": fresh.lot_changed(), "lot_note": if fresh.lot_changed() { "共有の仕掛台帳が更新されています" } else { "" },
            "refreshed": fresh.refreshed_note(),
        })
    }
    /// 帯の「いま取り込む」(仕掛台帳は大きいので、変わっていても自動では取り込まない)
    pub(super) fn import_lot(&self, conn: &Connection) -> Out {
        if self.sync.is_importing() {
            return with(no(409, "importing", "取り込み中です。終わってからもう一度押してください"), json!({"ribbon": self.ribbon(conn)}));
        }
        let tables = self.sync.reimport_lot(conn);
        let failed: Vec<String> = tables.iter().filter(|t| !t.ok).map(|t| format!("{}: {}", t.table, t.error)).collect();
        (200, json!({"ok": all_ok(&tables), "tables": Sync::view(&tables), "message": failed.join(" / "), "ribbon": self.ribbon(conn)}))
    }

    // -------------------------------------------------------------- マスタ管理
    fn auth_state(&self) -> J {
        let left = self.session.remains();
        json!({"open": left.is_some(), "remains": left.unwrap_or(0), "custom": self.out.password_custom()})
    }
    fn admin<T>(&self, conn: &Connection, work: impl FnOnce(&Admin) -> T) -> T {
        work(&Admin { sync: &self.sync, session: &self.session, conn, auth: &|| self.auth_state() })
    }
    /// 設定の画面の最初の描画ぶん(共有には触らない)
    pub fn master_frame(&self, conn: &Connection) -> J {
        self.admin(conn, |a| a.frame())
    }

    fn master(&self, conn: &Connection, path: &str, arg: &dyn Fn(&str) -> String, body: &Body) -> Out {
        let ask = Ask { table: text(body, "table"), query: text(body, "q"), sort: text(body, "sort"), sort_dir: text(body, "sort_dir") };
        let values = || body.get("values").and_then(J::as_object).cloned().unwrap_or_default();
        let key = || to_value(body.get("key").unwrap_or(&J::Null));
        let write = |done: Result<String, No>| self.admin(conn, |a| match done {
            Ok(message) => (200, a.browse(&ask, &message)),
            Err(no) => with((no.status(), a.browse(&ask, "")), json!({"error": {"code": no.reason, "message": no.message}})),
        });
        let state = |out: Out| with(out, json!({"auth": self.auth_state()}));
        match path {
            "browse" => {
                let ask = Ask { table: arg("table"), query: arg("q"), sort: arg("sort"), sort_dir: arg("sort_dir") };
                (200, self.admin(conn, |a| a.browse(&ask, "")))
            }
            "row/save" => write(self.admin(conn, |a| a.save(&ask.table, key(), &values()))),
            "row/add" => write(self.admin(conn, |a| a.add(&ask.table, &values()))),
            "row/delete" => write(self.admin(conn, |a| a.delete(&ask.table, key()))),
            "table/create" => write(self.admin(conn, |a| a.create(&ask.table))),
            "auth/state" => state((200, json!({"ok": true}))),
            "auth" => {
                if body.get("close").is_some_and(truthy) {
                    self.session.close();
                    return state((200, json!({"ok": true, "message": "認証を閉じました"})));
                }
                let given = text(body, "password");
                if given.is_empty() {
                    return state(no(400, "no_password", "パスワードを入れてください"));
                }
                if !self.out.password_ok(&given) {
                    log::warn("coil_tool.admin_session", "マスタ編集の認証に失敗しました");
                    return state(no(403, "wrong_password", "パスワードが違います"));
                }
                self.session.open();
                state((200, json!({"ok": true, "message": "マスタを直せるようになりました"})))
            }
            _ => match self.out.change_password(&text(body, "current"), &text(body, "new"), &text(body, "confirm")) {
                Err((reason, message)) => state(no(422, &reason, message)),
                Ok(message) => {
                    // 変えたら閉める。打ち間違えていても、次に入るときに気づける
                    self.session.close();
                    state((200, json!({"ok": true, "message": format!("{message}もう一度入れてください。")})))
                }
            },
        }
    }
}
