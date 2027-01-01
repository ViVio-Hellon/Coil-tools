//! 動いているツール1つ分の様子。外枠(窓・ブラウザ版)・画面の振り分け・各機能が、ここを通して互いの様子を知る。
//!
//! ```text
//! boot(起動の準備) ─▶ Bridge ─▶ 知らせ(Event)──▶ cli・窓
//!                       │└─▶ 様子(phase・stage・ready・facts)──▶ router・features
//! features ─ ask_owner ─┘(ログ・エラーの記録・置き場所の一覧は owner が答える)
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use coil_biz::incidents::Incidents;
use coil_biz::logs::Logs;
use serde_json::Value;

/// 画面への答え1件
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 起動できなかった理由。画面にそのまま出す
#[derive(Clone, Debug)]
pub struct Failure {
    pub message: String,
    pub hint: String,
    /// 連携契約の error の code(`internal` / `config_error` / `data_unavailable` ほか)
    pub code: String,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), hint: hint.into() }
    }
}

/// 起動の準備からの知らせ
#[derive(Clone, Debug)]
pub enum Event {
    /// 準備の何をしているか
    Stage(String),
    /// 業務画面を開ける
    Ready,
    /// 起動できなかった
    Failed(Failure),
    /// 1.2.83 以前のブラウザ版が動いていて、止められない(url, pid)
    Existing(String, u32),
}

/// 外枠の種類と身元
#[derive(Clone, Debug)]
pub struct Shell {
    /// desktop / browser
    pub kind: &'static str,
    /// ブラウザ版の待ち受けポート(窓は 0)
    pub port: u16,
    /// 細かいログまで残す(`--diagnostic`)
    pub diagnostic: bool,
}

/// 静的ファイルの経路の頭と、そのフォルダ
pub type StaticMap = Vec<(String, PathBuf)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// 置き場所を決めている・起動してよいか確かめている(待機画面を出す)
    Starting,
    /// 業務の要求に答えている
    Started,
    /// 起動できず、待機画面も出せない(アプリ一式が無いなど)
    Ended,
}

/// 準備の何をしているか(待機画面・`/api/health` に出す)
#[derive(Clone, Default)]
pub struct Stage {
    pub text: String,
    pub key: String,
    /// 準備でつまずいた理由(空なら無事)
    pub error: String,
}

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;
type OnKick = Box<dyn Fn(&str) + Send>;

pub struct Bridge {
    root: PathBuf,
    token: String,
    shell: Shell,
    born: Instant,
    state: Mutex<(Phase, Option<Failure>)>,
    changed: Condvar,
    on_event: Mutex<Option<OnEvent>>,
    /// 終わり始めた(準備の続きをしない)
    closing: AtomicBool,
    /// 起動の準備(取り込み・配布設定)が済んだ
    ready: AtomicBool,
    stage: Mutex<Stage>,
    statics: Mutex<StaticMap>,
    /// 置き場所と版(変わらない値。`places::facts`)
    facts: Mutex<Option<Arc<Value>>>,
    /// 裏の仕事を「いま動かして」と言われたとき(すぐ返ること)
    on_kick: Mutex<Option<OnKick>>,
    /// 終わった裏の仕事の名前
    done: Mutex<HashSet<String>>,
    done_changed: Condvar,
    logs: OnceLock<(Arc<Logs>, Incidents)>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bridge {
    pub fn new(root: PathBuf, token: String, shell: Shell) -> Arc<Self> {
        Arc::new(Self {
            root, token, shell, born: Instant::now(), state: Mutex::new((Phase::Starting, None)), changed: Condvar::new(), on_event: Mutex::new(None),
            closing: AtomicBool::new(false), ready: AtomicBool::new(false),
            stage: Mutex::new(Stage { text: "アプリを準備中".into(), key: "prepare".into(), error: String::new() }),
            statics: Mutex::default(), facts: Mutex::default(), on_kick: Mutex::new(None), done: Mutex::default(), done_changed: Condvar::new(), logs: OnceLock::new(),
        })
    }

    // ------------------------------------------------------------------ 変わらないもの
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn token(&self) -> &str {
        &self.token
    }
    /// 窓(desktop)かブラウザ版(browser)か
    pub fn kind(&self) -> &'static str {
        self.shell.kind
    }
    pub fn port(&self) -> u16 {
        self.shell.port
    }
    /// 起こしてからの秒
    pub fn uptime(&self) -> f64 {
        self.born.elapsed().as_secs_f64()
    }

    // ------------------------------------------------------------------ 起動の様子
    /// 知らせを受けるもの。`start` の前に登録する
    pub fn set_on_event(&self, f: impl Fn(Event) + Send + Sync + 'static) {
        *held(&self.on_event) = Some(Arc::new(f));
    }
    pub(crate) fn tell(&self, event: Event) {
        // 錠を離してから呼ぶ(呼んだ先が長くかかっても、ほかを待たせない)
        let f = held(&self.on_event).clone();
        if let Some(f) = f {
            f(event);
        }
    }
    pub fn phase(&self) -> Phase {
        held(&self.state).0
    }
    pub fn failure(&self) -> Option<Failure> {
        held(&self.state).1.clone()
    }
    pub(crate) fn set_phase(&self, phase: Phase, failure: Option<Failure>) {
        let mut state = held(&self.state);
        state.0 = phase;
        if failure.is_some() {
            state.1 = failure;
        }
        self.changed.notify_all();
    }
    /// 起動できなかった。待機画面に理由を出したまま残る(`phase` は Starting のまま)
    pub(crate) fn fail(&self, failure: Failure) {
        let text = if failure.hint.is_empty() { failure.message.clone() } else { format!("{}\n{}", failure.message, failure.hint) };
        self.trouble(&text);
        self.set_phase(Phase::Starting, Some(failure.clone()));
        self.tell(Event::Failed(failure));
    }
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    pub(crate) fn set_ready(&self) {
        {
            let mut stage = held(&self.stage);
            stage.text = "起動完了".into();
            stage.key = "done".into();
        }
        self.ready.store(true, Ordering::SeqCst);
        self.tell(Event::Ready);
    }
    pub fn stage(&self) -> Stage {
        held(&self.stage).clone()
    }
    pub(crate) fn set_stage(&self, text: &str, key: &str) {
        {
            let mut stage = held(&self.stage);
            stage.text = text.into();
            stage.key = key.into();
        }
        self.tell(Event::Stage(text.into()));
    }
    /// 準備でつまずいた
    pub(crate) fn trouble(&self, why: &str) {
        let mut stage = held(&self.stage);
        stage.error = why.into();
        stage.text = "起動に失敗しました".into();
    }
    /// 受け付けが始まるか、起動できないと決まるまで待つ。始まっていれば `true`
    pub fn wait_started(&self, limit: Duration) -> bool {
        let state = held(&self.state);
        let waiting = |s: &mut (Phase, Option<Failure>)| s.0 == Phase::Starting && s.1.is_none();
        self.changed.wait_timeout_while(state, limit, waiting).unwrap_or_else(|e| e.into_inner()).0.0 == Phase::Started
    }

    // ------------------------------------------------------------------ 置き場所
    pub fn statics(&self) -> StaticMap {
        held(&self.statics).clone()
    }
    pub(crate) fn set_statics(&self, map: StaticMap) {
        *held(&self.statics) = map;
    }
    /// 置き場所と版。まだ決めていなければ None
    pub fn facts(&self) -> Option<Arc<Value>> {
        held(&self.facts).clone()
    }
    pub(crate) fn set_facts(&self, facts: Value) {
        *held(&self.facts) = Some(Arc::new(facts));
    }

    // ------------------------------------------------------------------ 裏の仕事
    pub fn set_on_kick(&self, f: impl Fn(&str) + Send + 'static) {
        *held(&self.on_kick) = Some(Box::new(f));
    }
    /// 裏の仕事を、いま動かす
    pub fn kick(&self, what: &str) {
        if let Some(f) = held(&self.on_kick).as_ref() {
            f(what);
        }
    }
    pub(crate) fn mark_done(&self, what: &str) {
        held(&self.done).insert(what.into());
        self.done_changed.notify_all();
    }
    pub(crate) fn is_done(&self, what: &str) -> bool {
        held(&self.done).contains(what)
    }
    /// 裏の仕事が終わるのを待つ。間に合わなければ偽
    pub(crate) fn wait_done(&self, what: &str, limit: Duration) -> bool {
        let done = held(&self.done);
        self.done_changed.wait_timeout_while(done, limit, |d| !d.contains(what)).unwrap_or_else(|e| e.into_inner()).0.contains(what)
    }

    // ------------------------------------------------------------------ ログと頼み
    pub(crate) fn open_logs(&self, place: coil_biz::logs::Place) -> Arc<Logs> {
        self.logs.get_or_init(|| {
            let logs = Arc::new(Logs::new(place, self.shell.diagnostic));
            (logs.clone(), Incidents::new(logs))
        }).0.clone()
    }
    pub fn logs(&self) -> Option<&Arc<Logs>> {
        self.logs.get().map(|l| &l.0)
    }
    pub fn incidents(&self) -> Option<&Incidents> {
        self.logs.get().map(|l| &l.1)
    }
    /// ログ・エラーの記録・置き場所の一覧・配布用フォルダの持ち主に頼む
    pub fn ask_owner(self: &Arc<Self>, name: &str, body: &Value) -> Result<Value, String> {
        crate::owner::answer(self, name, body)
    }

    // ------------------------------------------------------------------ 起こす・終える
    pub fn start(self: &Arc<Self>) {
        crate::boot::run(self);
    }
    pub(crate) fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
    /// 終える。書きかけを残さないように、手元のDB を閉じる
    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::SeqCst);
        crate::boot::close(self);
    }
}

/// 起動ごとの合言葉。別のページ・別のプログラムからの要求と見分ける
pub fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut text = String::new();
    for _ in 0..4 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(Instant::now().elapsed().as_nanos());
        h.write_u32(std::process::id());
        text.push_str(&format!("{:016x}", h.finish()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 合言葉は毎回違い十分に長い() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn 起動できないと決まったら_待っている要求を待たせない() {
        let b = Bridge::new("/nowhere".into(), "t".into(), Shell { kind: "browser", port: 1, diagnostic: false });
        assert!(!b.wait_started(Duration::from_millis(20)));
        b.fail(Failure::new("config_error", "だめ", "直す"));
        let at = Instant::now();
        assert!(!b.wait_started(Duration::from_secs(20)));
        assert!(at.elapsed() < Duration::from_secs(5));
        assert_eq!(b.stage().error, "だめ\n直す");
        assert!(!b.wait_done("x", Duration::from_millis(20)));
        b.mark_done("x");
        assert!(b.wait_done("x", Duration::from_secs(20)));
    }
}
