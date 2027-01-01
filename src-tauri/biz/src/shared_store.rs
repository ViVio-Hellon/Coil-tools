//! 全ラインで共有する設定を待ちすぎずに読み、書く(明5。元: `meisai/shared_settings.py`)。
//!
//! - 読むのは2秒まで。待ちきれなければ、この PC が最後に読んだ写しを使う(読みは裏で続く)
//! - 書くのは共有に置いた鍵の中で1台ずつ。**書けなければ断る**(手元だけ変えない)
//! - マスタのほうが直されていたら、控えの JSON を裏で合わせる

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value as J};

use crate::details::{repr, Details};
use crate::log;
use crate::pynum::Value;
use crate::pyos::{is_held, os_error, write_text};
use crate::shared_lock::lock;
use crate::shared_settings::{self as shared, Found, Master, Snapshot, FILE_NAME, MASTER_TABLE};
use crate::source_db::{quote_identifier, SourceConnection};
use crate::sqlite_toolkit::now_db_string;

const NAME: &str = "meisai.shared_settings";
pub const READ_WAIT: Duration = Duration::from_secs(2);
const CACHE: &str = "shared_cache";
const LOCK: &str = "梱包明細打ち出し.json.lock";
const MASTER_ID: i64 = 1;
type Read = Result<Found, String>;

/// いま共有を読んでいる1本。並んで来た要求は、これを一緒に待つ
struct Job {
    places: (PathBuf, PathBuf),
    started: Instant,
    /// (答え, 誰かが待ちきれなかった)
    state: Mutex<(Option<Read>, bool)>,
    done: Condvar,
}
static INFLIGHT: Mutex<Option<Arc<Job>>> = Mutex::new(None);

fn hold<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `wait` まで待って読む。待ちきれなかった読みは裏で続けさせ、次は並べない(止まった読みを溜めない)
fn read_bounded(folder: &Path, jfolder: &Path, wait: Duration, read: fn(&Path, &Path) -> Read) -> Read {
    let places = (folder.to_path_buf(), jfolder.to_path_buf());
    let (job, deadline) = {
        let mut now = hold(&INFLIGHT);
        let running = now.as_ref().filter(|j| j.places == places && hold(&j.state).0.is_none()).cloned();
        match running {
            Some(job) => {
                let waited = job.started.elapsed();
                if hold(&job.state).1 || waited >= wait {
                    return Err(format!("共有フォルダの応答を{:.0}秒待っています: {}", waited.as_secs_f64(), folder.display()));
                }
                let deadline = job.started + wait;
                (job, deadline)
            }
            None => {
                let job = Arc::new(Job { places: places.clone(), started: Instant::now(), state: Mutex::default(), done: Condvar::new() });
                let mine = job.clone();
                std::thread::Builder::new().name("shared-read".into()).spawn(move || {
                    let got = std::panic::catch_unwind(|| read(&places.0, &places.1))
                        .unwrap_or_else(|_| Err("共有の設定を読めません: 思わぬ失敗".into()));
                    hold(&mine.state).0 = Some(got);
                    mine.done.notify_all();
                }).map_err(|e| format!("共有の設定を読めません: {e}"))?;
                *now = Some(job.clone());
                (job, Instant::now() + wait)
            }
        }
    };
    let left = deadline.saturating_duration_since(Instant::now());
    let (mut state, _) = job.done.wait_timeout_while(hold(&job.state), left, |s| s.0.is_none()).unwrap_or_else(|e| e.into_inner());
    if let Some(got) = &state.0 {
        return got.clone();
    }
    state.1 = true;
    Err(format!("共有フォルダが{}秒以内に応えません: {}", wait.as_secs_f64(), folder.display()))
}

/// 変わったときだけログに出す(紙面を開くたびに同じ警告を積まない)
fn changed(kept: &Mutex<Option<String>>, now: &str) -> Option<String> {
    let mut kept = hold(kept);
    let before = kept.clone();
    if before.as_deref() == Some(now) {
        return None;
    }
    *kept = Some(now.into());
    Some(before.unwrap_or_default())
}
fn note_problem(problem: &str) {
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    match changed(&LAST, problem) {
        Some(before) if problem.is_empty() && !before.is_empty() => log::info(NAME, "共有の設定に届くようになりました"),
        Some(_) if !problem.is_empty() => log::warn(NAME, &format!("共有の設定に届かないので、この端末の写しで刷ります: {problem}")),
        _ => {}
    }
}
fn note_master(m: &Master) {
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let state = m.state();
    if changed(&LAST, &format!("{state}:{}:{}", m.problem, m.note)).is_none() {
        return;
    }
    if !m.problem.is_empty() {
        log::warn(NAME, &format!("梱包資材マスタを読めないので、控えのJSONで刷ります: {}", m.problem));
    } else if state != "ok" {
        log::info(NAME, &format!("梱包資材マスタに右上の文字がありません({state})。控えのJSONを見ます"));
    }
    if !m.note.is_empty() {
        log::warn(NAME, &m.note);
    }
}

/// 書いた結果
#[derive(Debug, Default)]
pub struct Written {
    /// 梱包資材マスタの表に書いた
    pub to_master: bool,
    /// 気をつけること(控えに書けなかった等)
    pub note: String,
}

impl Details {
    /// いまの共有の値。**届かなくても失敗にしない**(写しか既定)
    pub fn shared(&self) -> Snapshot {
        self.warn_legacy();
        let (folder, jfolder) = (self.shared_dir(), self.json_dir());
        let cached = self.get(CACHE);
        let read = read_bounded(&folder, &jfolder, READ_WAIT, shared::read_all);
        let found = read.as_ref().ok().cloned();
        let snap = shared::settle(read, &folder, &jfolder, Some(&cached));
        note_problem(&snap.problem);
        if let (Some(found), "shared") = (found, snap.source) {
            note_master(&found.master);
            if let Some(cache) = &snap.cache {
                self.own.save(&[(CACHE, cache.clone())]);
            }
            self.mirror_later(&jfolder, &found);
        }
        snap
    }

    /// VER 0.7.0 の端末ごとの値が残っていたら、1度だけ言う
    fn warn_legacy(&self) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let own = self.own.load();
            for key in ["qa_mark", "admin_password"] {
                if own.get(key).is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
                    log::warn(NAME, &format!("VER 0.7.0 の端末ごとの設定({key})は使いません。全ラインで共有の値を使います"));
                }
            }
        });
    }

    /// 控えの JSON を、前は読めていたか。前は有ったのに見えないときは作り直さない(パスワードなどが消える)
    fn json_was_seen(&self, folder: &Path, jfolder: &Path) -> bool {
        let cached = self.get(CACHE);
        cached["path"] == shared::place_key(folder, jfolder) && cached["values"]["admin_password"].as_str().is_some_and(|v| !v.is_empty())
    }

    /// マスタのほうが直されていたら、控えを合わせる。画面を待たせないよう裏で・同じ値では2度しない
    fn mirror_later(&self, jfolder: &Path, found: &Found) {
        let Some(value) = found.master.value.clone().filter(|_| found.json_problem.is_empty()) else { return };
        if found.json.as_ref().and_then(|j| j.get("qa_mark")).and_then(J::as_str) == Some(&value) {
            return;
        }
        let key = (jfolder.to_path_buf(), value.clone());
        static DONE: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);
        let mut done = hold(&DONE);
        if done.as_ref() == Some(&key) {
            return;
        }
        *done = Some(key);
        hold(&NEWEST).insert(jfolder.to_path_buf(), value.clone());
        let (folder, who, seen) = (jfolder.to_path_buf(), self.who(), self.json_was_seen(&self.shared_dir(), jfolder));
        let _ = std::thread::Builder::new().name("shared-mirror".into()).spawn(move || {
            match sync_mirror(&folder, &value, &who, seen) {
                Ok(true) => log::info(NAME, &format!("控えのJSONを梱包資材マスタに合わせました: {}", repr(&value))),
                Ok(false) => {}
                Err(why) => log::warn(NAME, &format!("控えのJSONを梱包資材マスタに合わせられませんでした: {why}")),
            }
        });
    }

    /// 共有の値を変える。右上の文字はマスタに表があれば表へ(正)、控えにも同じ値を書く。パスワードは控えだけ
    pub fn share(&self, key: &str, value: &str) -> Result<Written, String> {
        let (folder, jfolder) = (self.shared_dir(), self.json_dir());
        ensure_folder(&jfolder)?;
        let mut out = Written::default();
        {
            let _mine = lock(&jfolder, LOCK, &self.who())?;
            if key == "qa_mark" {
                let master = shared::read_master(&folder);
                if !master.problem.is_empty() {
                    return Err(format!("梱包資材マスタを読めないので変えていません。{}", master.problem));
                }
                if let Some(path) = master.path.as_ref().filter(|_| master.table) {
                    write_master(path, &master.rowids, value).map_err(|e| format!("梱包資材マスタに書けません: {e}"))?;
                    out.to_master = true;
                }
            }
            if let Err(why) = self.write_control(&folder, &jfolder, key, value) {
                if !out.to_master {
                    return Err(why);
                }
                // 正(マスタ)には書けた。控えだけ書けなかったことは言う
                log::warn(NAME, &format!("控えのJSONに書けませんでした(マスタには書いた): {why}"));
                out.note = format!("控えのJSONには書けませんでした({why})。");
            }
        }
        let found = shared::read_all(&folder, &jfolder)?;
        let cached = self.get(CACHE);
        if let Some(cache) = shared::cache_of(&found, &folder, &jfolder, &cached) {
            self.own.save(&[(CACHE, cache)]);
        }
        note_problem("");
        log::info(NAME, &format!("共有の設定を変えました: {key} ({})", if out.to_master { "梱包資材マスタ＋控えのJSON" } else { "JSON" }));
        Ok(out)
    }

    fn write_control(&self, folder: &Path, jfolder: &Path, key: &str, value: &str) -> Result<(), String> {
        let path = jfolder.join(FILE_NAME);
        let current = shared::read_json(&path)?;
        if current.is_none() && self.json_was_seen(folder, jfolder) {
            return Err(format!("控えのJSON({})が見えません。前は有ったので、置き換え中か届いていません。\
                                しばらくしてからもう一度変えてください", path.display()));
        }
        let mut data = current.unwrap_or_default();
        for (k, v) in [(key, json!(value)), ("format", json!(1)), ("updated_at", json!(now_db_string())), ("updated_by", json!(self.who()))] {
            data.insert(k.into(), v);
        }
        write_json(jfolder, data)
    }
}

/// 控えのフォルダごとの、合わせ始めた値のいちばん新しいもの
static NEWEST: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

/// 控えの右上の文字をマスタに合わせる。戻り値は書いたか
fn sync_mirror(folder: &Path, value: &str, who: &str, seen: bool) -> Result<bool, String> {
    let _mine = lock(folder, LOCK, who)?;
    if hold(&NEWEST).get(folder).is_some_and(|v| v != value) {
        return Ok(false);                       // もっと新しい値の合わせ直しが始まっている。あとから古い値を書き戻さない
    }
    let path = folder.join(FILE_NAME);
    let current = shared::read_json(&path)?;
    if current.is_none() && seen {
        log::warn(NAME, &format!("控えのJSONが見えないので、作り直さずに待ちます: {}", path.display()));
        return Ok(false);
    }
    let mut data = current.unwrap_or_default();
    if data.get("qa_mark").and_then(J::as_str) == Some(value) {
        return Ok(false);
    }
    for (k, v) in [("qa_mark", json!(value)), ("format", json!(1)), ("mirrored_at", json!(now_db_string()))] {
        data.insert(k.into(), v);
    }
    write_json(folder, data).map(|()| true)
}

fn ensure_folder(folder: &Path) -> Result<(), String> {
    if folder.is_dir() {
        return Ok(());
    }
    if !folder.parent().is_some_and(Path::is_dir) {
        return Err(format!("共有フォルダに届きません: {}", folder.display()));
    }
    match crate::pyos::called(std::fs::create_dir(folder), folder) {                          // 最初に変えたとき、1段だけ作る
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists =>
            Err(format!("共有フォルダを作れません: {} ({})", folder.display(), os_error(&e, folder))),
        _ => {
            log::info(NAME, &format!("共有の設定フォルダを作りました: {}", folder.display()));
            Ok(())
        }
    }
}

/// 別名で書いてから置き換える。ほかの端末が読んでいる一瞬は、少し待って繰り返す
fn write_json(folder: &Path, data: Map<String, J>) -> Result<(), String> {
    let (path, id) = (folder.join(FILE_NAME), uuid::Uuid::new_v4().simple().to_string());
    let tmp = folder.join(format!(".{FILE_NAME}.{}.{}.tmp", std::process::id(), &id[..8]));
    let run = || {
        write_text(&tmp, &crate::pyjson::dumps_indent(&J::Object(data), 2))
            .map_err(|e| format!("共有フォルダに書けません: {}", os_error(&e, &tmp)))?;
        let mut last = String::new();
        for _ in 0..20 {
            match crate::pyos::rename(&tmp, &path) {
                Ok(()) => return Ok(()),
                Err(e) if is_held(&e) => last = os_error(&e, &path),
                Err(e) => return Err(format!("共有フォルダに書けません: {}", os_error(&e, &path))),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(format!("共有の設定を置き換えられません: {last}"))
    };
    let done = run();
    let _ = std::fs::remove_file(&tmp);
    done
}

/// マスタの表の ID=1 の行だけを書き換える(無ければ1行足す)。**表は作らない・形は変えない**
fn write_master(path: &Path, rowids: &[i64], value: &str) -> Result<(), String> {
    let conn = SourceConnection::open(path)?;
    if rowids.is_empty() {
        return conn.insert(MASTER_TABLE, &[("ID", Value::Int(MASTER_ID)), ("設定文字列", value.into())]).map(drop);
    }
    let mut params = vec![Value::from(value)];
    params.extend(rowids.iter().map(|i| Value::Int(*i)));
    let sql = format!("UPDATE {} SET {} = ? WHERE rowid IN ({})", quote_identifier(MASTER_TABLE), quote_identifier("設定文字列"),
                      vec!["?"; rowids.len()].join(", "));
    conn.execute(&sql, &params).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 応えない共有は2度待たず_並んだ要求は一緒に待つ() {
        fn slow(_: &Path, _: &Path) -> Read {
            std::thread::sleep(Duration::from_millis(400));
            Ok(Found::default())
        }
        let at = Path::new("遅い共有");
        let wait = Duration::from_millis(100);
        assert!(read_bounded(at, at, wait, slow).unwrap_err().contains("0.1秒以内に応えません"));
        let again = Instant::now();
        assert!(read_bounded(at, at, wait, slow).unwrap_err().contains("待っています"));
        assert!(again.elapsed() < Duration::from_millis(50), "止まった読みを待ち直さない");
        std::thread::sleep(Duration::from_millis(500));
        // 元気な共有: あとから来た要求も、読みかけの1本の答えを受け取る
        let first = std::thread::spawn(|| read_bounded(Path::new("遅い共有"), Path::new("遅い共有"), Duration::from_secs(5), slow).is_ok());
        std::thread::sleep(Duration::from_millis(50));
        assert!(read_bounded(at, at, Duration::from_secs(5), slow).is_ok() && first.join().unwrap());
    }
}
