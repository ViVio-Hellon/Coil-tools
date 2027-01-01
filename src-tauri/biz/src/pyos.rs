//! ファイルの扱いを Python と同じにする小さな道具(行の終わり・エラーの文・道の比べ方)

use std::io;
use std::path::{Path, PathBuf};

use crate::source_copy::{abspath, with_suffix};

/// 開かれていて書けない(Windows の共有違反 32・33 も。Python はどちらも PermissionError にする)
pub fn is_held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

/// 書けるか。Python の `os.access(path, os.W_OK)`。Windows は読み取り専用の印だけを見て、フォルダはいつも書けるとする
pub fn writable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        extern "C" {
            fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
        }
        const W_OK: i32 = 2;
        // SAFETY: 終わりの 0 まで入った文字を渡して、答えを聞くだけ
        std::ffi::CString::new(path.as_os_str().as_bytes()).is_ok_and(|p| unsafe { access(p.as_ptr(), W_OK) } == 0)
    }
    #[cfg(not(unix))]
    std::fs::metadata(path).is_ok_and(|m| m.is_dir() || !m.permissions().readonly())
}

/// 書けなかった理由の文。Python の `exc.strerror` に合わせる(英語のまま・番号は付けない)
pub fn reason(e: &io::Error) -> String {
    if is_held(e) {
        return "Permission denied".into();
    }
    if e.kind() == io::ErrorKind::NotFound {
        return "No such file or directory".into();
    }
    system_text(e)
}
/// OS の文そのもの。終わりの点は、Python と同じく落とす
fn system_text(e: &io::Error) -> String {
    let text = e.to_string();
    text.split(" (os error").next().unwrap_or(&text).trim_end_matches(|c: char| c <= ' ' || c == '.').into()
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

/// フォルダを作る(Python の `Path.mkdir(parents=True, exist_ok=True)`)。だめなら `str(OSError)` と同じ文 ──
/// Windows では番号が WinError になり、途中のフォルダを作れなければ、その途中の道が入る
pub fn make_dirs(path: &Path) -> Result<(), String> {
    fn go(path: &Path) -> Result<(), (io::Error, &Path)> {
        match std::fs::create_dir(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let parent = path.parent().filter(|p| !p.as_os_str().is_empty() && *p != path);
                let Some(parent) = parent else { return Err((e, path)) };
                go(parent)?;
                match std::fs::create_dir(path) {
                    Err(e) if !path.is_dir() => Err((e, path)),
                    _ => Ok(()),
                }
            }
            Err(_) if path.is_dir() => Ok(()),
            Err(e) => Err((e, path)),
        }
    }
    go(path).map_err(|(e, at)| if cfg!(windows) { win_error(&e, at) } else { os_error(&e, at) })
}
/// Python の `os.makedirs(path, exist_ok=True)`。途中がファイルのとき、最後のフォルダを作ろうとして断られた理由を返す
/// (`create_dir_all` は途中のファイルのほうの理由を返すので、Windows で画面の文が変わる)
pub fn makedirs(path: &Path) -> io::Result<()> {
    if let Some(head) = path.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        makedirs(head).or_else(|e| if e.kind() == io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) })?;
    }
    std::fs::create_dir(path).or_else(|e| if path.is_dir() { Ok(()) } else { Err(e) })
}

/// Windows の口(フォルダを作る・消す・名前を変える)が断ったときの `str(OSError)`
fn win_error(e: &io::Error, path: &Path) -> String {
    format!("[WinError {}] {}: '{}'", e.raw_os_error().unwrap_or(5), system_text(e), path.display().to_string().replace('\\', "\\\\"))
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
