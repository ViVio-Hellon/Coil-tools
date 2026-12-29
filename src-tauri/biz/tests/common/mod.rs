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
