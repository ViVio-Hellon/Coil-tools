//! 起動のときの手元DBの用意と、前の版のデータの引き継ぎ。
//!
//! 前の版(Python で動いていた版)のうち Microsoft Store の Python で動いていた端末は、`%LOCALAPPDATA%\<アプリ>` の中身が
//! `%LOCALAPPDATA%\Packages\PythonSoftwareFoundation.Python.3.x_…\LocalCache\Local\<アプリ>` にある。
//! そこだけにある物・そこの方が新しい物を、いつもの場所へ写す。**元の場所の物は消さない。入れ替える物は名前を変えて残す**

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{backup::Backup, Connection, OpenFlags};
use serde_json::{json, Value as J};
use sha1::{Digest, Sha1};

use crate::db_recover::{open_local, open_or_rebuild};
use crate::log;
use crate::source_copy::{file_name, with_suffix};

const DETAILS_SQL: &str = include_str!("details_schema.sql");
const MATERIAL_SQL: &str = include_str!("material/schema.sql");
const NAME: &str = "coil_packing_tools.startup";
/// あとから足した列 (表, 列, 型と既定値)。業務の記録の表は作り直さない
const ADDED: [(&str, &str, &str); 5] = [
    ("明細出力", "手入力サイズ", "TEXT NOT NULL DEFAULT ''"), ("明細出力", "手入力ロット番号", "TEXT NOT NULL DEFAULT ''"),
    ("明細出力", "履歴ID", "TEXT NOT NULL DEFAULT ''"), ("明細履歴", "モード", "TEXT NOT NULL DEFAULT ''"),
    ("取り込み記録", "目印", "TEXT NOT NULL DEFAULT ''"),
];

fn columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?.query_map([], |r| r.get(1))?.collect()
}
fn add_column(conn: &Connection, table: &str, column: &str, kind: &str) -> rusqlite::Result<()> {
    let have = columns(conn, table)?;
    if !have.is_empty() && !have.iter().any(|c| c == column) {
        log::info(NAME, &format!("{table} に列 {column} を足します"));
        conn.execute_batch(&format!("ALTER TABLE \"{table}\" ADD COLUMN \"{column}\" {kind}"))?;
    }
    Ok(())
}

/// 梱包明細の表(何度当てても同じ)
fn details_schema(conn: &Connection) -> rusqlite::Result<()> {
    // 鮮度の控えの形が古ければ作り直す(控えなので消してよい。次の取り込みで埋まる)
    let have = columns(conn, "取り込み記録")?;
    if !have.is_empty() && !have.iter().any(|c| c == "テーブル") {
        conn.execute_batch("DROP TABLE \"取り込み記録\"")?;
    }
    conn.execute_batch(DETAILS_SQL)?;
    ADDED.iter().try_for_each(|(t, c, k)| add_column(conn, t, c, k))
}
/// 資材計算の表(何度当てても同じ)
fn material_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MATERIAL_SQL)?;
    add_column(conn, "コイル実績", "枚本数", "INTEGER")?;
    ["元の目印", "確かめた日時"].iter().try_for_each(|c| add_column(conn, "取り込み履歴", c, "TEXT NOT NULL DEFAULT ''"))
}

/// 手元DBを用意する。壊れていたので作り直したなら true
pub fn prepare_db(path: &Path, label: &str, material: bool) -> Result<bool, String> {
    let schema = if material { material_schema } else { details_schema };
    open_or_rebuild(path, label, || schema(&open_local(path)?)).map(|(_, aside)| aside.is_some())
}

/// DB を写す(WAL にだけある分も取りこぼさない)。失敗したら中途半端な写しを残さない
pub fn copy_db(from: &Path, to: &Path) -> Result<(), String> {
    let work = || -> rusqlite::Result<()> {
        // 前の版が最後に閉じ損ねた WAL も読めるように、書ける形で開く。中身は変えない
        let src = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        src.busy_timeout(Duration::from_secs(5))?;
        let mut dst = Connection::open(to)?;
        let copy = Backup::new(&src, &mut dst)?;
        copy.run_to_completion(500, Duration::from_millis(5), None)
    };
    work().map_err(|e| {
        let _ = std::fs::remove_file(to);
        e.to_string()
    })
}

/// 資材計算: 旧い置き場所(アプリのフォルダの data)から、この端末の領域へ。新しい側が無いときだけ
pub fn migrate_material(app_root: &Path, db: &Path, user_config: &Path) {
    let old = app_root.join("data");
    let told = |kind: &str, from: &Path, to: &Path, done: Result<(), String>| match done {
        Ok(()) => log::info("coil_tool.config", &format!("利用者ごとの領域へ写しました ── {kind}: {} → {}", from.display(), to.display())),
        Err(why) => log::warn("coil_tool.config", &format!("{kind}を写せませんでした: {why}")),
    };
    let from = old.join("user_config.json");
    if from.exists() && !user_config.exists() {
        told("設定", &from, user_config, std::fs::copy(&from, user_config).map(|_| ()).map_err(|e| e.to_string()));
    }
    let from = old.join("coil_tool.db");
    if from.exists() && !db.exists() {
        told("作業用DB", &from, db, copy_db(&from, db));
    }
}

/// 前の書き出し先(アプリのフォルダの中)の CSV を、いまの既定の場所へ。同じ名前があれば写さない
pub fn carry_exports(old: &Path, new: &Path) {
    let work = || -> std::io::Result<()> {
        if !old.is_dir() || old.canonicalize()? == new.canonicalize().unwrap_or_default() {
            return Ok(());
        }
        std::fs::create_dir_all(new)?;
        for item in std::fs::read_dir(old)?.flatten() {
            let to = new.join(item.file_name());
            if item.path().is_file() && !to.exists() {
                std::fs::copy(item.path(), to)?;
            }
        }
        Ok(())
    };
    if let Err(e) = work() {
        log::warn("meisai.config", &format!("前の書き出し先の CSV を写せませんでした: {e}"));
    }
}

/// 画面の部品の指紋(8桁)。差し替わったかを現場が見分ける
pub fn code_stamp(root: &Path) -> String {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (item.path(), item.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                if !["tests", "tools", "runtime", "logs", "data"].contains(&name.as_str()) {
                    walk(&path, out);
                }
            } else if [".html", ".css", ".js"].iter().any(|e| name.to_lowercase().ends_with(e)) {
                out.push(path);
            }
        }
    }
    let mut files = vec![];
    walk(root, &mut files);
    files.sort();
    let mut h = Sha1::new();
    for path in files {
        if let Ok(bytes) = std::fs::read(&path) {
            h.update(path.strip_prefix(root).unwrap_or(&path).to_string_lossy().as_bytes());
            h.update(bytes);
        }
    }
    h.finalize().iter().take(4).map(|b| format!("{b:02x}")).collect()
}

// ------------------------------------------------------------------ 前の版のデータ
/// 引き継がない物(印・錠・作り直せる控え)
fn skip(name: &str) -> bool {
    ["pycache", "cache", "__pycache__", "instance.json", "state.json", "stop_request.json", "stop_reply.json", ".write-test"].contains(&name)
        || [".lock", ".tmp", "-wal", "-shm", "-journal"].iter().any(|e| name.ends_with(e))
}
fn is_db(name: &str) -> bool {
    [".db", ".sqlite3"].iter().any(|e| name.to_lowercase().ends_with(e))
}
/// 最後に書いた時刻(DB は -wal も見る)。1970年からのミリ秒
fn written(path: &Path) -> u64 {
    let of = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok()
        .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    of(path).max(of(&with_suffix(path, "-wal")))
}
/// Store の Python が使っていた `LocalCache\Local`
pub fn private_places(local: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(local.join("Packages")).into_iter().flatten().flatten()
        .filter(|d| d.file_name().to_string_lossy().starts_with("PythonSoftwareFoundation.Python.3"))
        .map(|d| d.path().join("LocalCache").join("Local")).filter(|p| p.is_dir()).collect();
    out.sort();
    out
}
fn files_in(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(dir.join(rel)).into_iter().flatten().flatten() {
        if skip(&item.file_name().to_string_lossy()) {
            continue;
        }
        let rel = rel.join(item.file_name());
        if item.path().is_dir() { files_in(dir, &rel, out) } else { out.push(rel) }
    }
}
fn set_aside(path: &Path) -> std::io::Result<()> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    for side in ["-wal", "-shm", "-journal", ""] {
        let now = with_suffix(path, side);
        if now.exists() {
            std::fs::rename(&now, path.with_file_name(format!("{}.引き継ぎ前_{stamp}{side}", file_name(path))))?;
        }
    }
    Ok(())
}

/// 引き継いだ結果 (写した物, 写せなかった物)
pub type Carried = (Vec<String>, Vec<String>);

/// 前の版のデータを、いつもの場所へ写す。`places` = (アプリのフォルダの名前, いつもの場所)。`marks` は写した物の控え
///
/// 写すのは、いつもの場所に無い物と、前の版がいつもの場所より後に書いた物だけ。同じ物は2度写さない
pub fn carry_private(local: &Path, places: &[(String, PathBuf)], marks: &Path) -> Carried {
    let (mut done, mut failed) = (vec![], vec![]);
    let private = private_places(local);
    if private.is_empty() {
        return (done, failed);
    }
    let mut seen: BTreeMap<String, u64> =
        std::fs::read_to_string(marks).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    for (name, to_root) in places {
        // 同じ物が複数の Python の下にあれば、最後に書いた方
        let mut newest: BTreeMap<PathBuf, (u64, PathBuf)> = BTreeMap::new();
        for base in &private {
            let mut rels = vec![];
            files_in(&base.join(name), Path::new(""), &mut rels);
            for rel in rels {
                let from = base.join(name).join(&rel);
                let at = written(&from);
                if newest.get(&rel).is_none_or(|(old, _)| at > *old) {
                    newest.insert(rel, (at, from));
                }
            }
        }
        for (rel, (at, from)) in newest {
            let (to, key) = (to_root.join(&rel), from.display().to_string());
            let is_log = rel.starts_with("logs");
            if seen.get(&key).is_some_and(|old| *old >= at) || (to.exists() && (is_log || written(&to) >= at)) {
                continue;
            }
            let work = || -> Result<(), String> {
                std::fs::create_dir_all(to.parent().ok_or("場所がありません")?).map_err(|e| e.to_string())?;
                // 写し終えてから入れ替える(途中で切れても、いまの物を失わない)
                let part = with_suffix(&to, ".引き継ぎ中");
                let _ = std::fs::remove_file(&part);
                if is_db(&file_name(&from)) {
                    copy_db(&from, &part)?;
                } else {
                    std::fs::copy(&from, &part).map_err(|e| e.to_string())?;
                }
                if to.exists() {
                    set_aside(&to).map_err(|e| e.to_string())?;
                }
                std::fs::rename(&part, &to).map_err(|e| e.to_string())
            };
            match work() {
                Ok(()) => {
                    seen.insert(key, at);
                    done.push(format!("{name}/{}", rel.display()));
                }
                Err(why) => failed.push(format!("{name}/{}: {why}", rel.display())),
            }
        }
    }
    if !done.is_empty() {
        let text: J = json!(seen);
        if let Err(e) = std::fs::create_dir_all(marks.parent().unwrap_or(Path::new("."))).and_then(|_| std::fs::write(marks, text.to_string())) {
            failed.push(format!("引き継ぎの控え: {e}"));
        }
    }
    (done, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("coil-startup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn later(path: &Path, secs: u64) {
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn 表は何度当てても同じで_前の列だけのdbにも足す() {
        let dir = temp("schema");
        for material in [false, true] {
            let path = dir.join(format!("{material}.db"));
            assert!(!prepare_db(&path, "試験", material).unwrap());
            assert!(!prepare_db(&path, "試験", material).unwrap());
        }
        let old = dir.join("old.db");
        let conn = Connection::open(&old).unwrap();
        conn.execute_batch("CREATE TABLE 取り込み記録 (名前 TEXT); CREATE TABLE コイル実績 (ロット番号 TEXT)").unwrap();
        drop(conn);
        prepare_db(&old, "試験", false).unwrap();
        let conn = Connection::open(&old).unwrap();
        assert!(columns(&conn, "取り込み記録").unwrap().contains(&"目印".to_string()));
        add_column(&conn, "コイル実績", "枚本数", "INTEGER").unwrap();
        assert_eq!(columns(&conn, "コイル実績").unwrap(), ["ロット番号", "枚本数"]);
        std::fs::write(dir.join("broken.db"), "これはDBではありません。".repeat(200)).unwrap();
        assert!(prepare_db(&dir.join("broken.db"), "試験", false).unwrap(), "壊れていたら退けて作り直す");
    }

    #[test]
    fn 前の版のデータは_無い物と新しい物だけを写し_元もいまの物も消さない() {
        let local = temp("carry");
        let store = local.join("Packages/PythonSoftwareFoundation.Python.3.12_x/LocalCache/Local/PackingDetails");
        std::fs::create_dir_all(store.join("data")).unwrap();
        std::fs::create_dir_all(store.join("runtime")).unwrap();
        std::fs::write(store.join("runtime/main.lock"), "{}").unwrap();
        std::fs::write(store.join("data/user_config.json"), "{\"a\":1}").unwrap();
        // WAL にだけある行も写る
        let src = Connection::open(store.join("data/packing_details.db")).unwrap();
        src.pragma_update(None, "journal_mode", "WAL").unwrap();
        src.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (7)").unwrap();
        let (to, marks) = (local.join("PackingDetails"), local.join("marks.json"));
        let places = [("PackingDetails".to_string(), to.clone())];
        let (done, failed) = carry_private(&local, &places, &marks);
        assert_eq!((done.len(), failed.len()), (2, 0), "{done:?} {failed:?}");
        assert!(!to.join("runtime/main.lock").exists());
        let read = || Connection::open(to.join("data/packing_details.db")).unwrap().query_row("SELECT x FROM t", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(read(), 7);
        assert!(store.join("data/user_config.json").exists());
        // もう一度: 何もしない。こちらで書いたあとも、前の版が使われなければ戻さない
        std::fs::write(to.join("data/user_config.json"), "{\"a\":2}").unwrap();
        assert_eq!(carry_private(&local, &places, &marks).0.len(), 0);
        assert!(std::fs::read_to_string(to.join("data/user_config.json")).unwrap().contains('2'));
        // 前の版に戻して使ったあと: 新しい方を写し、いまの物は名前を変えて残す
        std::fs::write(store.join("data/user_config.json"), "{\"a\":3}").unwrap();
        later(&store.join("data/user_config.json"), 60);
        assert_eq!(carry_private(&local, &places, &marks).0.len(), 1);
        assert!(std::fs::read_to_string(to.join("data/user_config.json")).unwrap().contains('3'));
        let kept = std::fs::read_dir(to.join("data")).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("引き継ぎ前")).count();
        assert_eq!(kept, 1);
    }
}
