//! ラベル台紙一覧(共有マスタの `ラベル台紙一覧` 表。元: `services/label_sheet_master.py`)。サイズ構成の シート名・型番 を上書きする

use std::path::Path;
use std::time::{Duration, Instant};

use super::size_extra::{cell, file_stamp, open_read, py_int, Stamp, REFRESH};
use super::size_master::{Overlay, SizeMaster};
use crate::pynum::Value;

const LOG: &str = "modules.packing_pena_label.app.services.label_sheet_master";
pub const TABLE_NAME: &str = "ラベル台紙一覧";

fn read(path: &Path) -> rusqlite::Result<Overlay> {
    let conn = open_read(path, Duration::from_secs(10))?;
    let mut st = conn.prepare(&format!("SELECT \"管理番号\",\"シート名\",\"型番\" FROM \"{TABLE_NAME}\""))?;
    let (mut rows, mut out) = (st.query([])?, Overlay::new());
    while let Some(r) = rows.next()? {
        let text = |i: usize| -> rusqlite::Result<String> {
            Ok(match cell(r.get_ref(i)?) {
                Value::Null => String::new(),
                v => v.py_str(),
            })
        };
        if let Some(ob) = py_int(&cell(r.get_ref(0)?)) {
            out.insert(ob, (text(1)?, text(2)?));
        }
    }
    Ok(out)
}

/// 読んだ内容の覚え。一時的に読めないときは、前に読めた内容で続ける
#[derive(Debug)]
pub struct LabelSheetMaster {
    refresh: Duration,
    rows: Overlay,
    pub last_error: String,
    /// 前の内容で続けているか
    pub serving_stale: bool,
    seen: Option<(Stamp, Instant)>,
}

impl Default for LabelSheetMaster {
    fn default() -> Self {
        Self::new(REFRESH)
    }
}

impl LabelSheetMaster {
    pub fn new(refresh: Duration) -> Self {
        Self { refresh, rows: Overlay::new(), last_error: String::new(), serving_stale: false, seen: None }
    }

    pub fn invalidate(&mut self) {
        self.seen = None;
    }

    pub fn rows(&self) -> &Overlay {
        &self.rows
    }

    pub fn load(&mut self, path: &Path, force: bool) -> &Overlay {
        if path.as_os_str().is_empty() {
            (self.rows, self.last_error, self.serving_stale) = (Overlay::new(), String::new(), false);
            return &self.rows;
        }
        if !path.exists() {
            self.last_error = format!("見つかりません: {}", path.display());
            return if self.rows.is_empty() { &self.rows } else { self.keep_previous() };
        }
        if !force && self.seen.as_ref().is_some_and(|s| s.1.elapsed() < self.refresh) {
            return &self.rows;
        }
        let stamp = file_stamp(path);
        if let Some(seen) = self.seen.as_mut().filter(|s| !force && stamp.as_ref() == Some(&s.0)) {
            seen.1 = Instant::now();
            return &self.rows;
        }
        match read(path) {
            Ok(rows) => {
                crate::log::info(LOG, &format!("{TABLE_NAME} を読みました: {} 件 ({})", rows.len(), path.display()));
                (self.rows, self.last_error, self.serving_stale) = (rows, String::new(), false);
                self.seen = stamp.map(|s| (s, Instant::now()));
            }
            Err(e) => {
                self.last_error = crate::sqlite_toolkit::error_text(&e);
                let absent = self.last_error.to_lowercase().contains("no such table");
                if !absent && !self.rows.is_empty() {
                    return self.keep_previous();
                }
                crate::log::info(LOG, &format!("{TABLE_NAME} を読めません（JSON の値を使います）: {}", self.last_error));
                (self.rows, self.serving_stale) = (Overlay::new(), false);
                // 「無い」と覚えるのは、表が無いと確かめられたときだけ
                self.seen = stamp.filter(|_| absent).map(|s| (s, Instant::now()));
            }
        }
        &self.rows
    }

    fn keep_previous(&mut self) -> &Overlay {
        (self.serving_stale, self.seen) = (true, None);
        crate::log::warn(LOG, &format!("{TABLE_NAME} を読めないため、前に読めた内容で続けます: {}", self.last_error));
        &self.rows
    }

    /// サイズ構成へ上書きする。変えた数
    pub fn apply_to(&mut self, master: &mut SizeMaster, path: &Path, force: bool) -> usize {
        master.apply_label_overlay(self.load(path, force).clone())
    }
}
