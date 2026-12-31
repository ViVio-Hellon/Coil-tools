//! 見本(`tools/rust_golden.py` が Python で作る)を読む・比べる
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use coil_biz::pynum::{repr, Num, Value};
use serde_json::{json, Value as J};

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 見本。`COIL_GOLDEN_DIR` があればそちら(乱数をたくさん足したもの)
pub fn golden(name: &str) -> J {
    let dir = std::env::var_os("COIL_GOLDEN_DIR").map_or(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden"), PathBuf::from);
    let path = dir.join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

pub fn list(v: &J) -> &Vec<J> {
    v.as_array().unwrap_or_else(|| panic!("一覧ではありません: {v}"))
}

pub fn s(v: &J) -> &str {
    v.as_str().unwrap_or_else(|| panic!("文字ではありません: {v}"))
}

pub fn float(v: &J) -> f64 {
    let t = s(&v["f"]);
    match t {
        "nan" => f64::NAN,
        "inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        _ => t.parse().unwrap(),
    }
}

/// 見本の値 → 入力
pub fn value(v: &J) -> Value {
    match v {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => Value::Int(n.as_i64().unwrap()),
        J::String(t) => Value::Text(t.clone()),
        J::Object(o) if o.contains_key("f") => Value::Float(float(v)),
        J::Object(o) if o.contains_key("b") => Value::Blob(unhex(s(&o["b"]))),
        _ => panic!("値ではありません: {v}"),
    }
}

pub fn unhex(t: &str) -> Vec<u8> {
    (0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap()).collect()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn f(v: f64) -> J {
    json!({"f": repr(v)})
}

pub fn enc(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(x) => f(*x),
        Value::Text(t) => json!(t),
        Value::Blob(b) => json!({"b": hex(b)}),
    }
}

pub fn or_err<T>(r: Num<T>, show: impl Fn(T) -> J) -> J {
    r.map_or_else(|_| json!({"err": true}), show)
}

/// 違いを集めて、最後にまとめて出す
#[derive(Default)]
pub struct Diff {
    pub checked: usize,
    pub bad: Vec<String>,
}

impl Diff {
    pub fn same(&mut self, what: impl FnOnce() -> String, python: &J, rust: &J) {
        self.checked += 1;
        if python != rust {
            self.bad.push(format!("{}\n    Python {python}\n    Rust   {rust}", what()));
        }
    }

    pub fn end(self, name: &str) {
        println!("{name}: {} 件を比べ、違い {} 件", self.checked, self.bad.len());
        assert!(self.checked > 0, "{name}: 1件も比べていません");
        assert!(self.bad.is_empty(), "{name}: {} 件中 {} 件が違います\n{}", self.checked, self.bad.len(),
                self.bad.iter().take(15).cloned().collect::<Vec<_>>().join("\n"));
    }
}

/// 使い捨てのフォルダ(終わったら消える)
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str) -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{name}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 見本の文(SQL と値)を流して DB を作る
pub fn make_db(path: &Path, statements: &J) {
    let conn = rusqlite::Connection::open(path).unwrap();
    for st in list(statements) {
        conn.execute(s(&st[0]), rusqlite::params_from_iter(list(st)[1..].iter().map(value))).unwrap();
    }
}

/// ファイルを置く(相対の道 → 中身)
pub fn plant(root: &Path, files: &serde_json::Map<String, J>) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, s(text)).unwrap();
    }
}

/// フォルダの中のファイルぜんぶ(相対の道 → 中身。道の順)
pub fn tree(root: &Path) -> std::collections::BTreeMap<String, J> {
    let (mut out, mut dirs) = (std::collections::BTreeMap::new(), vec![root.to_path_buf()]);
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                let name = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(name, json!(std::fs::read_to_string(&p).unwrap().replace("\r\r\n", "\n").replace("\r\n", "\n")));
            }
        }
    }
    out
}

/// 道の違い(実行のたびに変わる場所・区切り)を消す
pub fn no_place(v: &J, root: &Path) -> J {
    match v {
        J::String(t) => json!(t.replace(&root.display().to_string(), "<場所>").replace('\\', "/")),
        J::Array(a) => J::Array(a.iter().map(|x| no_place(x, root)).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), no_place(x, root))).collect()),
        other => other.clone(),
    }
}

/// JSON を読めない理由の言い方だけを消す(見本の `no_parser` と同じ)
pub fn no_parser(text: &str) -> String {
    for (head, ends) in [("を読めません（", &["）。書き出し直して"][..]), ("中身が壊れています: ", &["):", ")："]), ("を読めません: ", &["）。書き出し直して"])] {
        if let Some(i) = text.find(head) {
            let start = i + head.len();
            let end = ends.iter().filter_map(|e| text[start..].find(e)).min().map_or(text.len(), |n| start + n);
            return format!("{}…{}", &text[..start], &text[end..]);
        }
    }
    text.into()
}

/// 見本と同じ形に(試験のフォルダ・時刻・JSON の読めない理由を印に、道の区切りを / に)
pub fn placed(v: &J, dir: &Path) -> J {
    let once = dir.display().to_string().replace('\\', "\\\\");
    let text = v.to_string().replace(&once.replace('\\', "\\\\"), "<W>").replace(&once, "<W>");
    let text = regex::Regex::new("<W>[^\"（(）)]*").unwrap().replace_all(&text, |c: &regex::Captures| c[0].replace("\\\\\\\\", "/").replace("\\\\", "/")).into_owned();
    let text = regex::Regex::new(r"20\d\d-\d\d-\d\d \d\d:\d\d:\d\d").unwrap().replace_all(&text, "<いま>").into_owned();
    let copy = regex::Regex::new(r#"([^"]*cpt_src_[^"/\\]*[/\\]+)?(?:[0-9a-f]+|copy)_\d+\.(?:sqlite3|db)"#).unwrap();
    let text = copy.replace_all(&text, "<写し>").into_owned();
    let reason = regex::Regex::new(r"[a-zA-Z][\w `',:\\]* at line \d+ column \d+").unwrap();
    serde_json::from_str(&reason.replace_all(&text, "<JSON>")).unwrap()
}
/// 小数を見本の書き方へ
pub fn marked(v: &J) -> J {
    match v {
        J::Number(n) if n.is_f64() => f(n.as_f64().unwrap()),
        J::Array(a) => a.iter().map(marked).collect(),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), marked(x))).collect()),
        other => other.clone(),
    }
}
