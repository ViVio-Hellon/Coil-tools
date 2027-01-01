//! 管理者以外停止モード(統3。元: `common/remote_stop.py`。決まりの理由はそちらの説明)。
//!
//! 共有の梱包資材マスタのフォルダの `管理者以外停止\コイル梱包ツール\` に、小さな JSON を置いて伝え合う:
//! `お願い.json` は管理者の PC だけが、`稼働中\<PC>__<ID>__<pid>.json` は動いているプロセスが自分のぶんだけ書く。
//! **読めないときは「お願いは無い」にしない**(見張りは前の判断のまま。上書きもしない)

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use serde_json::{json, Map, Value as J};
use unicode_normalization::UnicodeNormalization;

use super::screens::{add_new, cut, fields, names};
use crate::log;
use crate::logs::names_in;
use crate::pena::truthy;
use crate::pyjson::{dumps_indent, py_str};
use crate::pynum::{is_space, py_float, strip, Value};
use crate::pyos::os_error;
use crate::shared_lock;
use crate::source_db;
use crate::sqlite_toolkit::Row;

const LOG: &str = "coil_packing_tools.remote_stop";
const ACCESS_TABLE: &str = "アクセス権限";

/// 保存していない入力・処理中の PC を待つ長さ。過ぎたら強制で止める
pub const GRACE_SEC: f64 = 300.0;
/// お願いの期限。解除を忘れても、ここで自動で解除する
pub const EXPIRE_SEC: f64 = 3600.0;
/// 期限のこの手前からは、共有フォルダの時計で確かめる
const CLOCK_CHECK_SEC: f64 = 900.0;
/// 何も残っていない PC でも、帯を見せてから止めるまでの間
pub const NOTICE_SEC: f64 = 30.0;
pub const POLL: Duration = Duration::from_secs(5);
const BEAT_SEC: f64 = 60.0;
const STALE_SEC: f64 = 180.0;
/// この間に問い合わせてきた画面は「居るかもしれない」/ 答えが新しいとみなす長さ
const PAGE_REMEMBER_SEC: f64 = 600.0;
const REPORT_FRESH_SEC: f64 = 75.0;
pub const WAITING_SCREEN: &str = "統合画面の確認(保存していない入力があるか)を待っています";

const STATE_LABELS: [(&str, &str); 5] = [
    ("running", "動いています"),
    ("notice", "お願いを受けました(まもなく止まります)"),
    ("waiting", "利用者を待っています"),
    ("stopped", "止まりました"),
    ("forced", "強制で止めました"),
];

/// 置き場所・照合(ほかの持ち主に聞くもの)
pub trait Site: Send + Sync {
    /// 共有の梱包資材マスタのフォルダ
    fn master_dir(&self) -> PathBuf;
    /// 梱包資材マスタのファイル
    fn master_db(&self) -> Option<PathBuf>;
    /// 管理者パスワードの照合
    fn password_ok(&self, given: &str) -> bool;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub message: String,
    pub reason: &'static str,
}
impl Outcome {
    pub fn to_json(&self) -> J {
        json!({"ok": self.ok, "message": self.message, "reason": self.reason})
    }
}
fn no(reason: &'static str, message: impl Into<String>) -> Outcome {
    Outcome { ok: false, message: message.into(), reason }
}
fn yes(message: impl Into<String>) -> Outcome {
    Outcome { ok: true, message: message.into(), reason: "" }
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

// ------------------------------------------------------------------ 値の読み方
/// Python の `float(x)`
fn number(v: Option<&J>) -> Option<f64> {
    match v? {
        J::Number(n) => n.as_f64(),
        J::String(s) => py_float(s),
        J::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}
/// Python の `float(x or 0)`
fn number_or_0(v: Option<&J>) -> Option<f64> {
    if v.is_some_and(truthy) { number(v) } else { Some(0.0) }
}
/// `x or 既定`
fn or<'a>(v: &'a J, key: &str, other: &'a str) -> String {
    v.get(key).filter(|x| truthy(x)).map_or_else(|| other.into(), py_str)
}
pub(super) fn local(at: f64, form: &str) -> String {
    let when = (at.is_finite() && at.abs() < 1e11).then(|| DateTime::from_timestamp_micros((at * 1e6).floor() as i64)).flatten();
    when.map_or("?".into(), |t| t.with_timezone(&Local).format(form).to_string())
}

pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (strip(a), strip(b));
    let fold = |t: &str| t.to_lowercase().replace('ß', "ss");
    !a.is_empty() && fold(a) == fold(b)
}
/// ファイル名に使えない字と空白の並びを _ に
fn safe(text: &str) -> String {
    let mut out = String::new();
    let mut bad = false;
    for c in text.chars() {
        let now = "\\/:*?\"<>|".contains(c) || is_space(c);
        match (now, bad) {
            (false, _) => out.push(c),
            (true, false) => out.push('_'),
            _ => {}
        }
        bad = now;
    }
    if out.is_empty() { "不明".into() } else { out }
}

// ------------------------------------------------------------------ 読み書き
/// たまたま読めない(書いている最中・掴まれている)ときの読み直し
const READ_RETRY: [Duration; 4] = [Duration::ZERO, Duration::from_millis(200), Duration::from_millis(500), Duration::from_secs(1)];

fn read_once(path: &Path) -> Result<Option<Map<String, J>>, String> {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8(b).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(os_error(&e, path)),
    };
    match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(J::Object(o)) => Ok(Some(o)),
        Ok(_) => Err("中身が JSON のまとまりではありません".into()),
        Err(e) => Err(e.to_string()),
    }
}
/// **無いと確かめられたときだけ** None。読めなければ理由
fn read_json(path: &Path, retry: bool) -> Result<Option<J>, String> {
    let mut last = String::new();
    for wait in &READ_RETRY[..if retry { READ_RETRY.len() } else { 1 }] {
        std::thread::sleep(*wait);
        match read_once(path) {
            Ok(found) => return Ok(found.map(J::Object)),
            Err(why) => last = why,
        }
    }
    Err(format!("{}: {last}", path.display()))
}
/// 丸ごと書いてから入れ替える(書きかけを読ませない)
pub fn write_json(path: &Path, data: &J) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!("{name}.{}.tmp", std::process::id()));
    let run = || -> std::io::Result<()> {
        crate::pyos::make_dirs(path.parent().unwrap_or(Path::new("")))?;
        crate::pyos::write_text(&tmp, &dumps_indent(data, 2))?;
        crate::pyos::rename(&tmp, path)
    };
    run().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        os_error(&e, path)
    })
}
fn write_said(path: &Path, data: &J, warn: bool) -> bool {
    write_json(path, data).map_err(|why| {
        let text = format!("管理者以外停止のファイルを書けませんでした({}): {why}", path.display());
        if warn { log::warn(LOG, &text) } else { log::debug(LOG, &text) }
    }).is_ok()
}

// ------------------------------------------------------------------ アクセス権限
fn norm(v: &Value) -> String {
    let text: String = if *v == Value::Null { String::new() } else { v.py_str().nfkc().collect() };
    strip(&text).into()
}
pub fn has_administrator(rights: &Value) -> bool {
    norm(rights).split(|c: char| is_space(c) || ",、;；|｜/／".contains(c)).any(|t| t.to_lowercase() == "administrator")
}
fn enabled(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Int(_) | Value::Float(_) | Value::Bool(_) => v.truthy(),
        v => !["", "0", "false", "no", "いいえ", "無効", "off"].contains(&norm(v).to_lowercase().as_str()),
    }
}
/// この行がこの端末に効くか。**ログインID も PC名 も空の行は誰にも効かせない**
pub fn rule_matches(row: &Row, pc: &str, login: &str) -> bool {
    let of = |k: &str| row.0.iter().find(|(n, _)| n == k).map_or(&Value::Null, |(_, v)| v);
    let (id, at) = (norm(of("ログインID")), norm(of("PC名")));
    enabled(of("有効")) && !(id.is_empty() && at.is_empty()) && (id.is_empty() || same(&id, login)) && (at.is_empty() || same(&at, pc))
}

// ------------------------------------------------------------------ 本体
pub struct Me {
    pub pc: String,
    pub login: String,
    pub kind: String,
    pub mode: String,
    pub version: String,
}

/// 見張りの様子
#[derive(Clone, Default)]
struct Watch {
    state: &'static str,
    detail: String,
    request: Option<J>,
    received_at: f64,
    deadline: f64,
    notice_until: f64,
    stopping: bool,
    last_beat: f64,
    beat_failing: bool,
}

/// 画面の名乗り → (最後に問い合わせた時刻, 答え)
type Report = (f64, Vec<String>, Vec<J>);
#[derive(Default)]
struct Pages {
    seen: Vec<(String, f64)>,
    reports: Vec<(String, Report)>,
}

pub struct RemoteStop {
    site: Box<dyn Site>,
    pub me: Me,
    started_at: f64,
    expired: Mutex<HashSet<String>>,
    pages: Mutex<Pages>,
    notes: Mutex<Vec<String>>,
    /// 見張りが使う(共有を読むあいだ握る)
    watch: Mutex<Watch>,
    /// 画面に答える写し(共有が遅くても待たない)
    shown: Mutex<Watch>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn expires_at(req: &J) -> f64 {
    number(req.get("expires_at")).or_else(|| number_or_0(req.get("created_at")).map(|at| at + EXPIRE_SEC)).unwrap_or(0.0)
}
/// 「誰が・いつ・何のために」と自動で解除する時刻
pub fn describe(req: &J) -> String {
    let when = number_or_0(req.get("created_at")).map_or("?".into(), |at| local(at, "%m/%d %H:%M"));
    format!("{}({}) が {when} に出しました: {}(解除し忘れても {} に自動で解除)", or(req, "by_pc", "?"), or(req, "by_login", "?"),
            or(req, "reason", "更新のため"), local(expires_at(req), "%H:%M"))
}

impl RemoteStop {
    pub fn new(site: Box<dyn Site>, me: Me) -> Self {
        let start = Watch { state: "running", ..Watch::default() };
        Self { site, me, started_at: now(), expired: Mutex::default(), pages: Mutex::default(), notes: Mutex::default(),
               watch: Mutex::new(start.clone()), shown: Mutex::new(start) }
    }

    fn folder(&self) -> PathBuf {
        self.site.master_dir().join("管理者以外停止").join("コイル梱包ツール")
    }
    fn request_path(&self) -> PathBuf {
        self.folder().join("お願い.json")
    }
    fn presence_dir(&self) -> PathBuf {
        self.folder().join("稼働中")
    }
    fn reachable(&self) -> bool {
        self.site.master_dir().is_dir()
    }

    /// 出ているお願い(**期限は見ない**)
    fn read_active(&self, retry: bool) -> Result<Option<J>, String> {
        Ok(read_json(&self.request_path(), retry)?.filter(|d| d.get("active").is_some_and(truthy)))
    }
    /// いまのお願い。無い・解除済み・期限切れなら None。読めなければ理由
    fn read_request(&self, retry: bool) -> Result<Option<J>, String> {
        let Some(data) = self.read_active(retry)? else { return Ok(None) };
        if !self.is_expired(&data, now()) {
            return Ok(Some(data));
        }
        if held(&self.expired).insert(or(&data, "id", "")) {
            log::warn(LOG, &format!("管理者以外停止のお願いは期限({}分)で自動で解除されました: {}", EXPIRE_SEC / 60.0, describe(&data)));
        }
        Ok(None)
    }
    /// 起動してよいか。止めるなら理由の文。お願いを出した PC は止めない(そこで確かめて解除する)。
    /// **読めないときは止めない**(共有に届かないだけで、全員が起動できなくなるのを避ける)
    pub fn startup_block(&self, show_sec: u64) -> Option<String> {
        if !self.reachable() {
            return None;
        }
        let req = match self.read_request(true) {
            Ok(req) => req?,
            Err(why) => {
                log::warn(LOG, &format!("管理者以外停止のお願いを確かめられないまま起動します: {why}"));
                return None;
            }
        };
        let told = describe(&req);
        if same(&self.me.pc, &or(&req, "by_pc", "")) {
            log::info(LOG, &format!("管理者以外停止のお願いが出ていますが、お願いを出した PC なので起動します: {told}"));
            return None;
        }
        log::warn(LOG, &format!("管理者以外停止モード中のため起動しません: {told}"));
        Some(format!("管理者が更新のためコイル梱包ツールを止めています(管理者以外停止モード)。更新が終わるまで起動できません。\n{told}\n\
                      この画面は {show_sec}秒後に閉じます。しばらくしてから起動し直してください。\n\
                      (管理者へ: お願いを出した PC で解除できないときは、{} を別の名前に変えると解除できます)", self.request_path().display()))
    }
    /// お願いを書いてからの秒数を、共有フォルダの時計で
    fn shared_age(&self) -> Option<f64> {
        let written = std::fs::metadata(self.request_path()).and_then(|m| m.modified()).ok()?;
        let shared = shared_lock::clock(&self.folder())?;
        Some(shared_lock::epoch(shared) - shared_lock::epoch(written))
    }
    fn is_expired(&self, req: &J, now: f64) -> bool {
        let end = expires_at(req);
        if now < end - CLOCK_CHECK_SEC {
            return false;
        }
        let first = ["renewed_at", "created_at"].into_iter().find(|k| req.get(*k).is_some_and(truthy));
        let written = first.and_then(|k| number(req.get(k))).unwrap_or(0.0);
        let span = if written != 0.0 { end - written } else { EXPIRE_SEC };
        self.shared_age().map_or(now >= end, |age| age >= span)
    }

    // -------------------------------------------------------------- お願いを出す・延ばす・解除する
    fn access_rows(&self) -> Result<Vec<Row>, String> {
        let path = self.site.master_db().ok_or_else(|| format!("梱包資材マスタのファイルが見つかりません: {}", self.site.master_dir().display()))?;
        let sql = format!("SELECT \"ログインID\", \"PC名\", \"権限\", \"有効\" FROM \"{ACCESS_TABLE}\"");
        let mut last = String::new();
        for wait in READ_RETRY {
            std::thread::sleep(wait);
            match source_db::read_query(&path, &sql, &[]) {
                Ok(rows) => return Ok(rows),
                Err(why) if why.to_lowercase().contains("no such table") => return Ok(vec![]),
                Err(why) => last = why,
            }
        }
        Err(last)
    }
    fn can_issue(&self, password: &str) -> Result<(), Outcome> {
        if !self.site.password_ok(password) {
            return Err(no("wrong_password", "管理者パスワードが違います。"));
        }
        let rows = self.access_rows().map_err(|why| no("rules_unreadable", format!("アクセス権限を読めないので確かめられません(共有の梱包資材マスタ): {why}")))?;
        let (pc, login) = (&self.me.pc, &self.me.login);
        let right = |r: &Row| r.0.iter().find(|(n, _)| n == "権限").is_some_and(|(_, v)| has_administrator(v));
        if !rows.iter().any(|r| rule_matches(r, pc, login) && right(r)) {
            return Err(no("not_administrator", format!("この端末({pc} / {login})のアクセス権限に Administrator がありません。\
                                                        管理者以外停止モードは Administrator の端末からだけ使えます。")));
        }
        if !self.reachable() {
            return Err(no("no_folder", format!("共有の梱包資材マスタのフォルダに届きません: {}(お願いはそのフォルダに置きます)", self.site.master_dir().display())));
        }
        Ok(())
    }
    pub fn issue(&self, password: &str, reason: &str) -> Outcome {
        self.try_issue(password, reason).unwrap_or_else(|no| no)
    }
    fn try_issue(&self, password: &str, reason: &str) -> Result<Outcome, Outcome> {
        self.can_issue(password)?;
        let current = self.read_request(true).map_err(|why| no("unreadable", format!("いまのお願いを読めないので出しません(上書きしないため): {why}")))?;
        if let Some(current) = current {
            return Err(no("already_active", format!("もうお願いが出ています。{}", describe(&current))));
        }
        let (at, id) = (now(), uuid::Uuid::new_v4().simple().to_string());
        let reason = cut(strip(reason), 200);
        let data = json!({"active": true, "id": id, "by_pc": self.me.pc, "by_login": self.me.login,
                          "reason": if reason.is_empty() { "更新のため" } else { &reason }, "created_at": at, "grace_sec": GRACE_SEC as i64,
                          "version": self.me.version, "expires_at": at + EXPIRE_SEC});
        if !write_said(&self.request_path(), &data, true) {
            return Err(no("write_failed", format!("お願いを書けませんでした: {}", self.request_path().display())));
        }
        // 書いたものを読み直す。ほかの管理者がほぼ同時に出すと、あとから書いた方が残る
        let written = self.read_request(true).unwrap_or_else(|_| Some(data.clone()));
        if written.as_ref().is_none_or(|w| w.get("id") != data.get("id")) {
            let other = written.as_ref().map_or("(取り下げられています)".into(), describe);
            log::warn(LOG, &format!("管理者以外停止のお願いを出しましたが、ほかのお願いに置き換わりました: {other}"));
            return Err(no("already_active", format!("ほかの管理者がほぼ同時にお願いを出したので、そちらが残りました。{other} この PC も止める側になります。\
                                                     続けるなら、出した管理者と相談してください。")));
        }
        log::warn(LOG, &format!("管理者以外停止のお願いを出しました: {}", describe(&data)));
        self.forget_old_answers();
        Ok(yes(format!("お願いを出しました。ほかの PC は保存していない入力・処理中が無ければまもなく止まり、残っていても {}分で強制で止まります。", GRACE_SEC / 60.0)))
    }
    pub fn clear(&self, password: &str) -> Outcome {
        self.try_clear(password).unwrap_or_else(|no| no)
    }
    fn try_clear(&self, password: &str) -> Result<Outcome, Outcome> {
        self.can_issue(password)?;
        let current = self.read_request(true).map_err(|why| no("unreadable", format!("いまのお願いを読めないので解除しません: {why}")))?;
        let Some(mut done) = current else {
            return Err(no("not_active", if self.read_active(true).is_ok_and(|a| a.is_some()) {
                format!("お願いは期限({}分)で自動で解除されています。", EXPIRE_SEC / 60.0)
            } else {
                "お願いは出ていません。".into()
            }));
        };
        let (pc, login) = (&self.me.pc, &self.me.login);
        for (k, v) in [("active", json!(false)), ("cleared_at", json!(now())), ("cleared_by_pc", json!(pc)), ("cleared_by_login", json!(login))] {
            done[k] = v;
        }
        if !write_said(&self.request_path(), &done, true) {
            return Err(no("write_failed", format!("解除を書けませんでした: {}", self.request_path().display())));
        }
        log::warn(LOG, &format!("管理者以外停止を解除しました({pc} / {login})。ほかの PC も起動できます"));
        self.forget_old_answers();
        Ok(yes("解除しました。ほかの PC も起動できます。"))
    }
    pub fn extend(&self, password: &str) -> Outcome {
        self.try_extend(password).unwrap_or_else(|no| no)
    }
    fn try_extend(&self, password: &str) -> Result<Outcome, Outcome> {
        self.can_issue(password)?;
        let current = self.read_request(true).map_err(|why| no("unreadable", format!("いまのお願いを読めないので延ばしません: {why}")))?;
        let Some(mut data) = current else {
            return Err(no("not_active", "お願いは出ていません(期限で解除されたなら、もう一度出してください)。"));
        };
        let (at, pc, login) = (now(), &self.me.pc, &self.me.login);
        for (k, v) in [("expires_at", json!(at + EXPIRE_SEC)), ("renewed_at", json!(at)), ("renewed_by_pc", json!(pc)), ("renewed_by_login", json!(login))] {
            data[k] = v;
        }
        if !write_said(&self.request_path(), &data, true) {
            return Err(no("write_failed", format!("延長を書けませんでした: {}", self.request_path().display())));
        }
        log::warn(LOG, &format!("管理者以外停止のお願いを延ばしました({pc} / {login}): {}", describe(&data)));
        Ok(yes(format!("延ばしました。{} に自動で解除されます。", local(at + EXPIRE_SEC, "%H:%M"))))
    }
    fn presence_files(&self) -> Vec<PathBuf> {
        let dir = self.presence_dir();
        names_in(&dir).iter().filter(|n| n.ends_with(".json")).map(|n| dir.join(n)).collect()
    }
    /// 止まった・古い答えを片付ける(**読めたものだけ**)
    fn forget_old_answers(&self) {
        for path in self.presence_files() {
            let Ok(Some(data)) = read_json(&path, false) else { continue };
            let Some(beat) = number_or_0(data.get("beat_at")) else { continue };
            if matches!(data["state"].as_str(), Some("stopped" | "forced")) || now() - beat > STALE_SEC * 10.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// 管理者の画面: いまのお願いと、各 PC の様子
    pub fn overview(&self) -> J {
        let mut out = json!({"available": false, "why": "", "request": null, "request_text": "", "unreadable": "", "expired_text": "",
                             "expire_min": (EXPIRE_SEC / 60.0) as i64, "pcs": [], "me_pc": self.me.pc, "me_login": self.me.login, "folder": "", "grace_sec": GRACE_SEC as i64});
        if !self.reachable() {
            out["why"] = json!(format!("共有の梱包資材マスタのフォルダに届きません: {}", self.site.master_dir().display()));
            return out;
        }
        out["available"] = json!(true);
        out["folder"] = json!(self.folder().display().to_string());
        let found = self.read_request(false).and_then(|r| match r {
            Some(r) => Ok((Some(r), None)),
            None => Ok((None, self.read_active(false)?)),
        });
        let request = match found {
            Ok((request, stale)) => {
                if let Some(stale) = stale {
                    out["expired_text"] = json!(format!("前のお願いは期限({}分)で自動で解除されました({})", EXPIRE_SEC / 60.0, describe(&stale)));
                }
                request
            }
            Err(why) => {
                out["unreadable"] = json!(format!("お願いのファイルを読めません: {why}"));
                None
            }
        };
        if let Some(r) = &request {
            out["request_text"] = json!(describe(r));
            out["request"] = r.clone();
        }
        let id = request.as_ref().and_then(|r| r.get("id")).filter(|i| truthy(i)).cloned();
        let by = request.as_ref().and_then(|r| r.get("by_pc")).map_or(String::new(), py_str);
        let pcs: Vec<J> = self.presence_files().iter().filter_map(|path| one_pc(path, id.as_ref(), &by)).collect();
        out["pcs"] = json!(pcs);
        out
    }

    /// stop.bat・`--stop` を断る理由。**読めなければ断らない**(止める道を閉じない)
    pub fn stop_refusal(&self) -> Option<String> {
        let req = if self.reachable() { self.read_request(true).ok()?? } else { return None };
        Some(format!("管理者以外停止モード中のため、stop.bat(ランチャーの「全 PC で止める」)は使いません。解除してから使ってください({})", describe(&req)))
    }

    // -------------------------------------------------------------- 画面の答え(保存していない入力)
    pub fn page_seen(&self, page: &str, now: f64) {
        if page.is_empty() {
            return;
        }
        let (page, mut p) = (cut(page, 64), held(&self.pages));
        match p.seen.iter_mut().find(|(k, _)| *k == page) {
            Some(x) => x.1 = now,
            None => p.seen.push((page, now)),
        }
    }
    pub fn page_gone(&self, page: &str) {
        let (page, mut p) = (cut(page, 64), held(&self.pages));
        p.seen.retain(|(k, _)| *k != page);
        p.reports.retain(|(k, _)| *k != page);
    }
    pub fn report(&self, page: &str, labels: &[J], values: &[J], now: f64) {
        if page.is_empty() {
            return;
        }
        self.page_seen(page, now);
        let (page, said) = (cut(page, 64), (now, names(labels), fields(values)));
        let mut p = held(&self.pages);
        match p.reports.iter_mut().find(|(k, _)| *k == page) {
            Some(x) => x.1 = said,
            None => p.reports.push((page, said)),
        }
    }
    /// 開いている画面の、保存していない入力。黙った画面は「前の答え」か「待っている」(残りなしと取り違えない)
    pub fn screens_left(&self, now: f64) -> Vec<String> {
        let (mut out, mut waiting) = (vec![], false);
        let p = held(&self.pages);
        for (page, _) in p.seen.iter().filter(|(_, at)| now - at <= PAGE_REMEMBER_SEC) {
            match p.reports.iter().find(|(k, _)| k == page).map(|(_, r)| r) {
                Some((at, names, _)) if now - at <= REPORT_FRESH_SEC || !names.is_empty() => {
                    for n in names {                            // ここは1つの画面の中でも重ねない
                        if !out.contains(n) {
                            out.push(n.clone());
                        }
                    }
                }
                _ => waiting = true,
            }
        }
        if waiting && out.is_empty() {
            out.push(WAITING_SCREEN.into());
        }
        out
    }
    /// 画面が最後に答えた (名前, 打っていた値)
    pub fn screen_values(&self) -> (Vec<String>, Vec<J>) {
        let p = held(&self.pages);
        let mut names = vec![];
        p.reports.iter().for_each(|(_, r)| add_new(&mut names, &r.1));
        (names, p.reports.iter().flat_map(|(_, r)| r.2.clone()).collect())
    }
    fn forget_reports(&self) {
        held(&self.pages).reports.clear();
    }

    // -------------------------------------------------------------- 画面に出す一言
    pub fn note(&self, message: &str) {
        let mut notes = held(&self.notes);
        if !notes.iter().any(|n| n == message) {
            notes.push(message.into());
        }
    }
    pub fn notes(&self) -> Vec<String> {
        held(&self.notes).clone()
    }
    pub fn notes_seen(&self, shown: &[String]) {
        held(&self.notes).retain(|n| !shown.contains(n));
    }

    // -------------------------------------------------------------- 見張り
    fn presence_path(&self) -> PathBuf {
        self.presence_dir().join(format!("{}__{}__{}.json", safe(&self.me.pc), safe(&self.me.login), std::process::id()))
    }
    fn beat(&self, w: &mut Watch, now: f64, force: bool) {
        if (!force && now - w.last_beat < BEAT_SEC) || !self.reachable() {
            return;
        }
        w.last_beat = now;
        let id = w.request.as_ref().and_then(|r| r.get("id")).cloned().unwrap_or(json!(""));
        let ok = write_said(&self.presence_path(), &json!({
            "pc": self.me.pc, "login": self.me.login, "pid": std::process::id(), "kind": self.me.kind, "mode": self.me.mode, "version": self.me.version,
            "started_at": self.started_at, "beat_at": now, "state": w.state, "detail": w.detail, "request_id": id}), !w.beat_failing);
        // 書けないあいだは記録をためない(最初の1回と、直ったときだけ)
        if !ok && !w.beat_failing {
            log::warn(LOG, &format!("管理者以外停止の知らせを共有に書けません(書けるようになるまで記録しません): {}", self.presence_path().display()));
        } else if ok && w.beat_failing {
            log::info(LOG, "管理者以外停止の知らせを共有に書けるようになりました");
        }
        w.beat_failing = !ok;
    }

    /// 1回ぶん見る。**真なら、呼んだ側が止める**(1度だけ真になる)
    pub fn tick(&self, now: f64, mono: f64, busy: &dyn Fn() -> Vec<String>, before_force: &dyn Fn() -> Vec<String>) -> bool {
        let mut w = held(&self.watch);
        if w.stopping {
            return false;
        }
        self.step(&mut w, now, mono, busy, before_force);
        *held(&self.shown) = w.clone();
        w.stopping
    }
    fn step(&self, w: &mut Watch, now: f64, mono: f64, busy: &dyn Fn() -> Vec<String>, before_force: &dyn Fn() -> Vec<String>) {
        let found = if self.reachable() { self.read_request(true) } else { Ok(w.request.clone()) };
        let request = found.unwrap_or_else(|why| {
            log::debug(LOG, &format!("管理者以外停止のお願いを読めません(前の判断のまま): {why}"));
            w.request.clone()
        }).filter(|r| !same(&self.me.pc, &r.get("by_pc").map_or(String::new(), py_str)));      // お願いを出した PC は止めない
        let Some(request) = request else {
            if let Some(old) = w.request.take() {
                if held(&self.expired).contains(&or(&old, "id", "")) {
                    self.note(&format!("停止のお願いは期限({}分)で自動で解除されました。そのまま使えます。", EXPIRE_SEC / 60.0));
                } else {
                    log::info(LOG, "管理者以外停止のお願いが取り下げられました。止めずに続けます");
                    self.note("管理者が停止のお願いを取り下げました。そのまま使えます。");
                }
                self.forget_reports();
            }
            w.state = "running";
            w.detail.clear();
            self.beat(w, now, false);
            return;
        };
        if w.request.as_ref().is_none_or(|old| old.get("id") != request.get("id")) {
            self.forget_reports();
            w.received_at = now;
            w.deadline = now + request.get("grace_sec").filter(|g| truthy(g)).and_then(|g| number(Some(g))).unwrap_or(GRACE_SEC);
            w.notice_until = now + NOTICE_SEC;
            log::warn(LOG, &format!("管理者以外停止のお願いを受けました: {}", describe(&request)));
            w.request = Some(request);
            *held(&self.shown) = w.clone();                     // 帯をすぐ出せるように
        }
        let mut left = self.screens_left(mono);
        left.extend(busy());
        // 何も残っていなければ止める。帯を見せる間は待つ(利用者を待っていたあとなら、帯はもう見えている)
        let (state, detail) = if left.is_empty() && (now >= w.notice_until || w.state == "waiting") {
            ("stopped", "保存していない入力・実行中の処理が無いので止めました".to_string())
        } else if now >= w.deadline {
            let saved = before_force();
            let mut detail = format!("{}分たっても止まらないので強制で止めました", ((w.deadline - w.received_at) / 60.0).round_ties_even());
            if !left.is_empty() {
                detail += &format!("(残っていたもの: {})", left.join("、"));
            }
            if !saved.is_empty() {
                detail += &format!("。控えに残しました: {}", saved.join("、"));
            }
            ("forced", detail)
        } else {
            w.state = if left.is_empty() { "notice" } else { "waiting" };
            w.detail = left.join("、");
            return self.beat(w, now, true);
        };
        w.state = state;
        w.stopping = true;
        log::warn(LOG, &format!("管理者以外停止: {detail}"));
        w.detail = detail;
        self.beat(w, now, true);
    }

    /// 終わるとき。止まった答えは残し(管理者が見る)、ふだんの終わりなら消す
    pub fn leave(&self) {
        let mut w = held(&self.watch);
        if w.stopping {
            return;
        }
        w.stopping = true;                                      // もう見張らない
        if w.request.is_some() {
            w.state = "stopped";
            w.detail = "利用者が終了しました".into();
            self.beat(&mut w, now(), true);
            return;
        }
        let _ = std::fs::remove_file(self.presence_path());
    }

    /// この PC が停止のお願いを受けているか(メモリだけを見る)
    pub fn asked(&self) -> bool {
        held(&self.shown).request.is_some()
    }
    /// 帯に出すもの
    pub fn screen_state(&self) -> J {
        let w = held(&self.shown);
        let Some(req) = &w.request else { return J::Null };
        let left: Vec<&str> = if w.state == "waiting" && !w.detail.is_empty() { w.detail.split('、').collect() } else { vec![] };
        json!({"id": req.get("id").cloned().unwrap_or(json!("")), "text": describe(req), "by": format!("{}({})", or(req, "by_pc", "?"), or(req, "by_login", "?")),
               "reason": or(req, "reason", "更新のため"), "deadline_ms": (w.deadline * 1000.0) as i64, "now_ms": (now() * 1000.0) as i64,
               "left": left, "state": w.state, "stopping": w.stopping})
    }
}

/// 一覧の1台。前のお願いで止まったものは出さない
fn one_pc(path: &Path, id: Option<&J>, by: &str) -> Option<J> {
    let data = match read_json(path, false) {
        Ok(data) => data?,
        Err(_) => {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            return Some(json!({"pc": stem, "login": "", "state": "", "label": "読めません", "detail": "", "beat": "", "stale": true}));
        }
    };
    let state = or(&data, "state", "running");
    let of = |k: &str| data.get(k).cloned().unwrap_or(json!(""));
    let answered = id.is_some() && data.get("request_id") == id;
    let finished = state == "stopped" || state == "forced";
    let beat = number_or_0(data.get("beat_at")).unwrap_or(0.0);
    let stale = !finished && now() - beat > STALE_SEC;
    if finished && !answered {
        return None;
    }
    let issuer = id.is_some() && same(&py_str(&of("pc")), by);
    let mut label = STATE_LABELS.iter().find(|(k, _)| *k == state).map_or(state.clone(), |(_, l)| l.to_string());
    if stale {
        label = "応答なし(知らせが途絶えています)".into();
    } else if id.is_some() && !answered && !issuer {
        label = "まだお願いを受けていません".into();
    }
    if issuer {
        label += "(お願いを出した PC。止めません)";
    }
    Some(json!({"pc": of("pc"), "login": of("login"), "kind": of("kind"), "version": of("version"), "state": state, "label": label,
                "detail": of("detail"), "stale": stale, "beat": local(beat, "%H:%M:%S")}))
}
