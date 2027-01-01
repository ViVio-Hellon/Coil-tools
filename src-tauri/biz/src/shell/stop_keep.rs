//! 強制で止める前に、保存していない入力を控えに残し、次の起動で知らせる(元: `common/stop_keep.py`)。
//!
//! 業務のデータには書かない。`%LOCALAPPDATA%\CoilPackingTools\data\停止控え\` に**控え**として書き、次の起動で
//! 画面の入力は並べて見せ(欄へは戻さない)、資材計算の作業はそのまま戻す

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value as J};

use super::remote_stop::{local, now, write_json, WAITING_SCREEN};
use crate::log;
use crate::logs::names_in;
use crate::pena::truthy;
use crate::pyjson::py_str;
use crate::pynum::{py_float, strip};
use crate::pyos::os_error;

const LOG: &str = "coil_packing_tools.stop_keep";
const PREFIX: &str = "控え-";
const MATERIAL: &str = "資材計算の作業";

/// 資材計算の作業を戻した結果
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Restored {
    Done,
    /// いま別の作業がある
    Busy,
    /// 作業の持ち主に渡せなかった
    NotYet,
    /// 控えが読めない
    Broken,
}

pub struct StopKeep {
    pub dir: PathBuf,
    /// 知らせた一言 → その控え
    shown: Mutex<Vec<(String, PathBuf)>>,
}

fn text(v: &J, key: &str) -> String {
    v.get(key).filter(|x| truthy(x)).map_or(String::new(), |x| strip(&py_str(x)).into())
}
fn material_label(data: &J) -> String {
    let (lot, order) = (text(data, "LOT"), data.get("order").map_or(String::new(), |o| text(o, "受注番号")));
    let parts: Vec<String> = [("LOT", lot), ("受注", order)].into_iter().filter(|(_, t)| !t.is_empty()).map(|(k, t)| format!("{k} {t}")).collect();
    if parts.is_empty() { MATERIAL.into() } else { format!("{MATERIAL}({})", parts.join("・")) }
}
fn list(data: &J, key: &str) -> Vec<J> {
    data.get(key).and_then(J::as_array).cloned().unwrap_or_default()
}
fn field_text(fields: &[&J]) -> String {
    let parts: Vec<String> = fields.iter().take(30).map(|f| {
        let (screen, label) = (text(f, "screen"), text(f, "label"));
        let value = f.get("value").filter(|v| truthy(v)).map_or(String::new(), py_str);
        format!("{}{}「{value}」", if screen.is_empty() { screen } else { screen + " " }, if label.is_empty() { "(名前の無い欄)" } else { &label })
    }).collect();
    let more = if fields.len() > 30 { format!(" ほか {} 欄", fields.len() - 30) } else { String::new() };
    parts.join("、") + &more
}

impl StopKeep {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, shown: Mutex::default() }
    }
    fn write(&self, path: &Path, data: &J) -> bool {
        write_json(path, data).map_err(|why| log::error(LOG, &format!("保存していない入力の控えを書けませんでした({}): {why}", path.display()))).is_ok()
    }

    /// 控えに書く。**書くものが無い(Ok・空)と、書けなかった(Err)を分ける**。`material` の Err は、作業を読めなかった
    pub fn save(&self, names: Vec<String>, fields: Vec<J>, material: Result<Option<J>, ()>) -> Result<Vec<String>, Vec<String>> {
        let names: Vec<String> = names.into_iter().filter(|n| n != WAITING_SCREEN).collect();
        let complete = material.is_ok();
        let material = material.ok().flatten().filter(|m| !text(m, "LOT").is_empty());
        let end = |saved: Vec<String>| if complete { Ok(saved) } else { Err(saved) };
        if names.is_empty() && fields.is_empty() && material.is_none() {
            return end(vec![]);
        }
        let path = self.dir.join(format!("{PREFIX}{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S")));
        if !self.write(&path, &json!({"saved_at": now(), "screens": names, "fields": fields, "material": material})) {
            return Err(vec![]);
        }
        let mut saved = if names.is_empty() && !fields.is_empty() { vec!["画面の入力".into()] } else { names };
        saved.extend(material.as_ref().map(material_label));
        log::warn(LOG, &format!("保存していない入力を控えに残しました(管理者以外停止で強制で止める前): {} ({})", saved.join("、"), path.display()));
        end(saved)
    }

    fn done(&self, path: &Path) {
        let dir = self.dir.join("戻した");
        let to = dir.join(path.file_name().unwrap_or_default());
        if let Err(e) = crate::pyos::make_dirs(&dir).and_then(|()| crate::pyos::rename(path, &to)) {
            log::warn(LOG, &format!("知らせた控えを移せませんでした(次の起動でもう一度知らせます): {}", os_error(&e, path)));
        }
    }

    /// 控えがあれば、資材計算の作業を戻し(`put`)、消えた画面の入力を知らせる。知らせる一言を返す。
    /// 画面の入力の控えは、利用者が知らせを閉じるまで片付けない。作業は戻した時点で控えから外す(二度戻さない)
    pub fn restore(&self, put: &dyn Fn(&J) -> Restored) -> Vec<String> {
        let mut notes = vec![];
        for path in names_in(&self.dir).iter().filter(|n| n.starts_with(PREFIX) && n.ends_with(".json")).map(|n| self.dir.join(n)) {
            let read = std::fs::read_to_string(&path).map_err(|e| os_error(&e, &path))
                .and_then(|t| serde_json::from_str::<J>(&t).map_err(|e| e.to_string()))
                .and_then(|v| if v.is_object() { Ok(v) } else { Err("中身が JSON のまとまりではありません".into()) });
            let mut data = match read {
                Ok(data) => data,
                Err(why) => {
                    log::warn(LOG, &format!("停止の控えを読めないので知らせませんでした(控えは残しています: {}): {why}", path.display()));
                    continue;
                }
            };
            let at = data.get("saved_at").filter(|v| truthy(v)).map_or(Some(0.0), |v| v.as_f64().or_else(|| py_float(v.as_str()?)));
            let when = at.map_or("前回".into(), |at| local(at, "%m/%d %H:%M"));
            let (mut found, mut keep_material) = (vec![], false);
            let material = data.get("material").filter(|m| m.is_object()).cloned();
            if let Some(m) = &material {
                let got = put(m);
                let head = format!("{when} に管理者の停止で保存できなかった{}", material_label(m));
                keep_material = matches!(got, Restored::Busy | Restored::NotYet);
                found.push(head + match got {
                    Restored::Done => "を戻しました(まだチェックリストへ積んでいません)。資材計算の画面で確かめてください。要らなければ「はじめから」で消してください。",
                    Restored::Busy => "の控えがありますが、いま別の作業があるので戻しませんでした(次の起動でもう一度ためします)。",
                    Restored::NotYet => "の控えがありますが、まだ戻せていません(次の起動でもう一度ためします)。",
                    Restored::Broken => "を戻せませんでした(控えが読めません)。",
                });
            }
            let screens: Vec<String> = list(&data, "screens").iter().map(py_str).collect();
            let fields = list(&data, "fields");
            let fields: Vec<&J> = fields.iter().filter(|f| f.is_object()).collect();
            let screen_note = (!screens.is_empty() || !fields.is_empty()).then(|| {
                let names = if screens.is_empty() { String::new() } else { format!(": {}", screens.join("、")) };
                let values = if fields.is_empty() { String::new() } else { format!("打っていた値: {}。", field_text(&fields)) };
                format!("{when} に管理者の停止で保存できずに消えた入力があります{names}。{values}確かめて打ち直してください(控え: {})",
                        path.file_name().unwrap_or_default().to_string_lossy())
            });
            found.extend(screen_note.clone());
            found.iter().for_each(|n| log::warn(LOG, n));
            notes.append(&mut found);
            if screen_note.is_none() && !keep_material {
                self.done(&path);
                continue;
            }
            if material.is_some() && !keep_material {
                data["material"] = J::Null;
                data["material_restored_at"] = json!(now());
                if !self.write(&path, &data) {
                    self.done(&path);                           // 外せなければ、二度戻さないよう控えごと片付ける
                    continue;
                }
            }
            if let Some(note) = screen_note {
                self.shown.lock().unwrap_or_else(|e| e.into_inner()).push((note, path));
            }
        }
        notes
    }

    /// 利用者が知らせを閉じた。その控えを `戻した\` へ移す
    pub fn acknowledge(&self, seen: &[String]) {
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        shown.retain(|(note, path)| {
            let gone = seen.contains(note);
            if gone && path.exists() {
                self.done(path);
            }
            !gone
        });
    }
}
