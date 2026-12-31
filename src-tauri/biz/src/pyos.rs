//! ファイルの扱いを Python と同じにする小さな道具(行の終わり・エラーの文・道の比べ方)

use std::io;
use std::path::{Path, PathBuf};

use crate::source_copy::{abspath, with_suffix};

/// 開かれていて書けない(Windows の共有違反 32・33 も。Python はどちらも PermissionError にする)
pub fn is_held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

/// 書けなかった理由の文。Python の `exc.strerror` に合わせる(英語のまま・番号は付けない)
pub fn reason(e: &io::Error) -> String {
    if is_held(e) {
        return "Permission denied".into();
    }
    if e.kind() == io::ErrorKind::NotFound {
        return "No such file or directory".into();
    }
    let text = e.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_string()
}

/// Python の `str(OSError)`(番号と、どのファイルか)
pub fn os_error(e: &io::Error, path: &Path) -> String {
    let code = match e.kind() {
        _ if is_held(e) => 13,
        io::ErrorKind::NotFound => 2,
        io::ErrorKind::AlreadyExists => 17,
        _ => e.raw_os_error().unwrap_or(5),
    };
    let quoted = path.display().to_string().replace('\\', "\\\\");
    format!("[Errno {code}] {}: '{quoted}'", reason(e))
}

/// 打たれた道を、Python の `Path(文字)` と同じ形にする(余計な区切りと `.` を除く。`..` は残す)
pub fn tidy(path: &Path) -> PathBuf {
    path.components().collect()
}

/// 設定に打たれた置き場所。相対は**アプリのフォルダから**たどる(元: `config.resolve_dir`)。空なら None
pub fn resolve_dir(text: &str, app_root: &Path) -> Option<PathBuf> {
    let trimmed = crate::pynum::strip(text).trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let path = match trimmed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home().map_or_else(|| trimmed.into(), |h| h.join(rest.trim_start_matches(['/', '\\'])))
        }
        _ => PathBuf::from(trimmed),
    };
    Some(tidy(&if path.is_absolute() { path } else { app_root.join(path) }))
}

/// Python の `write_text`(行の終わりはその PC の形。Windows は CRLF)
pub fn write_text(path: &Path, text: &str) -> io::Result<()> {
    std::fs::write(path, os_text(text))
}

pub fn os_text(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.into() }
}

/// Python の `read_text`(行の終わりを \n にそろえる)
pub fn read_text(path: &Path) -> io::Result<String> {
    Ok(std::fs::read_to_string(path)?.replace("\r\n", "\n").replace('\r', "\n"))
}

/// 別名で書いてから置き換える(途中で落ちても書きかけを残さない)
pub fn replace_text(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = with_suffix(path, ".tmp");
    write_text(&tmp, text)?;
    std::fs::rename(tmp, path)
}

/// リンク・割り当てたドライブをたどった道。まだ無い所は、ある所までたどる
pub fn realpath(path: &Path) -> PathBuf {
    let full = abspath(path);
    for dir in full.ancestors() {
        if let Ok(real) = std::fs::canonicalize(dir) {
            let text = real.to_string_lossy().into_owned();
            let plain = match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
                (Some(rest), _) => PathBuf::from(format!(r"\\{rest}")),
                (None, Some(rest)) => rest.into(),
                _ => real,
            };
            let rest = full.strip_prefix(dir).unwrap_or(Path::new(""));
            return if rest.as_os_str().is_empty() { plain } else { plain.join(rest) };
        }
    }
    full
}

/// その場所が `root` の中か(書いたままの道と、たどった道の両方で比べる)
pub fn inside(root: &Path, path: &Path) -> bool {
    let norm = |p: PathBuf| if cfg!(windows) { PathBuf::from(p.to_string_lossy().to_lowercase()) } else { p };
    let roots = [norm(abspath(root)), norm(realpath(root))];
    [norm(abspath(path)), norm(realpath(path))].iter().any(|p| roots.iter().any(|r| p.starts_with(r)))
}

/// `%名前%`(Windows)・`$名前`・`${名前}` を環境変数で開く。知らない名前はそのまま
pub fn expand_vars(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let c: Vec<char> = text.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    let word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
    while i < c.len() {
        let (name, end) = match c[i] {
            '%' if cfg!(windows) => match c[i + 1..].iter().position(|x| *x == '%') {
                Some(n) => (c[i + 1..i + 1 + n].iter().collect::<String>(), i + n + 2),
                None => (String::new(), i + 1),
            },
            '$' if c.get(i + 1) == Some(&'{') => match c[i + 2..].iter().position(|x| *x == '}') {
                Some(n) => (c[i + 2..i + 2 + n].iter().collect(), i + n + 3),
                None => (String::new(), i + 1),
            },
            '$' => {
                let name: String = c[i + 1..].iter().take_while(|x| word(**x)).collect();
                let n = name.chars().count();
                (name, i + 1 + n)
            }
            _ => (String::new(), i + 1),
        };
        match (!name.is_empty()).then(|| env(&name)).flatten() {
            Some(v) => out.push_str(&v),
            None => out.extend(&c[i..end]),
        }
        i = end;
    }
    out
}
