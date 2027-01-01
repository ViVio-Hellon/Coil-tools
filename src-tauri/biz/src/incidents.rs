//! エラーの記録(土4。元: `common/incidents.py`)。1件1ファイルで、なぜなぜ分析の順に並べる。
//!
//! 記録に失敗しても、元の処理は止めない。パスワード・合言葉・トークンは `***` に伏せる

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Map, Value as J};

use crate::local_settings;
use crate::log;
use crate::logs::{distinct, names_in, sweep, Logs, OLD_TOOL_NAME};
use crate::pyjson::{dumps_indent, py_str};
use crate::pynum::strip;
use crate::pyos::{os_error, os_text, read_text, write_text};

const NAME: &str = "coil_packing_tools.incidents";
const FOLDER: &str = "incidents";
const KIND: &str = "なぜなぜ";
pub const DEDUP: Duration = Duration::from_secs(600);
const TRAIL_LINES: usize = 200;
const VALUE_LIMIT: usize = 4000;
const SECRET_WORDS: [&str; 6] = ["password", "passwd", "token", "secret", "パスワード", "合言葉"];
/// 1〜3 に書くので、4 には出さないもの
const PLACED: [&str; 11] = ["要求", "要求の印", "機能", "画面の名乗り", "開いていた画面", "画面", "操作", "送られた値", "例外",
                            "場所", "スタック"];

/// 止まった場所(Python のトレースバック・Rust のエラー)
#[derive(Debug, Clone, Default)]
pub struct Cause {
    /// `ValueError: …`
    pub error: String,
    /// `common/x.py:12(関数)`
    pub place: String,
    /// その行(空なら出さない)
    pub line: String,
    pub trace: String,
}

/// 番号の形(`E20261001-104512-3F9A`)か。パスを組み立てるので必ず確かめる
pub fn is_id(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 21 && b[0] == b'E' && b[9] == b'-' && b[16] == b'-'
        && b[1..9].iter().chain(&b[10..16]).all(u8::is_ascii_digit)
        && b[17..].iter().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(c))
}

pub fn new_id(now: DateTime<Local>) -> String {
    use std::hash::{BuildHasher, Hasher};
    // 標準の乱数の種(秒の中で重ならなければよい)
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish() as u16;
    format!("E{}-{n:04X}", now.format("%Y%m%d-%H%M%S"))
}

/// パスワード・合言葉・トークンを伏せる(入れ子も)
pub fn mask(value: &J) -> J {
    let secret = |k: &str| SECRET_WORDS.iter().any(|w| k.to_lowercase().contains(w));
    match value {
        J::Object(o) => J::Object(o.iter().map(|(k, v)| {
            let hide = secret(k) && !v.is_null() && v.as_str() != Some("");
            (k.clone(), if hide { json!("***") } else { mask(v) })
        }).collect()),
        J::Array(a) => J::Array(a.iter().map(mask).collect()),
        other => other.clone(),
    }
}

/// URL の中のトークン(`t=` `token=`)を伏せる
pub fn mask_url(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find(['?', '&']) {
        let (head, tail) = rest.split_at(i + 1);
        out.push_str(head);
        rest = tail;
        if let Some(key) = ["t=", "token="].into_iter().find(|k| rest.starts_with(k)) {
            out.push_str(key);
            out.push_str("***");
            rest = rest[key.len()..].trim_start_matches(|c: char| !(c == '&' || c == '#' || crate::pynum::is_space(c)));
        }
    }
    out + rest
}

fn cut(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn short(value: &J) -> String {
    let text = dumps_indent(&mask(value), 1);
    let n = text.chars().count();
    if n > VALUE_LIMIT { format!("{}\n…(以下 {} 文字は省きました)", cut(&text, VALUE_LIMIT), n - VALUE_LIMIT) } else { text }
}

fn when(eid: &str) -> String {
    let (d, t) = (&eid[1..9], &eid[10..16]);
    format!("{}/{}/{} {}:{}:{}", &d[..4], &d[4..6], &d[6..], &t[..2], &t[2..4], &t[4..])
}

/// 記録1件ぶんの材料
pub struct Report<'a> {
    /// server / screen / write
    pub kind: &'a str,
    pub title: &'a str,
    /// 画面に出した文言
    pub shown: &'a str,
    pub cause: Option<Cause>,
    /// 要求の事実など(並びのまま出す)
    pub facts: Map<String, J>,
}

/// 書く文
pub fn render(eid: &str, r: &Report<'_>, now: DateTime<Local>, pc: &str, recent: &[String], env: &[(String, String)]) -> String {
    let fact = |k: &str| r.facts.get(k).map_or(String::new(), py_str);
    let rid = fact("要求の印");
    let kind = match r.kind {
        "server" => "サーバの処理が止まった",
        "screen" => "画面(ブラウザ)のエラー",
        "write" => "書き込めなかった",
        other => other,
    };
    let at = now.format("%Y/%m/%d %H:%M:%S");
    let mut out: Vec<String> = Vec::new();
    let mut w = |t: &str| out.push(t.into());
    w(&format!("# エラーの記録 {eid}\n\n- 種類: {kind}\n- 要約: {}\n\n## 1. 何が起きたか(現象)\n\n- 日時: {at}\n- PC: {pc}", r.title));
    if !fact("機能").is_empty() {
        w(&format!("- 機能: {}", fact("機能")));
    }
    if !r.shown.is_empty() {
        w(&format!("- 画面に出した文言: {}", r.shown));
    }
    for key in ["要求", "開いていた画面", "画面の名乗り", "画面", "操作"] {
        if !fact(key).is_empty() {
            w(&format!("- {key}: {}", fact(key)));
        }
    }
    w("\n## 2. 直接の原因(プログラムが止まった場所)\n");
    if let Some(c) = &r.cause {
        w(&format!("- 例外: {}", c.error));
        if !c.place.is_empty() {
            w(&format!("- 場所: {}", c.place));
            if !c.line.is_empty() {
                w(&format!("- その行: `{}`", c.line));
            }
        }
        w(&format!("\n```\n{}\n```", c.trace.trim_end_matches(crate::pynum::is_space)));
    } else if !fact("例外").is_empty() {
        w(&format!("- 例外: {}", fact("例外")));
        if !fact("場所").is_empty() {
            w(&format!("- 場所: {}", fact("場所")));
        }
        if !fact("スタック").is_empty() {
            w(&format!("\n```\n{}\n```", cut(&fact("スタック"), VALUE_LIMIT)));
        }
    } else {
        w("- (例外はありません。下の流れを見てください)");
    }
    if let Some(sent) = r.facts.get("送られた値") {
        w(&format!("\n送られた値(パスワード・合言葉・トークンは伏せています):\n\n```json\n{}\n```", short(sent)));
    }
    w(&format!("\n## 3. エラーまでの流れ(ログの直前 {TRAIL_LINES} 行まで)\n"));
    if !rid.is_empty() {
        w(&format!("`>>` の行はこの操作(要求 {rid})の中の行です。\n"));
    }
    w("```");
    for line in recent {
        let mine = !rid.is_empty() && line.contains(&format!("[要求 {rid}]"));
        w(&format!("{}{}", if mine { ">> " } else { "   " }, mask_url(line)));
    }
    w("```\n\n## 4. そのときの状態\n");
    for (k, v) in env {
        w(&format!("- {k}: {v}"));
    }
    for (k, v) in r.facts.iter().filter(|(k, _)| !PLACED.contains(&k.as_str())) {
        w(&format!("- {k}: {}", cut(&mask_url(&py_str(v)), 500)));
    }
    w("\n## 5. なぜなぜ分析(記入用)\n\n1〜4 の事実から、「なぜそうなったか」を5回くり返して、仕組みの原因まで下ります。\n\
       人のせいで止めず、「なぜその間違いができてしまったか」まで書きます。\n");
    for n in 1..6 {
        w(&format!("- なぜ{n}: "));
    }
    w("- 真の原因: \n- 対策(すぐやること): \n- 再発防止(仕組みで防ぐこと): \n- 記入者・日付: \n\n## 経過\n");
    w(&format!("- {at} 記録しました"));
    out.join("\n") + "\n"
}

/// 一覧の1件
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub id: String,
    pub when: String,
    pub kind: String,
    pub title: String,
    pub module: String,
    pub repeats: usize,
}

pub struct Incidents {
    logs: Arc<Logs>,
    /// 同じものをまとめる長さ
    pub dedup: Duration,
    recent: Mutex<HashMap<String, (String, Instant)>>,
}

impl Incidents {
    pub fn new(logs: Arc<Logs>) -> Self {
        Self { logs, dedup: DEDUP, recent: Mutex::default() }
    }
    pub fn folder(&self) -> PathBuf {
        self.logs.dir().join(FOLDER)
    }
    pub fn file_name(&self, eid: &str) -> String {
        format!("{}_{eid}.md", self.logs.place.prefix(KIND))
    }
    fn own_id(&self, name: &str) -> Option<String> {
        let t = name.strip_prefix(&format!("{}_", self.logs.place.prefix(KIND)))?.strip_suffix(".md")?;
        is_id(t).then(|| t.into())
    }
    fn legacy_id(&self, name: &str) -> Option<String> {
        let t = name.strip_suffix(".md")?;
        let t = t.strip_prefix(&format!("{OLD_TOOL_NAME}_{}_", self.logs.place.pc_name)).unwrap_or(t);
        is_id(t).then(|| t.into())
    }
    /// (いまの場所, 前の場所)
    fn places(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let place = &self.logs.place;
        (distinct(vec![self.folder(), place.default_dir().join(FOLDER)]),
         place.legacy_dirs().iter().map(|p| p.join(FOLDER)).collect())
    }
    /// 自分の記録ぜんぶ(いまの場所が先)
    fn all(&self) -> Vec<(String, PathBuf)> {
        let (now, old) = self.places();
        let mut out = Vec::new();
        for dir in now {
            out.extend(names_in(&dir).iter().filter_map(|n| Some((self.own_id(n)?, dir.join(n)))));
        }
        for dir in old {
            out.extend(names_in(&dir).iter().filter_map(|n| Some((self.legacy_id(n)?, dir.join(n)))));
        }
        out
    }

    /// 番号のファイル。いまの名前 → 前の場所 → 同じツールのほかの PC。無ければ新しく書く場所
    pub fn path_for(&self, eid: &str) -> PathBuf {
        let new = self.folder().join(self.file_name(eid));
        if new.exists() {
            return new;
        }
        if let Some((_, p)) = self.all().into_iter().find(|(id, _)| id == eid) {
            return p;
        }
        let (head, tail) = (format!("{}_{KIND}_", self.logs.place.tool_id), format!("_{eid}.md"));
        names_in(&self.folder()).iter().find(|n| n.starts_with(&head) && n[head.len()..].ends_with(&tail))
            .map_or(new, |n| self.folder().join(n))
    }

    pub fn read(&self, eid: &str) -> Option<String> {
        if is_id(eid) { read_text(&self.path_for(eid)).ok() } else { None }
    }

    /// 1件書いて番号を返す。`dedup_key` が同じものは、`dedup` の間は1件にまとめて回数を足す
    pub fn record(&self, r: &Report<'_>, eid: &str, dedup_key: &str, env: &[(String, String)]) -> String {
        let eid = if is_id(eid) { eid.to_string() } else { new_id(Local::now()) };
        if !dedup_key.is_empty() {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            recent.retain(|_, (_, at)| at.elapsed() < self.dedup);
            if let Some((old, at)) = recent.get_mut(dedup_key) {
                *at = Instant::now();
                self.repeat(old);
                return old.clone();
            }
            recent.insert(dedup_key.into(), (eid.clone(), Instant::now()));
        }
        let path = self.folder().join(self.file_name(&eid));
        let text = render(&eid, r, Local::now(), &self.logs.place.pc_name, &self.logs.recent(TRAIL_LINES), env);
        let done = crate::pyos::make_dirs(&self.folder()).and_then(|_| write_text(&path, &text));
        log::error(NAME, &match done {
            Ok(()) => format!("エラーの記録 {eid}: {} ── {}", r.title, path.display()),
            Err(e) => format!("エラーの記録 {eid} を書けませんでした({}): {}", os_error(&e, &path), r.title),
        });
        eid
    }

    fn repeat(&self, eid: &str) {
        let path = self.folder().join(self.file_name(eid));
        let line = format!("- {} 同じエラーがもう一度起きました\n", Local::now().format("%Y/%m/%d %H:%M:%S"));
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
            let _ = f.write_all(os_text(&line).as_bytes());
        }
    }

    /// 新しい順
    pub fn list_recent(&self, limit: usize) -> Vec<Info> {
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for (id, p) in self.all() {
            if !found.iter().any(|(x, _)| *x == id) {
                found.push((id, p));
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.truncate(limit);
        found.into_iter().map(|(id, path)| info(id, &path)).collect()
    }

    /// 残す日数を過ぎた記録を消す。日数を確かめられなければ消さない
    pub fn cleanup_old(&self, today: NaiveDate) -> Vec<String> {
        let Ok(settings) = local_settings::load_strict(&self.logs.place.settings) else {
            return Vec::new();
        };
        let own = |n: &str| self.own_id(n).map(|id| id[1..9].to_string());
        let legacy = |n: &str| self.legacy_id(n).map(|id| id[1..9].to_string());
        let (now, old) = self.places();
        let mut plan: Vec<(PathBuf, &dyn Fn(&str) -> Option<String>)> = Vec::new();
        for p in now {
            plan.push((p, &own));
        }
        for p in old {
            plan.push((p, &legacy));
        }
        sweep(&plan, local_settings::log_keep_days(&settings), today)
    }
}

fn info(id: String, path: &Path) -> Info {
    let mut out = Info { when: when(&id), id, ..Info::default() };
    for line in read_text(path).unwrap_or_default().lines() {
        let part = |head: &str| line.strip_prefix(head).map(|t| strip(t).to_string());
        if let Some(t) = part("- 種類: ").filter(|_| out.kind.is_empty()) {
            out.kind = t;
        } else if let Some(t) = part("- 要約: ").filter(|_| out.title.is_empty()) {
            out.title = t;
        } else if let Some(t) = part("- 機能: ").filter(|_| out.module.is_empty()) {
            out.module = t;
        } else if line.contains("同じエラーがもう一度") {
            out.repeats += 1;
        }
    }
    out
}
