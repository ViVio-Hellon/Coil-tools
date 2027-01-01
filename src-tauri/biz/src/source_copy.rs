//! 共有の sqlite3 は、読む前に必ず手元へ写す(土2。元: `common/source_copy.py`)。
//!
//! - 本体と `-wal`・`-journal` を一緒に写す(`-shm` は手元で作り直される)
//! - 写している間に書き換わったら写し直す
//! - 中身の目印が同じでも、前の写しを使い回すのは 10 秒まで
//! - 写しは毎回別の名前(前の写しを誰かが開いていても止まらない)

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::log;

const NAME: &str = "coil_packing_tools.source_copy";
pub const SIDECARS: [&str; 2] = ["-wal", "-journal"];

/// 目印。本体と付属ファイルの(大きさ, 更新時刻)
pub type Stamp = Vec<Option<(u64, SystemTime)>>;

/// 名前の後ろに足した道(`x.db` → `x.db-wal`)
pub fn with_suffix(path: &Path, extra: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(extra);
    s.into()
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// 絶対の道。`..` は文字の上でたたむ(共有には問い合わせない)
pub fn abspath(path: &Path) -> PathBuf {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for part in full.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// 同じファイルを同じ鍵にする(Windows は大文字小文字・区切りを区別しない)
fn key_of(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows) { text.replace('/', "\\").to_lowercase() } else { text }
}

/// 中身が変わったかの目印。本体が無ければ None。読めなければエラー(「無い」と分ける)
pub fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    let mut parts = Stamp::new();
    for extra in ["", SIDECARS[0], SIDECARS[1]] {
        match crate::pyos::metadata(&with_suffix(path, extra)) {
            Ok(m) => parts.push(Some((m.len(), m.modified()?))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => parts.push(None),
            Err(e) => return Err(e),
        }
    }
    Ok(parts[0].is_some().then_some(parts))
}

struct Known {
    stamp: Stamp,
    path: PathBuf,
    copied_at: Instant,
}

/// 写す人。アプリでは `shared()` の1つだけを使う
pub struct Copier {
    /// 書き換わったときに写し直す回数・待つ秒
    pub retries: u32,
    pub wait: Duration,
    /// 前の写しを使い回してよい長さ
    pub reuse: Duration,
    /// 写した直後に呼ぶ(試験で「写している間に書き換わった」を作る)
    pub after_copy: Option<Box<dyn Fn(&Path) + Send + Sync>>,
    dir: Mutex<Option<PathBuf>>,
    known: Mutex<HashMap<String, Known>>,
}

static COUNTER: AtomicU64 = AtomicU64::new(1);
static SHARED: LazyLock<Copier> = LazyLock::new(Copier::default);

/// アプリ全体で使う1つ
pub fn shared() -> &'static Copier {
    &SHARED
}

impl Default for Copier {
    fn default() -> Self {
        Self {
            retries: 3,
            wait: Duration::from_millis(500),
            reuse: Duration::from_secs(10),
            after_copy: None,
            dir: Mutex::default(),
            known: Mutex::default(),
        }
    }
}

fn remove(path: &Path) {
    for extra in ["", SIDECARS[0], SIDECARS[1], "-shm"] {
        let _ = std::fs::remove_file(with_suffix(path, extra)); // 開いている写しは消せない。終わるときに消える
    }
}

impl Copier {
    /// 写しの置き場所(この PC の一時フォルダの下)
    pub fn copy_dir(&self) -> io::Result<PathBuf> {
        let mut dir = self.dir.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = dir.as_ref().filter(|d| d.exists()) {
            return Ok(d.clone());
        }
        loop {
            let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let made = std::env::temp_dir().join(format!("cpt_src_{}_{nanos:x}_{n}", std::process::id()));
            match std::fs::create_dir(&made) {
                Ok(()) => {
                    *dir = Some(made.clone());
                    return Ok(made);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// 手元へ写した実体の場所。中身が前と同じなら前の写し。写せなければ理由
    pub fn local_copy(&self, path: &Path) -> Result<PathBuf, String> {
        let src = abspath(path);
        let (key, name) = (key_of(&src), file_name(&src));
        let failed = |e: io::Error| format!("{name} を手元へ写せませんでした: {e}");
        let look = || stamp(&src).map_err(failed)?.ok_or_else(|| format!("ファイルが見つかりません: {}", src.display()));
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 1..=self.retries {
            let before = look()?;
            if let Some(k) = known.get(&key) {
                if k.stamp == before && k.path.exists() && k.copied_at.elapsed() < self.reuse {
                    return Ok(k.path.clone());
                }
            }
            let ext = src.extension().map_or_else(String::new, |e| format!(".{}", e.to_string_lossy()));
            let dest = self.copy_dir().map_err(failed)?
                .join(format!("copy_{}{ext}", COUNTER.fetch_add(1, Ordering::Relaxed)));
            if let Err(e) = copy_set(&src, &dest) {
                remove(&dest);
                return Err(failed(e));
            }
            if let Some(hook) = &self.after_copy {
                hook(&src);
            }
            if look()? == before {
                log::info(NAME, &format!("取り込み元を手元へ写しました: {} → {}", src.display(), dest.display()));
                if let Some(old) = known.insert(key, Known { stamp: before, path: dest.clone(), copied_at: Instant::now() }) {
                    remove(&old.path);
                }
                return Ok(dest);
            }
            remove(&dest);
            log::info(NAME, &format!("{name}: 写している間に書き換わりました({attempt}回目)。写し直します"));
            std::thread::sleep(self.wait);
        }
        Err(format!("{name} を手元へ写せませんでした: 写している間に書き換わりました\
                     (上流が書き込み中かもしれません。少し待ってからもう一度)"))
    }

    /// 前に写したもの(元に届かないときに、前の中身で読むため)
    pub fn previous(&self, path: &Path) -> Option<PathBuf> {
        let known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.get(&key_of(&abspath(path))).map(|k| k.path.clone()).filter(|p| p.exists())
    }

    /// 覚えた写しを忘れる(書き戻したあと)。None なら全部
    pub fn forget(&self, path: Option<&Path>) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        match path {
            Some(p) => {
                known.remove(&key_of(&abspath(p)));
            }
            None => known.clear(),
        }
    }

    /// 写しを片付ける(アプリが終わるときに呼ぶ。Python は atexit)
    pub fn cleanup(&self) {
        self.forget(None);
        if let Some(dir) = self.dir.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// 付属ファイル → 本体の順に写す
fn copy_set(src: &Path, dest: &Path) -> io::Result<()> {
    for extra in SIDECARS {
        let side = with_suffix(src, extra);
        if side.exists() {
            copy_bytes(&side, &with_suffix(dest, extra))?;
        }
    }
    copy_bytes(src, dest)
}

/// 中身だけを写す(読み取り専用などの属性は写さない。写しを消せなくなるため)
fn copy_bytes(src: &Path, dest: &Path) -> io::Result<()> {
    let (mut from, mut to) = (crate::pyos::opened(std::fs::File::open(src), src)?, crate::pyos::opened(std::fs::File::create(dest), dest)?);
    crate::pyos::opened(io::copy(&mut from, &mut to), src).map(drop)
}
