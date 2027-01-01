//! 長い処理(起動時の取り込み)の受け付け(元: `jobs.py`)。同時に1つだけ。`cache/jobs.json` に残し、落ちた処理は「中断」に倒す

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value as J};

use crate::log;
use crate::pyjson::dumps_indent;
use crate::pyos::{os_error, read_text, replace_text};

const NAME: &str = "coil_tool.jobs";
const MAX_RECENT: usize = 20;

#[derive(Default)]
struct Held {
    running: Option<(&'static str, String, Map<String, J>)>,
    recent: Vec<J>,
}

pub struct Jobs {
    path: PathBuf,
    held: Mutex<Held>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Jobs {
    pub fn open(path: PathBuf) -> Self {
        let mut held = Held::default();
        if let Ok(text) = read_text(&path) {
            match serde_json::from_str::<J>(&text) {
                Ok(mut said) => {
                    held.recent = said["recent"].as_array_mut().map(std::mem::take).unwrap_or_default();
                    if let Some(old) = said["running"].as_object() {
                        let mut old = old.clone();
                        for (k, v) in [("state", "interrupted"), ("message", ""), ("error", "アプリが終了したため、途中で止まっています")] {
                            old.insert(k.into(), v.into());
                        }
                        let of = |k: &str| old.get(k).and_then(J::as_str).unwrap_or("").to_string();
                        log::warn(NAME, &format!("前回の {} は中断扱いにしました id={}", of("label"), of("id")));
                        held.recent.insert(0, old.into());
                    }
                    held.recent.truncate(MAX_RECENT);
                }
                Err(e) => log::warn(NAME, &format!("進捗の読み直しに失敗: {e}")),
            }
        }
        Self { path, held: Mutex::new(held) }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn running_kind(&self) -> Option<&'static str> {
        self.held().running.as_ref().map(|r| r.0)
    }
    /// 走っている処理の名前(止めてよいかの判断に使う)
    pub fn running_label(&self) -> Option<String> {
        self.held().running.as_ref().map(|r| r.1.clone())
    }

    fn keep(&self, held: &Held) {
        let all = json!({"running": held.running.as_ref().map(|r| J::from(r.2.clone())), "recent": held.recent});
        if let Err(e) = replace_text(&self.path, &dumps_indent(&all, 1)) {
            log::warn(NAME, &format!("進捗の保存に失敗: {}", os_error(&e, &self.path)));
        }
    }

    /// `work` をこの場で走らせる(呼び手が別スレッドにする)。もう何か走っていれば false
    pub fn run(&self, kind: &'static str, label: &str, work: impl FnOnce(&dyn Fn(i64, &str)) -> Result<bool, String>) -> bool {
        let started = Instant::now();
        let id = format!("{:012x}", (now() * 1e6) as u64 & 0xffff_ffff_ffff);
        {
            let mut held = self.held();
            if held.running.is_some() {
                return false;
            }
            let job = json!({"id": id, "kind": kind, "label": label, "state": "running", "pct": 0, "message": format!("{label}を準備しています"),
                             "started_at": now(), "finished_at": 0.0, "ok": false, "summary": "", "error": "", "steps": []});
            held.running = Some((kind, label.into(), job.as_object().cloned().unwrap_or_default()));
            self.keep(&held);
        }
        log::info(NAME, &format!("開始: {label} ({kind}) id={id}"));
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&|pct, message| self.progress(pct, message))));
        let got = got.unwrap_or_else(|why| {
            Err(why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default())
        });
        let (ok, error) = match got {
            Ok(ok) => (ok, String::new()),
            Err(why) => {
                log::error(NAME, &format!("失敗: {label} id={id}: {why}"));
                (false, why)
            }
        };
        let state = if ok { "done" } else { "failed" };
        let mut held = self.held();
        if let Some((_, _, mut job)) = held.running.take() {
            end_step(&mut job, error.is_empty());
            for (k, v) in [("state", json!(state)), ("ok", json!(ok)), ("error", json!(error)), ("finished_at", json!(now())), ("message", json!(""))] {
                job.insert(k.into(), v);
            }
            if ok {
                job.insert("pct".into(), json!(100));
            }
            held.recent.insert(0, job.into());
            held.recent.truncate(MAX_RECENT);
        }
        self.keep(&held);
        drop(held);
        log::info(NAME, &format!("終了: {label} id={id} state={state} {:.1}秒", started.elapsed().as_secs_f64()));
        true
    }

    /// 文言が変わったら、段が変わった
    fn progress(&self, pct: i64, message: &str) {
        let mut held = self.held();
        if let Some((_, _, job)) = held.running.as_mut() {
            job.insert("pct".into(), json!(pct.clamp(0, 100)));
            if job.get("message").is_none_or(|m| m != message) {
                end_step(job, true);
                if let Some(steps) = job.get_mut("steps").and_then(J::as_array_mut) {
                    steps.push(json!({"label": message, "started_at": now(), "finished_at": 0.0, "ok": true}));
                }
                job.insert("message".into(), json!(message));
            }
        }
        self.keep(&held);
    }
}

fn end_step(job: &mut Map<String, J>, ok: bool) {
    if let Some(step) = job.get_mut("steps").and_then(J::as_array_mut).and_then(|s| s.last_mut()).filter(|s| s["finished_at"] == 0.0) {
        step["finished_at"] = json!(now());
        step["ok"] = json!(ok);
    }
}
