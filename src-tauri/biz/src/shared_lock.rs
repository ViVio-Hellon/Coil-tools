//! 共有フォルダの鍵と時計(元: `meisai/shared_settings._locked`・`common/shared_clock.py`)。
//!
//! 鍵は「無ければ作る(あれば失敗)」。Python の版が動いている PC とも同じ鍵で順番を待つ。
//! 鍵の古さは**共有フォルダの時計**で測る(時計の進んだ PC が、使っている最中の鍵を消さないため)

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::log;
use crate::pyos::{is_held, os_error};
use crate::sqlite_toolkit::now_db_string;

const NAME: &str = "meisai.shared_settings";
const WAIT: Duration = Duration::from_secs(5);
/// これより古い鍵は、書いた端末が落ちて残ったものとみなす
const STALE_SEC: f64 = 30.0;
/// Windows では、鍵を外している最中のファイルを作ろうとすると断られる。この秒数続けば本当に書けない
const DENIED: Duration = Duration::from_secs(2);

/// 掴んでいる鍵。落とすと外れる
#[derive(Debug)]
pub struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) fn epoch(t: SystemTime) -> f64 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

/// 共有フォルダの「いま」。小さなファイルを書いて、付いた更新日時を見る。確かめられなければ None
pub fn clock(folder: &Path) -> Option<SystemTime> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mark = epoch(SystemTime::now()).to_bits() ^ NEXT.fetch_add(1, Ordering::Relaxed);
    let probe = folder.join(format!(".時計確認_{}_{:08x}.tmp", std::process::id(), mark as u32));
    let seen = std::fs::write(&probe, b"").and_then(|()| crate::pyos::metadata(&probe)?.modified());
    let _ = std::fs::remove_file(&probe);
    seen.map_err(|e| {
        log::warn("coil_packing_tools.shared_clock",
                  &format!("共有フォルダの時計を確かめられません: {} ({})", os_error(&e, &probe), folder.display()));
    }).ok()
}

/// 共有フォルダの時計 − この PC の時計(秒)
fn offset(folder: &Path) -> f64 {
    let before = epoch(SystemTime::now());
    match clock(folder) {
        Some(at) => epoch(at) - (before + epoch(SystemTime::now())) / 2.0,
        None => {
            log::warn(NAME, &format!("共有フォルダの時計を確かめられないので、この PC の時計で鍵の古さを測ります: {}", folder.display()));
            0.0
        }
    }
}

/// 共有に鍵を置いて、書くのを1台ずつにする。`who` は「PC名 / ログインID」(鍵の中に残す)
pub fn lock(folder: &Path, name: &str, who: &str) -> Result<Lock, String> {
    let path = folder.join(name);
    let deadline = Instant::now() + WAIT;
    let mut denied_until = None;
    let mut ahead = None;
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let lock = Lock(path);
                file.write_all(format!("{who} {}", now_db_string()).as_bytes())
                    .map_err(|e| format!("共有フォルダに書けません: {}", os_error(&e, &lock.0)))?;
                return Ok(lock);
            }
            Err(e) if is_held(&e) => {
                if Instant::now() > *denied_until.get_or_insert_with(|| Instant::now() + DENIED) {
                    return Err(format!("共有フォルダに書けません: {}", os_error(&e, &path)));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let ahead = *ahead.get_or_insert_with(|| offset(folder));
                let age = match crate::pyos::metadata(&path).and_then(|m| m.modified()) {
                    Ok(at) => epoch(SystemTime::now()) + ahead - epoch(at),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("共有の鍵を確かめられません: {}", os_error(&e, &path))),
                };
                if age > STALE_SEC {
                    log::warn(NAME, &format!("共有の鍵が{age:.0}秒残っていたので外します: {}", path.display()));
                    if std::fs::remove_file(&path).is_ok() {
                        continue;
                    }
                }
                if Instant::now() > deadline {
                    return Err("ほかの端末が共有の設定を書き換えています。少し待ってからもう一度押してください。".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("共有フォルダに書けません: {}", os_error(&e, &path))),
        }
    }
}
