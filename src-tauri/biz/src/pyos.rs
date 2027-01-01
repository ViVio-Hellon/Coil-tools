//! ファイルの扱いを Python と同じにする小さな道具(行の終わり・エラーの文・道の比べ方)

use std::io;
use std::path::{Path, PathBuf};

use crate::source_copy::{abspath, with_suffix};

/// Python が投げる `OSError` と同じ文を持ったエラー(`told` が作る)。`{e}` で `str(OSError)` になる
#[derive(Debug)]
struct Told {
    strerror: String,
    text: String,
}
impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Told {}

fn of_told(e: &io::Error) -> Option<&Told> {
    e.get_ref()?.downcast_ref()
}

/// Windows の番号 → C の実行時の番号と文。Python の `open()` の失敗はこちらで出る(表は UCRT の `_dosmaperr`)
fn crt(raw: i32) -> (i32, &'static str) {
    match raw {
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => (2, "No such file or directory"),
        4 => (24, "Too many open files"),
        5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => (13, "Permission denied"),
        6 | 114 | 130 => (9, "Bad file descriptor"),
        7..=9 | 1816 => (12, "Not enough space"),
        17 => (18, "Improper link"),
        80 | 183 => (17, "File exists"),
        109 => (32, "Broken pipe"),
        112 => (28, "No space left on device"),
        145 => (41, "Directory not empty"),
        _ => (22, "Invalid argument"),
    }
}

/// 開かれていて書けない(Windows の共有違反 32・33 も。Python はどちらも PermissionError にする)
pub fn is_held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || (cfg!(windows) && e.raw_os_error().is_some_and(|n| crt(n).0 == 13))
}

/// OS が断った理由を、Python の文にして持たせる。`win32` は、Python が Windows の口をじかに呼ぶもの
/// (フォルダを作る・消す・名前を変える・大きさと日時を見る・一覧)。番号が WinError になり、文も OS のもの。
/// `open()` で開くもの(読む・書く)は C の実行時の番号と文になる
fn told(e: io::Error, win32: bool, path: &Path, to: Option<&Path>) -> io::Error {
    let Some(raw) = e.raw_os_error() else { return e };
    let (code, strerror) = match (cfg!(windows), win32) {
        (true, true) => (format!("WinError {raw}"), system_text(&e)),
        (true, false) => (format!("Errno {}", crt(raw).0), crt(raw).1.into()),
        _ => (format!("Errno {raw}"), system_text(&e)),
    };
    let quoted = |p: &Path| format!("'{}'", p.display().to_string().replace('\\', "\\\\"));
    let to = to.map_or(String::new(), |t| format!(" -> {}", quoted(t)));
    let kind = if is_held(&e) { io::ErrorKind::PermissionDenied } else { e.kind() };
    io::Error::new(kind, Told { text: format!("[{code}] {strerror}: {}{to}", quoted(path)), strerror })
}
/// 開く・読む・書く
pub fn opened<T>(done: io::Result<T>, path: &Path) -> io::Result<T> {
    done.map_err(|e| told(e, false, path, None))
}
/// フォルダを作る・消す・大きさと日時・一覧
pub fn called<T>(done: io::Result<T>, path: &Path) -> io::Result<T> {
    done.map_err(|e| told(e, true, path, None))
}
/// 名前を変える(`os.replace` `Path.rename`)
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to).map_err(|e| told(e, true, from, Some(to)))
}
pub fn remove_file(path: &Path) -> io::Result<()> {
    called(std::fs::remove_file(path), path)
}
pub fn metadata(path: &Path) -> io::Result<std::fs::Metadata> {
    called(std::fs::metadata(path), path)
}
/// 丸ごと消す(`shutil.rmtree`)。消せなければ、**引っかかったその1つ**の道が理由に入る
pub fn remove_tree(path: &Path) -> io::Result<()> {
    fn gone(done: io::Result<()>) -> io::Result<()> {
        done.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
    fn empty(dir: &Path) -> io::Result<()> {
        let (dirs, files): (Vec<_>, Vec<_>) = called(std::fs::read_dir(dir), dir)?.flatten()
            .partition(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        for sub in &dirs {
            gone(empty(&sub.path()))?;
        }
        for sub in &dirs {
            gone(called(std::fs::remove_dir(sub.path()), &sub.path()))?;
        }
        files.iter().try_for_each(|f| gone(remove_file(&f.path())))
    }
    empty(path)?;
    called(std::fs::remove_dir(path), path)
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
    match (of_told(e), e.raw_os_error()) {
        (Some(t), _) => t.strerror.clone(),
        (_, Some(raw)) if cfg!(windows) => crt(raw).1.into(),
        _ if is_held(e) => "Permission denied".into(),
        _ if e.kind() == io::ErrorKind::NotFound => "No such file or directory".into(),
        _ => system_text(e),
    }
}
/// OS の文そのもの。終わりの点は、Python と同じく落とす
fn system_text(e: &io::Error) -> String {
    let text = e.to_string();
    text.split(" (os error").next().unwrap_or(&text).trim_end_matches(|c: char| c <= ' ' || c == '.').into()
}

/// Python の `str(OSError)`(番号と、どのファイルか)。`path` は、道をまだ持っていないエラー(開く・読む・書く)に付ける
pub fn os_error(e: &io::Error, path: &Path) -> String {
    if let Some(t) = of_told(e) {
        return t.text.clone();
    }
    let code = match e.kind() {
        _ if cfg!(windows) && e.raw_os_error().is_some() => crt(e.raw_os_error().unwrap_or(0)).0,
        _ if is_held(e) => 13,
        io::ErrorKind::NotFound => 2,
        io::ErrorKind::AlreadyExists => 17,
        _ => e.raw_os_error().unwrap_or(5),
    };
    let quoted = path.display().to_string().replace('\\', "\\\\");
    format!("[Errno {code}] {}: '{quoted}'", reason(e))
}

/// フォルダを作る(Python の `Path.mkdir(parents=True, exist_ok=True)`)。途中のフォルダを作れなければ、その途中の道が理由に入る
pub fn make_dirs(path: &Path) -> io::Result<()> {
    match std::fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match path.parent().filter(|p| !p.as_os_str().is_empty() && *p != path) {
                Some(parent) => make_dirs(parent)?,
                None => return called(Err(e), path),
            }
            called(std::fs::create_dir(path), path).or_else(|e| if path.is_dir() { Ok(()) } else { Err(e) })
        }
        Err(_) if path.is_dir() => Ok(()),
        done => called(done, path),
    }
}
/// Python の `os.makedirs(path, exist_ok=True)`。途中がファイルのとき、最後のフォルダを作ろうとして断られた理由になる
/// (`make_dirs` は途中のファイルのほうの理由)
pub fn makedirs(path: &Path) -> io::Result<()> {
    if let Some(head) = path.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        makedirs(head).or_else(|e| if e.kind() == io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) })?;
    }
    called(std::fs::create_dir(path), path).or_else(|e| if path.is_dir() { Ok(()) } else { Err(e) })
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
    opened(std::fs::write(path, os_text(text)), path)
}

pub fn os_text(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.into() }
}

/// Python の `read_text`(行の終わりを \n にそろえる)
pub fn read_text(path: &Path) -> io::Result<String> {
    Ok(opened(std::fs::read_to_string(path), path)?.replace("\r\n", "\n").replace('\r', "\n"))
}

/// 別名で書いてから置き換える(途中で落ちても書きかけを残さない)
pub fn replace_text(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        make_dirs(dir)?;
    }
    let tmp = with_suffix(path, ".tmp");
    write_text(&tmp, text)?;
    rename(&tmp, path)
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
