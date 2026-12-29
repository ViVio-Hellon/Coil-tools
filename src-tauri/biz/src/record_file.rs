//! 作業の記録を月ごとのファイルへ1件ずつ足す(土3。元: `common/record_file.py`)。
//!
//! CSV(Excel で開ける)・JSONL・両方。Excel が開いていて書けないときは「追記待ち」へ足し、次に書けたとき書き足す

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::NaiveDateTime;
use serde_json::{Map, Value as J};

use crate::pyjson::{dumps, dumps_sorted, py_str};
use crate::source_copy::{file_name, with_suffix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Jsonl,
    Both,
}

impl Format {
    /// 設定の値から。知らない値・空は既定(CSV)
    pub fn from_setting(value: &str) -> Self {
        match crate::pynum::strip(value).to_lowercase().as_str() {
            "jsonl" => Self::Jsonl,
            "both" => Self::Both,
            _ => Self::Csv,
        }
    }
    pub fn value(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Jsonl => "jsonl",
            Self::Both => "both",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV(Excel で開ける)",
            Self::Jsonl => "JSONL(1 行 1 件の JSON)",
            Self::Both => "CSV と JSONL の両方",
        }
    }
}

pub const CSV_COLUMNS: [&str; 11] = ["日時", "種類", "内容", "モード", "PC名", "ライン", "利用者", "統合の版", "機能の版",
                                     "中身の指紋", "詳しい中身"];
pub const PENDING_SUFFIX: &str = ".追記待ち";
/// 引き取った追記待ちの名前の終わり。この名前のファイルは二度と書き足さない
pub const CLAIM_SUFFIX: &str = ".処理中";
const BOM: char = '\u{feff}';

/// 「内容」に出すときの項目名
const DEFAULT_LABELS: [(&str, &str); 20] = [
    ("title", "画面"), ("kensaNo", "検査番号"), ("lot", "ロット"), ("no", "No"), ("nos", "No"), ("path", "場所"),
    ("query", "条件"), ("width", "巾"), ("tip", "チップボール"), ("material", "資材重量"), ("label", "取得元"),
    ("asOf", "時点"), ("stale", "古い内容"), ("file", "ファイル"), ("what", "項目"), ("value", "値"), ("reason", "理由"),
    ("changes", "変わったもの"), ("packages", "梱包"), ("notOnLabel", "ラベルに載らない"),
];
/// 決まった列に入れるので「内容」には出さないもの
const HEAD_KEYS: [&str; 4] = ["at", "kind", "version", "who"];

/// その月に書くファイルの名前
pub fn file_names(prefix: &str, month: &str, format: Format) -> Vec<String> {
    let mut out = Vec::new();
    if format != Format::Jsonl {
        out.push(format!("{prefix}_{month}.csv"));
    }
    if format != Format::Csv {
        out.push(format!("{prefix}_{month}.jsonl"));
    }
    out
}

type Labels<'a> = &'a [(&'a str, &'a str)];

fn label<'a>(key: &'a str, extra: Labels<'a>) -> &'a str {
    let find = |t: Labels<'a>| t.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    find(extra).or_else(|| DEFAULT_LABELS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)).unwrap_or(key)
}

fn is_blank(v: &J) -> bool {
    match v {
        J::Null => true,
        J::String(s) => s.is_empty(),
        J::Array(a) => a.is_empty(),
        J::Object(o) => o.is_empty(),
        _ => false,
    }
}

fn text(v: &J, labels: Labels<'_>) -> String {
    match v {
        J::Bool(b) => if *b { "はい" } else { "いいえ" }.into(),
        J::Null => String::new(),
        J::Object(o) => {
            let parts: Vec<String> = o.iter().filter(|(_, v)| !is_blank(v))
                .map(|(k, v)| format!("{}={}", label(k, labels), text(v, labels))).collect();
            if parts.is_empty() { String::new() } else { format!("({})", parts.join("・")) }
        }
        J::Array(a) => a.iter().map(|v| text(v, labels)).collect::<Vec<_>>().join("・"),
        other => py_str(other),
    }
}

/// 「内容」の列。決まった列に入れたもの以外を「項目: 値」で並べる
pub fn summary(entry: &Map<String, J>, labels: Labels<'_>) -> String {
    entry.iter().filter(|(k, v)| !HEAD_KEYS.contains(&k.as_str()) && !is_blank(v))
        .map(|(k, v)| format!("{}: {}", label(k, labels), text(v, labels))).collect::<Vec<_>>().join(" / ")
}

/// 1件を CSV の1行に
pub fn csv_row(entry: &Map<String, J>, version_key: &str, labels: Labels<'_>) -> Vec<String> {
    let top = |k: &str| entry.get(k).map_or(String::new(), py_str);
    let of = |k: &str, sub: &str| entry.get(k).and_then(|v| v.get(sub)).map_or(String::new(), py_str);
    vec![top("at"), top("kind"), summary(entry, labels), of("who", "mode"), of("who", "pc"), of("who", "line"),
         of("who", "user"), of("version", "app"), of("version", version_key), of("version", "stamp"),
         dumps(&J::Object(entry.clone()))]
}

/// Python の `csv.writer`(行末 CRLF。要るときだけ引用符)
pub fn csv_line<S: AsRef<str>>(cells: &[S]) -> String {
    let quote = |s: &str| if s.contains([',', '"', '\r', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.into() };
    let cells: Vec<String> = cells.iter().map(|c| quote(c.as_ref())).collect();
    if cells == [""] { "\"\"\r\n".into() } else { cells.join(",") + "\r\n" }
}

/// CSV を読む(引用符の中の改行も)
pub fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut start) = (false, true);       // start: 欄の頭にいる(引用符が効くのは頭だけ)
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            match c {
                '"' if it.peek() == Some(&'"') => cell.push(it.next().unwrap_or('"')),
                '"' => quoted = false,
                c => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if start => {
                quoted = true;
                start = false;
            }
            ',' => {
                row.push(std::mem::take(&mut cell));
                start = true;
            }
            '\r' | '\n' => {
                if c == '\r' && it.peek() == Some(&'\n') {
                    it.next();
                }
                if !(start && row.is_empty()) {
                    row.push(std::mem::take(&mut cell));
                }
                rows.push(std::mem::take(&mut row));
                start = true;
            }
            c => {
                cell.push(c);
                start = false;
            }
        }
    }
    if !start || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

// ------------------------------------------------------------------ 書く
/// 足す。ファイルが空なら先に見出し。空かどうかは**開いたあとの位置**で見る
fn append_text(path: &Path, text: &str, header: &str) -> io::Result<()> {
    let mut f = OpenOptions::new().append(true).create(true).open(path)?;
    let empty = f.seek(SeekFrom::End(0))? == 0;
    // 1回で書く(見出しと行の間に、ほかの人の行が入らない)
    f.write_all(if empty { format!("{header}{text}") } else { text.into() }.as_bytes())
}

/// 追記待ちを名前を変えて引き取る。無い・引き取れないなら None(今回は混ぜない)
fn claim_pending(pending: &Path) -> Option<(PathBuf, String)> {
    if !pending.exists() {
        return None;
    }
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let claimed = with_suffix(pending, &format!(".{}.{nanos}{CLAIM_SUFFIX}", std::process::id()));
    std::fs::rename(pending, &claimed).ok()?;
    match std::fs::read_to_string(&claimed) {
        Ok(text) => Some((claimed, text)),
        Err(_) => {
            give_back(&claimed, pending);
            None
        }
    }
}

/// 引き取った追記待ちを戻す(本体へ書けなかったとき)
fn give_back(claimed: &Path, pending: &Path) -> bool {
    let run = || -> io::Result<()> {
        if !pending.exists() {
            return std::fs::rename(claimed, pending);
        }
        // あとから新しい追記待ちができていた。古い順に並べて1つにする
        let both = std::fs::read_to_string(claimed)? + &std::fs::read_to_string(pending)?;
        let tmp = with_suffix(pending, &format!("{CLAIM_SUFFIX}.戻し"));
        File::create(&tmp)?.write_all(both.as_bytes())?;
        std::fs::rename(tmp, pending)?;
        std::fs::remove_file(claimed)
    };
    run().is_ok()
}

/// 開かれていて書けない(Windows の共有違反 32・33 も。Python はどちらも PermissionError にする)
fn is_held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

/// 書けなかった理由の文。Python の `exc.strerror` に合わせる(英語のまま・番号は付けない)
fn reason(e: &io::Error) -> String {
    if is_held(e) {
        return "Permission denied".into();
    }
    if e.kind() == io::ErrorKind::NotFound {
        return "No such file or directory".into();
    }
    let text = e.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_string()
}

/// 本体へ足す。書けなければ追記待ちへ。戻り値は知らせる文(書けたら空)
fn write_one(path: &Path, text: &str, header: &str) -> String {
    let pending = with_suffix(path, PENDING_SUFFIX);
    let claimed = claim_pending(&pending);
    let waiting = claimed.as_ref().map_or("", |c| c.1.as_str());
    let Err(e) = append_text(path, &format!("{waiting}{text}"), header) else {
        if let Some((file, _)) = claimed {
            let _ = std::fs::remove_file(file);        // 残っても名前が「…処理中」なので二度と書き足さない
        }
        return String::new();
    };
    let kept = match &claimed {
        Some((file, _)) if !give_back(file, &pending) =>
            format!("。前に書けなかった分は {} に残っています", file_name(file)),
        _ => String::new(),
    };
    if let Err(e2) = append_text(&pending, text, "") {
        return format!("{} に書けません({}){kept}", path.display(), reason(&e2));
    }
    let (name, wait) = (file_name(path), file_name(&pending));
    let head = if is_held(&e) {
        format!("{name} が開かれていて書けません(Excel などで開いているときは閉じてください)。いまは {wait} に足しておき、\
                 閉じたあと次の記録で書き足します")
    } else {
        format!("{name} に書けません。いまは {wait} に足しておき、次の記録で書き足します")
    };
    format!("{head}({}){kept}", reason(&e))
}

/// 1件足す。戻り値は知らせる文(全部書けたら空)。フォルダを作れなければ Err
pub fn append(folder: &Path, prefix: &str, entry: &Map<String, J>, format: Format, version_key: &str,
              labels: Labels<'_>, when: NaiveDateTime) -> io::Result<String> {
    std::fs::create_dir_all(folder)?;
    let mut problems = Vec::new();
    for name in file_names(prefix, &when.format("%Y-%m").to_string(), format) {
        let (text, header) = if name.ends_with(".csv") {
            (csv_line(&csv_row(entry, version_key, labels)), format!("{BOM}{}", csv_line(&CSV_COLUMNS)))
        } else {
            (dumps(&J::Object(entry.clone())) + "\n", String::new())
        };
        let said = write_one(&folder.join(name), &text, &header);
        if !said.is_empty() {
            problems.push(said);
        }
    }
    Ok(problems.join("。"))
}

// ------------------------------------------------------------------ 読む
fn object(text: &str) -> Option<J> {
    serde_json::from_str(text).ok().filter(J::is_object)   // 書きかけ・壊れた行は飛ばす
}

fn from_csv(text: &str, has_header: bool) -> Vec<J> {
    csv_rows(text.trim_start_matches(BOM)).iter().skip(has_header as usize)
        .filter_map(|r| object(r.get(CSV_COLUMNS.len() - 1)?)).collect()
}

/// Python の `str.splitlines()` で切る所(U+2028 なども)
fn from_jsonl(text: &str) -> Vec<J> {
    text.split(['\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}'])
        .filter_map(object).collect()
}

/// その月の記録ぜんぶ(CSV・JSONL・追記待ち)。古い順。両方の形式に書いた同じ中身は1回だけ
pub fn read_month(folder: &Path, prefix: &str, month: &str) -> io::Result<Vec<J>> {
    let read = |name: String| match std::fs::read_to_string(folder.join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    };
    let base = format!("{prefix}_{month}");
    let mut out = from_csv(&read(format!("{base}.csv"))?, true);
    out.extend(from_csv(&read(format!("{base}.csv{PENDING_SUFFIX}"))?, false));
    let mut lines = from_jsonl(&read(format!("{base}.jsonl"))?);
    lines.extend(from_jsonl(&read(format!("{base}.jsonl{PENDING_SUFFIX}"))?));
    let mut left: std::collections::HashMap<String, usize> = Default::default();
    for item in &out {
        *left.entry(dumps_sorted(item)).or_default() += 1;
    }
    for item in lines {
        match left.get_mut(&dumps_sorted(&item)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => out.push(item),
        }
    }
    out.sort_by_cached_key(|x| x.get("at").map_or(String::new(), py_str));
    Ok(out)
}
