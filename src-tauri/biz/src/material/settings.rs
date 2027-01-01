//! 設定の口(元: `app/routes/settings.py`)。打つ → 確かめる → 保存 → 取り込み。**保存しただけでは手元は変わらない**

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{json, Value as J};

use super::api::{no, with, Body, Material, Out};
use super::coil_results;
use super::config::{file_name_problem, Places, LINES};
use super::data_sync::{all_ok, second_missing_columns, shown, stale_message, Sync};
use super::distribution::{self, Distribution};
use super::staff;
use crate::ls4_source::is_results_name;
use crate::pena::truthy;
use crate::pyjson::py_str;
use crate::pynum::strip;
use crate::pyos::resolve_dir;
use crate::source_db::{find_named, stem_of};
use crate::storage_places::{place, table};

/// 置き場所の1欄
struct Field {
    key: &'static str,
    label: String,
    detail: &'static str,
    vba: &'static str,
    expect: String,
    default: String,
    optional: bool,
    /// ファイル名の欄なら、その表(空ならフォルダの欄)
    table: &'static str,
}
const LS4: &str = "仕掛当工程";
const KONPO_FILE: &str = "konpo_db_file";
const SECOND_DIR: &str = "lot_db_dir_2";
const SECOND_FILES: [(&str, &str); 2] = super::config::LOT_TABLES;

/// 置き場所の枠(枠ごとに確かめる・保存して取り込み・既定に戻す)
struct Group {
    id: &'static str,
    label: &'static str,
    lead: &'static str,
    keys: &'static [&'static str],
    tables: &'static [&'static str],
}
static GROUPS: [Group; 4] = [
    Group { id: "master", label: "梱包資材マスタのフォルダ", lead: "包装仕様・パレット・リプラサイズ・班員名簿を読む先(VBA PATH_AIM_参照)。",
            keys: &["master_db_dir"], tables: &["包装仕様", "パレット", "リプラサイズ", "班員名簿"] },
    Group { id: "lot", label: "第1パス: 仕掛台帳のフォルダ", lead: "ロット検索と受注情報を読む先(VBA PATH_仕掛_参照)。ファイル名は決まっています。",
            keys: &["lot_db_dir"], tables: &["仕掛引当", "仕掛受注"] },
    Group { id: "konpo", label: "第1パス: 梱包課共有の仕掛フォルダ(LS4LOT)",
            lead: "名前が LS4LOT 以外(実績の形式。例: 実績_LS4)のときだけ読み、コイル外径(内径 + 2 × 肉厚)と\
                   検入数(BOX実績_枚本数)に使います。LS4LOT のままなら読みません(仕様は docs/仕掛ファイルの仕様.md)。",
            keys: &["konpo_db_dir", KONPO_FILE], tables: &["コイル実績"] },
    Group { id: "second", label: "第2パス: 仕掛ファイルのフォルダ",
            lead: "第1パスで見つからないときに見る先(空なら使いません)。第1パスに無いファイルは第2パスから読み、\
                   第1パスに無いロット・受注は第2パスから足します(両方にあれば第1パス)。名前が空なら第1パスと同じ名前。",
            keys: &[SECOND_DIR, "lot_db2_file_hiki", "lot_db2_file_odr", "lot_db2_file_ls4"], tables: &["仕掛引当", "仕掛受注", "コイル実績"] },
];
/// 打ってある値(保存前)
type Typed<'a> = &'a dyn Fn(&str) -> Option<String>;

/// 確かめた結果
struct Seen {
    ok: bool,
    resolved: String,
    message: String,
    found: Vec<String>,
}
fn seen(ok: bool, resolved: impl Into<String>, message: impl Into<String>) -> Seen {
    Seen { ok, resolved: resolved.into(), message: message.into(), found: vec![] }
}
const SECOND_UNUSED: &str = "第2パスのフォルダが空なので、この名前は使いません";

/// 実際に使う場所と打った文字が、アプリのフォルダから見た書き方か
fn is_relative(text: &str) -> bool {
    resolve_dir(text, Path::new("")).is_some_and(|p| !p.is_absolute())
}
fn values_of(body: &Body, key: &str) -> Option<String> {
    // 空・null は「空」
    body.get(key).map(|v| if truthy(v) { strip(&py_str(v)).to_string() } else { String::new() })
}

impl Material {
    fn fields(&self) -> Vec<Field> {
        let k = &self.cfg().known;
        let names: Vec<&str> = k.lot_files.iter().map(|f| f.1.as_str()).collect();
        let lot = |t: &str| self.cfg().lot_file(t).unwrap_or("").to_string();
        let mut out = vec![
            Field { key: "master_db_dir", label: "梱包資材マスタのフォルダ".into(), detail: "包装仕様・パレット・リプラサイズを読む先", vba: "PATH_AIM_参照",
                    expect: k.master_db.clone(), default: shown(&k.master_dir), optional: false, table: "" },
            Field { key: "lot_db_dir", label: "第1パス: 仕掛台帳のフォルダ".into(), detail: "ロット検索と受注情報を読む先", vba: "PATH_仕掛_参照",
                    expect: names.join(", "), default: shown(&k.lot_dir), optional: false, table: "" },
            Field { key: SECOND_DIR, label: "第2パス: 仕掛台帳のフォルダ".into(),
                    detail: "第1パスで見つからないときに見る先。第1パスに無いファイルは第2パスから読み、\
                             第1パスに無いロット・受注は第2パスから足す(両方にあれば第1パス)。空でよい",
                    vba: "PATH_梱包_仕掛",
                    expect: format!("下の「第2パスの名前」(空なら 第1パスと同じ {})", SECOND_FILES.map(|(t, _)| lot(t)).join(", ")),
                    default: String::new(), optional: true, table: "" },
        ];
        out.extend(SECOND_FILES.map(|(table, key)| Field {
            key, label: format!("第2パスの名前: {} の代わり", stem_of(&lot(table))),
            detail: "第2パスのフォルダで探すファイル名(ファイル名だけ。拡張子を省けば .sqlite3 / .db)。\
                     空なら第1パスと同じ名前。名前は変えてよいが、中身の要る列はそろえる約束",
            vba: "", expect: String::new(), default: lot(table), optional: true, table,
        }));
        out.extend([
            Field { key: "konpo_db_dir", label: "第1パス: 梱包課共有の仕掛フォルダ(LS4LOT)".into(),
                    detail: "名前が LS4LOT 以外(実績の形式)のときだけ読み、コイル外径 = 内径 + 2 × 肉厚 にする。\
                             LS4LOT のままなら読まない(受注の外径 MAX を使う)",
                    vba: "", expect: "下の「LS4LOT の名前」".into(), default: shown(&k.konpo_dir), optional: false, table: "" },
            Field { key: KONPO_FILE, label: "第1パス: LS4LOT の名前".into(),
                    detail: "梱包課共有の仕掛フォルダで探すファイル名。LS4LOT 以外の名前(例: 実績_LS4)なら実績の形式で読む\
                             (同じロットはいちばん新しい行。仕様は docs/仕掛ファイルの仕様.md)",
                    vba: "", expect: String::new(), default: k.konpo_file.clone(), optional: true, table: LS4 },
            Field { key: "lot_db2_file_ls4", label: "第2パスの名前: LS4LOT の代わり".into(),
                    detail: "第2パス(仕掛台帳の第2パスのフォルダ)で探す名前。空なら第1パスと同じ名前。\
                             LS4LOT 以外なら実績の形式で読み、第1パスに無いロットの外径を足す",
                    vba: "", expect: String::new(), default: String::new(), optional: true, table: LS4 },
        ]);
        out
    }

    /// いま見に行く場所
    fn resolved(&self, f: &Field, places: &Places) -> String {
        let second = places.lot_dirs.get(1);
        let empty = || "(第2パスのフォルダが空なので使いません)".to_string();
        match f.key {
            "master_db_dir" => shown(&places.master_dir),
            "lot_db_dir" => shown(&places.lot_dirs[0]),
            "konpo_db_dir" => shown(&places.konpo_dir),
            SECOND_DIR => self.cfg().second_dir().map_or(String::new(), |p| shown(&p)),
            key if f.table == LS4 => {
                let first = key == KONPO_FILE;
                let name = if first { &places.konpo_file } else { &places.ls4_file2 };
                if !is_results_name(name) {
                    return format!("{name}(名前が LS4LOT なので読みません。外径は受注の外径 MAX)");
                }
                let Some(folder) = (if first { Some(&places.konpo_dir) } else { second }) else { return empty() };
                find_named(folder, name).map_or_else(|| format!("{name}({} に見つかりません)", folder.display()), |p| shown(&p))
            }
            _ if second.is_none() => empty(),
            _ => places.find_second(f.table).map_or_else(
                || format!("{}(第2パスのフォルダに見つかりません)", places.second_name(f.table).unwrap_or("")), |p| shown(&p)),
        }
    }
    fn field_view(&self, f: &Field, places: &Places, own: &Body) -> J {
        let raw = own.get(f.key).and_then(J::as_str).unwrap_or("");
        json!({"key": f.key, "label": f.label, "detail": f.detail, "vba": f.vba, "expect": f.expect, "optional": f.optional, "value": raw,
               "default": f.default, "using_default": raw.is_empty(), "resolved": self.resolved(f, places), "relative": is_relative(raw)})
    }
    /// その枠で探すファイル
    fn group_files(&self, id: &str, places: &Places) -> String {
        match id {
            "master" => self.cfg().known.master_db.clone(),
            "lot" => SECOND_FILES.map(|(t, _)| self.cfg().lot_file(t).unwrap_or("").to_string()).join(" / "),
            "konpo" => places.konpo_file.clone(),
            _ => SECOND_FILES.iter().filter_map(|(t, _)| places.second_name(t)).chain([places.ls4_file2.as_str()]).collect::<Vec<_>>().join(" / "),
        }
    }

    fn settings_view(&self, conn: &Connection) -> J {
        let (cfg, places) = (self.cfg(), self.cfg().places());
        let (own, imported, worker) = (cfg.own.load(), self.sync.last_import(conn), cfg.worker());
        let fields: Vec<(&str, J)> = self.fields().iter().map(|f| (f.key, self.field_view(f, &places, &own))).collect();
        let groups: Vec<J> = GROUPS.iter().map(|g| {
            let mine: Vec<&J> = g.keys.iter().filter_map(|k| fields.iter().find(|f| f.0 == *k).map(|f| &f.1)).collect();
            let tables: Vec<J> = g.tables.iter().map(|t| {
                let of = |k: &str| imported[t].get(k).cloned().unwrap_or(json!(""));
                json!({"table": t, "at": of("取り込み日時"), "rows": of("件数"), "source": of("元ファイル")})
            }).collect();
            json!({"id": g.id, "label": g.label, "lead": g.lead, "files": self.group_files(g.id, &places), "fields": mine, "tables": tables})
        }).collect();
        let stale = self.sync.stale_now(conn);
        let logs = self.out.log_places();
        json!({
            "about": self.about, "fields": fields.into_iter().map(|f| f.1).collect::<Vec<_>>(), "groups": groups, "line": cfg.line(), "lines": LINES,
            "workers": staff::choices(conn, &cfg.known.workers, &worker), "worker": worker, "auto_import": cfg.auto_import(),
            "imported_at": self.sync.imported_at(conn), "imported": imported, "stale": !stale.is_empty(), "stale_why": stale_message(stale),
            "can_edit_paths": self.session.remains().is_some(), "distribution": Distribution(cfg).summary(),
            "config_path": shown(&cfg.known.user_config), "db_path": shown(&cfg.known.db), "log_dir": logs["log_dir"], "storage": self.storage(&places, &logs),
        })
    }

    /// 保存先の表。**このPCに残るもの**と**複数のPCで共有するもの**を分けて出す
    fn storage(&self, places: &Places, logs: &J) -> J {
        let k = &self.cfg().known;
        let names: Vec<&str> = k.lot_files.iter().map(|f| f.1.as_str()).collect();
        let items = distribution::ITEMS.map(|i| i.1).join("・");
        table(
            vec![
                place("設定ファイル", shown(&k.user_config), "取り込み元の置き場所（梱包資材マスタ・仕掛台帳・予備をどこにするか）・ライン・担当者・起動時の自動取り込み",
                      if k.user_config.exists() { "" } else { "まだありません（設定を保存すると作ります）" }),
                place("作業用DB", shown(&k.db), "取り込んだマスタと仕掛台帳の写し（包装仕様・パレット・リプラサイズ・班員名簿・\
                      仕掛引当・仕掛受注）・発注チェックリスト・発注履歴・取り込みの記録", ""),
                logs["log"].clone(),
            ],
            vec![
                place("梱包資材マスタ", shown(&places.master_dir.join(&k.master_db)),
                      "取り込み元。「マスタ管理」で直すとここへ書きます（手元の写しではなく元のファイル）", ""),
                place("仕掛台帳", shown(&places.lot_dirs[0]), &format!("取り込み元（{}）", names.join(" / ")), "読むだけ（このツールは書き換えません）"),
                place("管理者パスワード", self.out.password_place(), "撹拌した値。梱包明細・ペナラベルと同じ、全ラインで1つ（統合 1.2.75）", ""),
            ],
            vec![
                place("配布設定", shown(&Distribution(self.cfg()).settings_file()), &format!("「配布設定」の面で書き出した値（{items}）"), ""),
                logs["log_dist"].clone(),
            ],
            "取り込み元の場所（どこを見るか）は、このPCの設定ファイルに入っています。ここで変えても、ほかのPCは変わりません\
             （ほかのPCもそろえるときは配布設定）。",
        )
    }

    // -------------------------------------------------------------- 確かめる
    /// 打たれた場所を見に行く。保存はしない。`typed` は同じ枠でいま打ってある値
    fn probe_one(&self, f: &Field, text: &str, typed: Typed) -> Seen {
        let text = strip(text);
        if !f.table.is_empty() {
            return self.probe_file(f, text, typed);
        }
        if text.is_empty() {
            return if f.optional { seen(true, "", "空のままにします(使いません)") } else { seen(true, f.default.as_str(), "空なので既定の場所を使います") };
        }
        let Some(path) = self.cfg().resolve(text) else { return seen(false, "", "読めない書き方です: 道が空です") };
        let at = shown(&path);
        if !path.exists() {
            return seen(false, at, "そこにフォルダがありません(綴りと共有への接続を確認してください)");
        }
        if !path.is_dir() {
            return seen(false, at, "フォルダではなくファイルを指しています");
        }
        // 期待するファイルが在るかまで見る(フォルダだけ在って中身が無い、がいちばん多い)
        if let Err(e) = crate::pyos::called(std::fs::read_dir(&path), &path) {
            return seen(false, at, format!("フォルダを見られません: {e}"));
        }
        let files: Vec<String> = crate::source_db::list_source_files(&path).iter().map(|p| crate::source_copy::file_name(p)).collect();
        if files.is_empty() {
            return seen(false, at, "フォルダはありますが、sqlite3 のファイルが見つかりません");
        }
        Seen { found: files.clone(), ..seen(true, at, format!("{} 件見つかりました", files.len())) }
    }

    fn typed_dir(&self, typed: Typed, key: &str) -> Option<PathBuf> {
        self.cfg().resolve(&typed(key)?)
    }

    /// 使える名前か・そのフォルダにあるか・要る列がそろっているか
    fn probe_file(&self, f: &Field, text: &str, typed: Typed) -> Seen {
        let places = self.cfg().places();
        let mut name = if text.is_empty() { f.default.as_str() } else { text };
        if f.table == LS4 && name.is_empty() {
            name = &places.konpo_file;                     // 空なら第1パスと同じ
        }
        let problem = file_name_problem(name);
        if !problem.is_empty() {
            return seen(false, "", problem);
        }
        if f.table == LS4 && !is_results_name(name) {
            return seen(true, "", "名前が LS4LOT なので資材計算は読みません(外径は受注の外径 MAX)");
        }
        let folder = if f.key == KONPO_FILE { Some(self.typed_dir(typed, "konpo_db_dir").unwrap_or(places.konpo_dir)) }
                     else { self.typed_dir(typed, SECOND_DIR).or_else(|| places.lot_dirs.get(1).cloned()) };
        let Some(folder) = folder else { return seen(true, "", SECOND_UNUSED) };
        let Some(path) = find_named(&folder, name) else {
            let at = folder.display();
            return seen(false, "", if f.table == LS4 { format!("{at} に {name} が見つかりません") }
                                   else { format!("第2パスのフォルダ({at})に {name} が見つかりません") });
        };
        let (missing, short, good) = if f.table == LS4 {
            (coil_results::missing_columns(&path), "見つかりましたが、実績の形式の列が足りません: ",
             "見つかりました・実績の形式の列はそろっています(外径 = 内径 + 2 × 肉厚)")
        } else {
            (second_missing_columns(&path, f.table), "見つかりましたが、足りない列があります: ", "見つかりました・要る列はそろっています")
        };
        if missing.is_empty() { seen(true, shown(&path), good) } else { seen(false, shown(&path), format!("{short}{}", missing.join("・"))) }
    }

    // -------------------------------------------------------------- 口
    fn needs_password(&self, message: &str) -> Option<Out> {
        (!self.session.is_open()).then(|| no(403, "needs_password", message))
    }
    /// 置き場所を変える関門(間違えると、その端末が計算できなくなる)
    fn path_gate(&self) -> Option<Out> {
        self.needs_password("置き場所を変えるにはパスワードが要ります。設定のいちばん上でパスワードを入れてください。")
    }
    fn unwritten(&self) -> Out {
        no(500, "write_failed", format!("設定ファイルに書けません: {}", self.cfg().known.user_config.display()))
    }
    fn viewed(&self, conn: &Connection) -> Out {
        (200, json!({"ok": true, "view": self.settings_view(conn)}))
    }

    pub(super) fn settings_api(&self, conn: &Connection, post: bool, path: &str, body: &Body) -> Out {
        let group = || body.get("group").map_or(String::new(), py_str);
        let group = || GROUPS.iter().find(|g| g.id == group()).ok_or_else(|| no(400, "unknown_group", "知らない枠です"));
        match path {
            "ribbon" => (200, json!({"ok": true, "ribbon": self.ribbon(conn)})),
            "ribbon/import-lot" => self.import_lot(conn),
            "settings" if !post => self.viewed(conn),
            "settings" => self.save_settings(conn, body),
            "settings/probe" => {
                let typed = |key: &str| values_of(body, key);
                let results: Vec<J> = self.fields().iter().filter_map(|f| {
                    let got = self.probe_one(f, &py_str(body.get(f.key)?), &typed);
                    Some(json!({"key": f.key, "ok": got.ok, "resolved": got.resolved, "message": got.message, "found": got.found}))
                }).collect();
                if results.is_empty() { no(400, "no_field", "確かめる欄がありません") } else { (200, json!({"ok": true, "results": results})) }
            }
            "settings/group" => group().map_or_else(|refused| refused, |g| self.save_group(conn, g, body)),
            "settings/group/reset" => group().map_or_else(|refused| refused, |g| self.path_gate().unwrap_or_else(|| {
                g.keys.iter().for_each(|k| {
                    self.cfg().own.clear(k);
                });
                self.viewed(conn)
            })),
            "settings/reset" => {
                let key = body.get("key").map_or(String::new(), py_str);
                if !self.fields().iter().any(|f| f.key == key) {
                    return no(400, "unknown_key", "知らない設定です");
                }
                self.path_gate().unwrap_or_else(|| {
                    self.cfg().own.clear(&key);
                    self.viewed(conn)
                })
            }
            "settings/import" => {
                let tables = self.sync.import_all(conn);
                let total: i64 = tables.iter().map(|t| t.rows).sum();
                (200, json!({"ok": all_ok(&tables), "total": total, "tables": Sync::view(&tables), "view": self.settings_view(conn)}))
            }
            _ => self.distribute(conn, path, body),
        }
    }

    /// まとめて1回で書く(半分だけ変わらないように)
    fn save_settings(&self, conn: &Connection, body: &Body) -> Out {
        let fields = self.fields();
        if fields.iter().any(|f| body.contains_key(f.key)) {
            if let Some(refused) = self.path_gate() {
                return refused;
            }
        }
        let mut values: Vec<(&str, J)> = vec![];
        for f in &fields {
            let Some(value) = values_of(body, f.key) else { continue };
            let problem = if f.table.is_empty() { String::new() } else { file_name_problem(&value) };
            if !problem.is_empty() {
                return no(422, "bad_name", problem);
            }
            values.push((f.key, value.into()));
        }
        let given = |key: &str| body.get(key).map(|v| if truthy(v) { py_str(v) } else { String::new() });
        if let Some(line) = given("line") {
            if !LINES.contains(&line.as_str()) {
                return no(422, "bad_line", format!("ラインは {} です", LINES.join(" / ")));
            }
            values.push(("line", line.into()));
        }
        if let Some(worker) = given("worker") {
            if !staff::is_known(conn, &self.cfg().known.workers, &worker, &self.cfg().worker()) {
                return no(422, "bad_worker", "担当者に選べない名前です(名簿にない/担当ラインが機側ではない)");
            }
            values.push(("worker", worker.into()));
        }
        if let Some(on) = body.get("auto_import") {
            values.push(("auto_import_on_start", truthy(on).into()));
        }
        if values.is_empty() {
            return no(400, "nothing_to_save", "保存するものがありません");
        }
        if self.cfg().own.save(&values) { self.viewed(conn) } else { self.unwritten() }
    }

    /// 1つの枠をまとめて保存し、その枠の分だけ取り込む
    fn save_group(&self, conn: &Connection, g: &Group, body: &Body) -> Out {
        let empty = Body::new();
        let given = match body.get("values") {
            Some(J::Object(o)) => o,
            Some(v) if truthy(v) => return no(400, "bad_values", "値の形が違います"),
            _ => &empty,
        };
        if let Some(refused) = self.path_gate() {
            return refused;
        }
        let fields = self.fields();
        let mut values: Vec<(&str, J)> = vec![];
        for f in g.keys.iter().filter_map(|k| fields.iter().find(|f| f.key == *k)) {
            let Some(value) = values_of(given, f.key) else { continue };
            let (code, problem) = match () {
                _ if !f.table.is_empty() => ("bad_name", file_name_problem(&value)),
                _ if !value.is_empty() && self.cfg().resolve(&value).is_none() => ("bad_path", "読めない書き方です: 道が空です".into()),
                _ => ("", String::new()),
            };
            if !problem.is_empty() {
                return with(no(422, code, format!("{}: {problem}", f.label)), json!({"key": f.key}));
            }
            values.push((f.key, value.into()));
        }
        if !values.is_empty() && !self.cfg().own.save(&values) {
            return self.unwritten();
        }
        let tables = self.sync.import_group(conn, g.id);
        (200, json!({"ok": tables.iter().all(|t| t.ok), "group": g.id, "tables": Sync::view(&tables), "view": self.settings_view(conn)}))
    }

    fn distribute(&self, conn: &Connection, path: &str, body: &Body) -> Out {
        if let Some(refused) = self.needs_password("配布設定を扱うにはパスワードが要ります。設定のいちばん上でパスワードを入れてください。") {
            return refused;
        }
        let d = Distribution(self.cfg());
        let done = match path {
            "settings/distribution/export" => {
                let items = body.get("items").and_then(J::as_array).and_then(|a| a.iter().map(|v| v.as_str().map(String::from)).collect::<Option<Vec<_>>>());
                let Some(items) = items else { return no(400, "bad_input", "入れる項目の形が違います。") };
                d.export(&items)
            }
            "settings/distribution/reapply" => d.reapply(),
            _ => d.remove(),
        };
        match done {
            Ok(message) => with(self.viewed(conn), json!({"message": message})),
            Err(e) if e.failed => no(500, "failed", e.message),
            Err(e) => no(400, "bad_input", e.message),
        }
    }
}
