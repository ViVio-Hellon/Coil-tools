//! ログ(土4。元: `common/logging_utils.py`)。
//!
//! `<出力パス>\<ツールID>\<ツールID>_<PC名>_YYYYMMDD.log` に、Python と**同じ形の行**を1行ずつ足す。
//! 画面を切り替えている間は、同じファイルに Python と Rust の両方が書く。追記で開き、1行を1回で書く。
//! (Rust どうしは混ざらないことを試験ずみ。Windows で Python と同時に足す場合は、つなぐ前に確かめる)。
//! 書けなくなったら、この端末の既定の場所へ切り替えて書き続ける

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Days, Local, NaiveDate};
use serde_json::Value as J;

use crate::local_settings::{self, KEY_LOG_DIR};
use crate::log::{self, Level};
use crate::pynum::strip;
use crate::pyos::{expand_vars, inside, os_text, reason, tidy};

/// 1.2.50 までのファイル名の頭
const FILE_PREFIX: &str = "coil_packing_tools";
/// 1.2.51〜1.2.52 のフォルダ・ファイル名の頭
pub const OLD_TOOL_NAME: &str = "コイル梱包ツール";
const NAME: &str = "coil_packing_tools.log";
const RECENT: usize = 600;

/// どこに書くか。環境変数・設定の場所は**呼ぶ側が渡す**(試験が本物に触れない)
#[derive(Debug, Clone)]
pub struct Place {
    /// ツールのフォルダ(この中には書かない)
    pub app_root: PathBuf,
    /// この端末の logs(出力パスを決めていないときの出力パス)
    pub local_logs: PathBuf,
    /// 統合アプリの設定ファイル
    pub settings: PathBuf,
    /// 試験用の環境変数 `COIL_PACKING_TOOLS_LOG_DIR` の値(空なら使わない)
    pub env_dir: String,
    pub pc_name: String,
    pub tool_id: String,
}

/// ファイル名に使えない字を _ に
pub fn clean_pc_name(name: &str) -> String {
    let t = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
    let t = strip(&t);
    if t.is_empty() { "PC".into() } else { t.into() }
}

/// `config/app.json` の `tool_id`(半角英小文字で始まる英数字)。違えば既定
pub fn tool_id(app_json: &J) -> String {
    let v = app_json.get("tool_id").and_then(J::as_str).map_or("", strip);
    let ok = v.starts_with(|c: char| c.is_ascii_lowercase()) && v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if ok { v.into() } else { "coilpacking".into() }
}

impl Place {
    /// `<ツールID>_[<種類>_]<PC名>`
    pub fn prefix(&self, kind: &str) -> String {
        [self.tool_id.as_str(), kind, &self.pc_name].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("_")
    }
    pub fn default_dir(&self) -> PathBuf {
        self.local_logs.join(&self.tool_id)
    }
    fn env_base(&self) -> Option<PathBuf> {
        let t = strip(&self.env_dir);
        (!t.is_empty()).then(|| tidy(Path::new(t)))
    }
    /// 設定に書かれた出力パス(空なら既定)
    pub fn configured(&self) -> String {
        local_settings::load(&self.settings).get(KEY_LOG_DIR).and_then(J::as_str).map_or(String::new(), |t| strip(t).into())
    }
    /// 設定の値を実際のフォルダに。相対ならツールのフォルダから
    pub fn base_for(&self, text: &str) -> PathBuf {
        tidy(&self.app_root.join(expand_vars(strip(text), &|n| std::env::var(n).ok())))
    }
    pub fn target_for(&self, text: &str) -> PathBuf {
        self.base_for(text).join(&self.tool_id)
    }
    /// 前の置き場所(読む・片付けるだけ)
    pub fn legacy_dirs(&self) -> Vec<PathBuf> {
        let mut out = vec![self.local_logs.clone()];
        if let Some(env) = self.env_base() {
            out.push(env);
        } else {
            let text = self.configured();
            if !text.is_empty() {
                let base = self.base_for(&text);
                out.extend([base.join(&self.pc_name), base.join(OLD_TOOL_NAME).join(&self.pc_name)]);
            }
        }
        distinct(out)
    }
    /// 書けない理由(書ければ空)
    pub fn writable_problem(&self, folder: &Path) -> String {
        if inside(&self.app_root, folder) {
            return format!("ツールのフォルダの中には書けません(更新のたびに丸ごと上書きされ、書いたものが消えます)。\
                            ツールのフォルダの外を指定してください: {}", folder.display());
        }
        let probe = folder.join(format!(".write_test_{}_{:?}", std::process::id(), std::thread::current().id()));
        let run = || crate::pyos::make_dirs(folder).and_then(|_| crate::pyos::write_text(&probe, "")).and_then(|_| crate::pyos::remove_file(&probe));
        run().map_or_else(|e| format!("{} に書けません({})", folder.display(), reason(&e)), |_| String::new())
    }
    /// (書く場所, 設定どおりに書けない理由)。環境変数 > 設定 > この PC の既定
    pub fn resolve(&self) -> (PathBuf, String) {
        if let Some(env) = self.env_base() {
            return (env.join(&self.tool_id), String::new());
        }
        let text = self.configured();
        if text.is_empty() {
            return (self.default_dir(), String::new());
        }
        let target = self.target_for(&text);
        match self.writable_problem(&target) {
            why if why.is_empty() => (target, why),
            why => (self.default_dir(), why + " ── このPCの既定の場所へ出しています"),
        }
    }
    /// この端末の、いまの名前のログなら日付
    fn own_day<'a>(&self, name: &'a str) -> Option<&'a str> {
        digits8(name.strip_prefix(&format!("{}_", self.prefix("")))?.strip_suffix(".log")?)
    }
    /// 前の名前の自分のログなら日付
    fn legacy_day<'a>(&self, name: &'a str) -> Option<&'a str> {
        let name = name.strip_suffix(".log")?;
        let old = format!("{OLD_TOOL_NAME}_{}_", self.pc_name);
        digits8(name.strip_prefix(&format!("{FILE_PREFIX}_")).or_else(|| name.strip_prefix(&old))?)
    }
}

pub(crate) fn distinct(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn digits8(t: &str) -> Option<&str> {
    (t.len() == 8 && t.bytes().all(|b| b.is_ascii_digit())).then_some(t)
}

pub(crate) fn day_of(t: &str) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(t.get(..4)?.parse().ok()?, t.get(4..6)?.parse().ok()?, t.get(6..8)?.parse().ok()?)
}

/// 残す日数より前のファイルを消し、消した名前を返す。`plan` = (フォルダ, 名前 → 日付 YYYYMMDD)
pub(crate) fn sweep(plan: &[(PathBuf, &dyn Fn(&str) -> Option<String>)], keep_days: i64, today: NaiveDate) -> Vec<String> {
    let limit = today.checked_sub_days(Days::new(keep_days.max(0) as u64)).unwrap_or(NaiveDate::MIN);
    let mut removed = Vec::new();
    for (folder, day) in plan {
        for name in names_in(folder) {
            let old = day(&name).and_then(|t| day_of(&t)).is_some_and(|d| d < limit);
            if old && std::fs::remove_file(folder.join(&name)).is_ok() {
                removed.push(name);
            }
        }
    }
    removed
}

/// フォルダの中の名前(名前順)。届かなければ空
pub(crate) fn names_in(folder: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(folder)
        .map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
    out.sort();
    out
}

thread_local! {
    static REQUEST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// いまのスレッドが受けている要求の印。行の終わりに `[要求 R-…]` が付く(空で外す)
pub fn set_request(id: &str) {
    REQUEST.with(|r| *r.borrow_mut() = id.into());
}

pub fn request() -> String {
    REQUEST.with(|r| r.borrow().clone())
}

/// 1行の形(Python の `LINE_FORMAT`)
pub fn line(at: DateTime<Local>, name: &str, level: Level, message: &str, request: &str) -> String {
    let ctx = if request.is_empty() { String::new() } else { format!(" [要求 {request}]") };
    format!("{} | {name} | {} | {message}{ctx}", at.format("%Y/%m/%d %H:%M:%S"), level.name())
}

/// 残す細かさ(移植元と同じ量)
fn floor(name: &str, diagnostic: bool) -> Level {
    let under = |root: &str| name == root || name.strip_prefix(root).is_some_and(|r| r.starts_with('.'));
    let detailed = ["meisai", "coil_tool", "coil_packing_tools"].iter().any(|r| under(r))
        || (diagnostic && under("modules.packing_pena_label"));
    if detailed { Level::Debug } else { Level::Info }
}

struct State {
    dir: PathBuf,
    problem: String,
    file: Option<(PathBuf, File)>,
    recent: VecDeque<String>,
}

pub struct Logs {
    pub place: Place,
    diagnostic: bool,
    state: Mutex<State>,
}

impl Logs {
    pub fn new(place: Place, diagnostic: bool) -> Self {
        let (dir, problem) = place.resolve();
        let state = State { dir, problem, file: None, recent: VecDeque::new() };
        Self { place, diagnostic, state: Mutex::new(state) }
    }

    /// 書いている場所が分かっているとき(読むだけに使う)
    pub fn at(place: Place, dir: PathBuf) -> Self {
        let state = State { dir, problem: String::new(), file: None, recent: VecDeque::new() };
        Self { place, diagnostic: false, state: Mutex::new(state) }
    }

    /// `log::info` などの行を、ここへ流す
    pub fn install(self: &Arc<Self>) {
        let me = self.clone();
        log::set_sink(Some(Box::new(move |name, level, message| me.write(name, level, message))));
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn dir(&self) -> PathBuf {
        self.state().dir.clone()
    }
    /// 設定どおりに書けていない理由(書けていれば空)
    pub fn problem(&self) -> String {
        self.state().problem.clone()
    }
    fn file_name(&self, day: NaiveDate) -> String {
        format!("{}_{}.log", self.place.prefix(""), day.format("%Y%m%d"))
    }
    pub fn path_for(&self, day: NaiveDate) -> PathBuf {
        self.dir().join(self.file_name(day))
    }

    pub fn write(&self, name: &str, level: Level, message: &str) {
        if level < floor(name, self.diagnostic) {
            return;
        }
        let at = Local::now();
        let text = REQUEST.with(|r| line(at, name, level, message, &r.borrow()));
        let mut st = self.state();
        if st.recent.len() == RECENT {
            st.recent.pop_front();
        }
        st.recent.push_back(text.clone());
        if self.put(&mut st, at, &text).is_ok() {
            return;
        }
        // 書けなくなった。黙って捨てず、この端末の既定の場所へ
        let fallback = self.place.default_dir();
        if st.dir == fallback || self.place.env_base().is_some() {
            return;
        }
        let here = st.dir.display().to_string();
        st.problem = format!("{here} に書けなくなりました ── このPCの既定の場所へ切り替えました({})", at.format("%H:%M:%S"));
        st.dir = fallback;
        st.file = None;
        let note = format!("ログの出力先に書けなくなりました: {here} ── このPCの既定の場所へ切り替えました");
        let note = line(at, NAME, Level::Warning, &note, "");
        let _ = self.put(&mut st, at, &note).and_then(|_| self.put(&mut st, at, &text));
    }

    /// 1行を1回で足す。日付・場所が変わっていれば開き直す
    fn put(&self, st: &mut State, at: DateTime<Local>, text: &str) -> io::Result<()> {
        let path = st.dir.join(self.file_name(at.date_naive()));
        if st.file.as_ref().is_none_or(|(p, _)| *p != path) {
            std::fs::create_dir_all(&st.dir)?;
            let file = OpenOptions::new().append(true).create(true).open(&path)?;
            st.file = Some((path, file));
        }
        let done = st.file.as_mut().map_or(Ok(()), |(_, f)| f.write_all(os_text(&format!("{text}\n")).as_bytes()));
        if done.is_err() {
            st.file = None;
        }
        done
    }

    /// 直近の行(古い順)
    pub fn recent(&self, limit: usize) -> Vec<String> {
        let st = self.state();
        st.recent.iter().skip(st.recent.len().saturating_sub(limit)).cloned().collect()
    }

    /// 設定を読み直して、書く場所を切り替える(前の場所にも「どこへ移ったか」を残す)
    pub fn apply_settings(&self) {
        let old = self.dir();
        let (new, problem) = self.place.resolve();
        if new != old {
            self.write(NAME, Level::Info, &format!("ログの出力先を変えます: {} → {}", old.display(), new.display()));
        }
        {
            let mut st = self.state();
            st.dir = new.clone();
            st.problem = problem.clone();
            st.file = None;
        }
        if new != old {
            self.write(NAME, Level::Info, &format!("ログの出力先: {}(前は {})", new.display(), old.display()));
        }
        if !problem.is_empty() {
            self.write(NAME, Level::Warning, &format!("ログの出力先: {problem}"));
        }
    }

    /// 残す日数を過ぎた自分のログを消す。日数を確かめられなければ消さない
    pub fn cleanup_old(&self, today: NaiveDate) -> Vec<String> {
        let Ok(settings) = local_settings::load_strict(&self.place.settings) else {
            return Vec::new();
        };
        let own = |n: &str| self.place.own_day(n).map(String::from);
        let legacy = |n: &str| self.place.legacy_day(n).map(String::from);
        let mut plan: Vec<(PathBuf, &dyn Fn(&str) -> Option<String>)> = Vec::new();
        for p in distinct(vec![self.dir(), self.place.default_dir()]) {
            plan.push((p, &own));
        }
        for p in self.place.legacy_dirs() {
            plan.push((p, &legacy));
        }
        sweep(&plan, local_settings::log_keep_days(&settings), today)
    }

    /// 前の場所・前の名前の、その日の自分のログ(あるものだけ)
    pub fn legacy_paths_for(&self, day: NaiveDate) -> Vec<PathBuf> {
        let day = day.format("%Y%m%d");
        let names = [format!("{FILE_PREFIX}_{day}.log"), format!("{OLD_TOOL_NAME}_{}_{day}.log", self.place.pc_name)];
        let all = self.place.legacy_dirs().iter().flat_map(|d| names.iter().map(|n| d.join(n)).collect::<Vec<_>>())
            .filter(|p| p.is_file()).collect();
        distinct(all)
    }
}
