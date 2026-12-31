//! 資材重量の読み方(ペ1。元: `repositories/material_repo.py` の `MaterialRepository`・`csv_text.py`)。
//!
//! 読む順: SQLite → Access → **設定で指定した** CSV → 前に読んだ内容(届かないとき) → 止める。
//! 同梱の `data/資材重量.csv` はサンプル値なので読まない(間違った NW・GW のラベルが黙って刷れてしまう)

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};
use serde_json::{json, Value as J};

use super::access_bridge::AccessBridge;
use super::material_table::MaterialTable;
use super::size_extra::{cell, open_read};
use crate::log;
use crate::pynum::{strip, Value};
use crate::pyos::os_error;
use crate::source_copy::abspath;
use crate::source_db::decode_cp932;
use crate::sqlite_toolkit::error_text;

const LOG: &str = "modules.packing_pena_label.app.repositories.material_repo";
pub const TABLE_NAME: &str = "資材重量";
pub const ACCDB_NAME: &str = "梱包資材マスタ.accdb";

/// 取得元の呼び名(画面の札・記録と同じ)
pub fn source_label(source: &str) -> &str {
    match source {
        "sqlite" => "SQLite",
        "access" => "Access(ACE)",
        "csv" => "CSV",
        _ => "",
    }
}

/// 参照先と読み方の設定
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Places {
    pub accdb_dir: String,
    pub csv: String,
    pub db: String,
    pub prefer_access: bool,
}

/// 取得元の印(場所・更新日時・大きさ・`-wal` の大きさと更新日時)。**読む前に**取る
pub(crate) type Stamp = (PathBuf, SystemTime, u64, Option<(u64, SystemTime)>);

pub(crate) fn stamp(path: &Path) -> Option<Stamp> {
    let of = |p: &Path| std::fs::metadata(p).and_then(|m| Ok((m.len(), m.modified()?))).ok();
    let (size, at) = of(path)?;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    Some((abspath(path), at, size, of(Path::new(&wal))))
}

/// マスタの CSV の文字。UTF-8(BOM あり・なし)で読めなければ Shift_JIS(Excel で保存した CSV)
pub fn csv_text(path: &Path) -> Result<String, String> {
    let raw = std::fs::read(path).map_err(|e| os_error(&e, path))?;
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    if let Ok(t) = std::str::from_utf8(body) {
        return Ok(t.into());
    }
    decode_cp932(&raw, false).ok_or_else(|| {
        // Python の UnicodeDecodeError と同じ文
        let at = (0..raw.len()).rev().find(|n| decode_cp932(&raw[..*n], false).is_some()).unwrap_or(0);
        let what = if at + 1 == raw.len() { "incomplete" } else { "illegal" };
        format!("'cp932' codec can't decode byte 0x{:02x} in position {at}: {what} multibyte sequence", raw[at])
    })
}

/// CSV の行(空行は除く)
pub fn csv_rows(path: &Path) -> Result<Vec<Vec<String>>, String> {
    Ok(crate::record_file::csv_rows(&csv_text(path)?).into_iter().filter(|r| r.iter().any(|c| !strip(c).is_empty())).collect())
}

fn load_sqlite(path: &str) -> Result<MaterialTable, String> {
    let read = || -> rusqlite::Result<MaterialTable> {
        let conn = open_read(Path::new(path), Duration::from_secs(10))?;
        let mut st = conn.prepare(&format!("SELECT * FROM \"{TABLE_NAME}\""))?;
        let fields: Vec<String> = st.column_names().into_iter().map(Into::into).collect();
        let (mut rows, mut out) = (st.query([])?, vec![]);
        while let Some(r) = rows.next()? {
            let row: rusqlite::Result<Vec<Value>> = (0..fields.len()).map(|i| Ok(match cell(r.get_ref(i)?) {
                Value::Null => Value::Null,
                v => Value::Text(v.py_str()),
            })).collect();
            out.push(row?);
        }
        Ok(MaterialTable::new(fields.clone(), out, path))
    };
    let table = read().map_err(|e| error_text(&e))?;
    log::debug(LOG, &format!("SQLite から資材マスタを読みました: {path} ({} 件)", table.records.len()));
    Ok(table)
}

fn load_csv(path: &str) -> Result<MaterialTable, String> {
    let mut rows = csv_rows(Path::new(path))?.into_iter();
    let fields = rows.next().unwrap_or_default().iter().map(|c| strip(c).to_string()).collect();
    Ok(MaterialTable::new(fields, rows.map(|r| r.into_iter().map(Value::Text).collect()).collect(), path))
}

struct Kept {
    table: Arc<MaterialTable>,
    stamp: Option<Stamp>,
    /// 鮮度を確かめた時(進むだけの時計)
    at: Instant,
    read_at: DateTime<Local>,
}

/// 資材重量の取得元と、いま使っている内容
pub struct MaterialRepo {
    places: Places,
    pub bridge: AccessBridge,
    /// 鮮度を確かめる間。0 なら毎回
    pub refresh: Duration,
    /// いま使っている内容の取得元("sqlite" "access" "csv"。まだなら空)
    pub last_source: &'static str,
    pub last_error: String,
    /// 届かず、前に読んだ内容で動いているか
    pub serving_stale: bool,
    kept: Option<Kept>,
}

const TIME: &str = "%Y-%m-%d %H:%M:%S";

impl MaterialRepo {
    pub fn new(places: Places, bridge: AccessBridge, refresh: Duration) -> Self {
        Self { places, bridge, refresh, last_source: "", last_error: String::new(), serving_stale: false, kept: None }
    }

    pub fn db_path(&self) -> &str {
        &self.places.db
    }
    pub fn csv_path(&self) -> &str {
        &self.places.csv
    }
    /// 参照先フォルダーの 梱包資材マスタ.accdb(設定が空なら空)
    pub fn accdb_path(&self) -> String {
        match self.places.accdb_dir.as_str() {
            "" => String::new(),
            dir => Path::new(dir).join(ACCDB_NAME).display().to_string(),
        }
    }
    fn access_usable(&self) -> bool {
        self.places.prefer_access && !self.places.accdb_dir.is_empty() && self.bridge.available()
    }

    /// いま読むべき取得元(種類, 場所)
    fn source(&self) -> (&'static str, String) {
        if !self.places.db.is_empty() && Path::new(&self.places.db).exists() {
            return ("sqlite", self.places.db.clone());
        }
        if self.access_usable() {
            return ("access", self.accdb_path());
        }
        (if self.places.csv.is_empty() { "" } else { "csv" }, self.places.csv.clone())
    }

    /// 設定でいちばん先に読むことになっている取得元
    pub fn preferred_source(&self) -> &'static str {
        if !self.places.db.is_empty() {
            "sqlite"
        } else if self.access_usable() {
            "access"
        } else if !self.places.csv.is_empty() {
            "csv"
        } else {
            ""
        }
    }

    /// 読み直すべきか。`check_now` は、古い単重で計算しては困る場面(SQLite と CSV は毎回読み直す)
    pub fn is_stale(&self, check_now: bool) -> bool {
        let Some(kept) = &self.kept else { return true };
        if !check_now && !self.refresh.is_zero() && kept.at.elapsed() < self.refresh {
            return false;
        }
        let (kind, path) = self.source();
        self.serving_stale || (check_now && matches!(kind, "sqlite" | "csv")) || stamp(Path::new(&path)) != kept.stamp
    }

    /// 資材重量を読む。`Err` は、何が読めなかったか・どこを見ればよいかの文(画面にそのまま出す)
    pub fn load(&mut self, check_now: bool) -> Result<Arc<MaterialTable>, String> {
        if let Some(kept) = self.kept.as_ref().filter(|_| !self.is_stale(check_now)) {
            return Ok(kept.table.clone());
        }
        let before = self.kept.as_ref().map(|k| k.table.clone());
        let table = self.read()?;
        let sorted = |t: &MaterialTable| {
            let mut u = t.units().to_vec();
            u.sort();
            u
        };
        if before.is_some_and(|b| sorted(&b) != sorted(&table)) {
            log::info(LOG, &format!("資材マスタの中身が変わっていたので読み直しました: {}", self.source().1));
        }
        Ok(table)
    }

    fn read(&mut self) -> Result<Arc<MaterialTable>, String> {
        let mut errors: Vec<String> = vec![];
        let Places { csv, db, .. } = self.places.clone();
        if !db.is_empty() {
            if Path::new(&db).exists() {
                let mark = stamp(Path::new(&db));
                match load_sqlite(&db) {
                    Ok(t) => return Ok(self.remember(t, mark, "sqlite", &[])),
                    Err(why) => {
                        log::warn(LOG, &format!("SQLite を読めません、次の取得元を試します: {why}"));
                        errors.push(format!("SQLite: {why}"));
                    }
                }
            } else {
                errors.push(format!("梱包資材マスタ(SQLite): {db} が見つかりません"));
            }
        }
        if self.access_usable() {
            let path = self.accdb_path();
            let mark = stamp(Path::new(&path));
            match self.bridge.fetch(Path::new(&path), TABLE_NAME) {
                Ok((fields, records)) => return Ok(self.remember(MaterialTable::new(fields, records, &path), mark, "access", &[])),
                Err(why) => {
                    log::warn(LOG, &format!("Access を読めません、次の取得元を試します: {why}"));
                    errors.push(format!("Access: {path} を読めません（{why}）"));
                }
            }
        }
        if !csv.is_empty() {
            if Path::new(&csv).exists() {
                let mark = stamp(Path::new(&csv));
                match load_csv(&csv) {
                    Ok(t) => return Ok(self.remember(t, mark, "csv", &errors)),
                    Err(why) => errors.push(format!("CSV: {csv} を読めません（{why}）")),
                }
            } else {
                errors.push(format!("CSV: {csv} が見つかりません"));
            }
        }
        self.last_error = errors.join("; ");
        // 届かないだけなら、前に読んだ内容で続ける(ラインの途中で通信が切れても止めない)
        if let Some(kept) = &mut self.kept {
            log::warn(LOG, &format!("資材マスタを読み直せないため、直前の内容で継続します: {}", self.last_error));
            kept.at = Instant::now();
            self.serving_stale = true;
            return Ok(kept.table.clone());
        }
        self.last_source = "";
        Err(self.why_unreadable(&errors))
    }

    fn why_unreadable(&self, errors: &[String]) -> String {
        let p = &self.places;
        let access = p.prefer_access && !p.accdb_dir.is_empty();
        let mut lines = vec!["資材マスタを読めないため、計算を止めました。このまま計算すると、ラベルの NW・GW が正しくなりません。".to_string()];
        if p.db.is_empty() && p.csv.is_empty() && !access {
            lines.push("・資材マスタの参照先が設定されていません(設定の「梱包資材マスタ(SQLite)」または「資材マスタの参照先フォルダー」)。".into());
        } else if p.db.is_empty() && p.csv.is_empty() && !self.bridge.available() {
            lines.push(format!("・Access の参照先 {} は、この PC では読めません(Windows の cscript が使えません)。", self.accdb_path()));
        }
        lines.extend(errors.iter().map(|e| format!("・{e}")));
        lines.push("確かめること: 共有フォルダに届くか(ネットワーク・サーバーが止まっていないか)、設定の資材マスタの参照先が合っているか。".into());
        lines.push("届くようになったら、もう一度「計算」を押してください。".into());
        lines.join("\n")
    }

    fn remember(&mut self, table: MaterialTable, stamp: Option<Stamp>, source: &'static str, errors: &[String]) -> Arc<MaterialTable> {
        let table = Arc::new(table);
        (self.last_source, self.last_error, self.serving_stale) = (source, errors.join("; "), false);
        self.kept = Some(Kept { table: table.clone(), stamp, at: Instant::now(), read_at: Local::now() });
        table
    }

    /// いま使っている資材重量の素性(計算・印刷の記録に残す)
    pub fn describe(&self) -> J {
        let preferred = self.preferred_source();
        let stamp = self.kept.as_ref().and_then(|k| k.stamp.as_ref());
        json!({
            "source": self.last_source, "label": if self.last_source.is_empty() { "未読込" } else { source_label(self.last_source) },
            "stale": self.serving_stale, "preferred": preferred, "preferredLabel": source_label(preferred),
            "fallback": !preferred.is_empty() && !self.last_source.is_empty() && self.last_source != preferred,
            "path": stamp.map_or(String::new(), |s| s.0.display().to_string()),
            "asOf": stamp.map_or(String::new(), |s| DateTime::<Local>::from(s.1).format(TIME).to_string()),
            "readAt": self.read_at(),
        })
    }
    fn read_at(&self) -> String {
        self.kept.as_ref().map_or(String::new(), |k| k.read_at.format(TIME).to_string())
    }

    /// 診断の画面
    pub fn cache_info(&self) -> J {
        json!({
            "cached": self.kept.is_some(), "source": self.last_source, "sourcePath": self.source().1, "loadedAt": self.read_at(),
            "ageSec": self.kept.as_ref().map(|k| (k.at.elapsed().as_secs_f64() * 10.0).round() / 10.0),
            "refreshSec": self.refresh.as_secs(), "lastError": self.last_error, "servingStale": self.serving_stale,
        })
    }

    /// 設定が変わった。参照先が変わったら、覚えを捨てて次に読み直す。変わったか
    pub fn reconfigure(&mut self, places: Places, timeout: Duration, refresh: Duration) -> bool {
        let changed = places != self.places;
        (self.bridge.timeout, self.refresh) = (timeout, refresh);
        if changed {
            self.places = places;
            self.clear();
            log::info(LOG, &format!("資材マスタの参照先を変更しました: sqlite={} accdb={} csv={} access={}", self.places.db, self.places.accdb_dir,
                                    self.places.csv, self.places.prefer_access));
        }
        changed
    }

    pub fn clear(&mut self) {
        (self.kept, self.serving_stale) = (None, false);
    }
}
