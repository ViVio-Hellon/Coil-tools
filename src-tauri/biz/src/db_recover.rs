//! 手元のDBが壊れていたときの立て直し(土3。元: `common/db_recover.py`)。退けて(消さずに)作り直す

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use crate::log;
use crate::source_copy::with_suffix;
use crate::sqlite_toolkit::{enable_wal, error_text};

const NAME: &str = "coil_packing_tools.db_recover";
/// 壊れているときの SQLite の言い方
pub const BROKEN_MARKS: [&str; 4] = ["file is not a database", "file is encrypted or is not a database",
                                     "database disk image is malformed", "malformed database schema"];
/// 他が使っているだけのときの言い方
pub const BUSY_MARKS: [&str; 2] = ["locked", "busy"];

/// 壊れていることを言っているか。使用中は壊れているとみなさない
pub fn is_broken(message: &str) -> bool {
    let m = message.to_lowercase();
    !BUSY_MARKS.iter().any(|x| m.contains(x)) && BROKEN_MARKS.iter().any(|x| m.contains(x))
}

/// 手元のDBを開く。待ち時間・WAL・外部キーは Python(`db.get_connection`)と同じ
pub fn open_local(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    enable_wal(&conn);
    Ok(conn)
}

/// 壊れたDBを横へ退ける(消さない)。退けた先。無ければ None。呼ぶ前に接続を閉じておく
pub fn set_aside(path: &Path, label: &str) -> io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let named = |n: u32| path.with_file_name(if n == 1 { format!("{stem}.壊れていた_{stamp}{ext}") }
                                             else { format!("{stem}.壊れていた_{stamp}_{n}{ext}") });
    let target = (1..).map(named).find(|t| !t.exists()).expect("空いた名前");
    std::fs::rename(path, &target)?;
    for side in ["-wal", "-shm", "-journal"] {
        let extra = with_suffix(path, side);
        if extra.exists() {
            let _ = std::fs::rename(extra, with_suffix(&target, side));
        }
    }
    log::error(NAME, &format!("{label}: 手元のDBが壊れていたので、横へ退けて作り直します(消していません。中身は取り込み元から\
                               取り込み直します): {} → {}", path.display(), crate::source_copy::file_name(&target)));
    Ok(Some(target))
}

/// 開いて表を整える(`prepare`)。壊れていたら退けて1度だけやり直す。壊れている以外の失敗はそのまま返す
pub fn open_or_rebuild<T>(
    path: &Path, label: &str, mut prepare: impl FnMut() -> rusqlite::Result<T>,
) -> Result<(T, Option<PathBuf>), String> {
    let why = match prepare() {
        Ok(v) => return Ok((v, None)),
        Err(e) => error_text(&e),
    };
    if !is_broken(&why) {
        return Err(why);
    }
    log::warn(NAME, &format!("{label}: 手元のDBを開けません(壊れています): {why}"));
    let moved = set_aside(path, label).map_err(|e| e.to_string())?;
    prepare().map(|v| (v, moved)).map_err(|e| error_text(&e))
}
