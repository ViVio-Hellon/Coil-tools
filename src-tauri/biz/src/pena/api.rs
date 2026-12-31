//! 画面のボタンに答える(ペ1・ペ3・ペ4。元: `routes/api.py`)。1つの道に1つの答え

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Map, Value as J};

use super::config::Config;
use super::form::{filter_alnum_upper, filter_numeric_text, number, or_empty, FormState};
use super::label_align::{self, AlignResult, Calibration};
use super::master_admin::{self as admin, Fail, Who};
use super::material_repo::{source_label, MaterialRepo, Places};
use super::material_table as M;
use super::pages::{calibration, known_sizes, Pena};
use super::size_extra::py_int;
use super::{access_bridge::AccessBridge, all_size::Order, csv_sample, distribution, html_escape as esc, record, settings, size_extra, to_value, truthy};
use crate::log;
use crate::pyjson::py_str;
use crate::pynum::{digit, strip};
use crate::query;

const LOG: &str = "modules.packing_pena_label.app.routes.api";
type Body = Map<String, J>;
/// 番号と中身。予期しない失敗は理由(エラーの記録を作って 500 にする)
pub type Reply = Result<(u16, J), String>;

/// 作業の状態・設定を書き換える口。入力画面を持っていない画面からは受け付けない
const WRITES: [&str; 21] = [
    "select-size", "select-checkbox", "apply-weight", "lot-lookup", "calc-tare", "calc-list", "clear", "all-size/prepare", "all-size/submit",
    "settings/save", "settings/reset", "label/align", "settings/distribution/export", "settings/distribution/reapply", "settings/distribution/remove",
    "settings/distribution/build", "reload-materials", "master/save", "master/delete", "settings/visible-sizes", "settings/size-add",
];
/// 接続テストで、あるかを確かめる資材
const REQUIRED: [&str; 12] = [
    M::MAT_PIN, "チップボール1000ф", M::MAT_SUT, M::MAT_ESA, M::MAT_POR, M::MAT_PET, M::MAT_PAR, M::MAT_DRY, M::MAT_HB, M::MAT_HB_OCT, M::MAT_HB590, M::MAT_HB530,
];

fn warn(message: impl Into<String>) -> J {
    json!({"ok": false, "level": "warn", "message": message.into()})
}
fn need_password(message: impl Into<String>) -> J {
    json!({"ok": false, "level": "warn", "needPassword": true, "message": message.into()})
}
/// 画面から来た `visible`。無い・分からないなら None(変えない)
fn visible(body: &Body) -> Option<bool> {
    match body.get("visible")? {
        J::Bool(b) => Some(*b),
        J::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        J::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}
/// この画面が使えないときの断り(HTTP 409)
pub fn screen_taken() -> J {
    json!({"ok": false, "level": "error", "screenTaken": true,
           "message": "この画面は使用中ではありません。\n別の画面で操作されています。この画面を使うには読み込み直してください。"})
}

// ------------------------------------------------------------------ マスタ管理
/// マスタを直したいもの(場所・だれが・合言葉の照合)
pub struct MasterCall<'a> {
    pub path: &'a str,
    pub who: &'a Who,
    pub password_ok: &'a dyn Fn(&str) -> bool,
    /// 書いたあとに呼ぶ(台紙の一覧を重ね直す)
    pub changed: &'a dyn Fn(),
}

/// `tables` `rows` `save` `delete`
pub fn master(what: &str, body: &Body, call: &MasterCall) -> Reply {
    let refused = |kind: &str, message: &str| Ok((admin::status(kind), json!({"ok": false, "level": "warn", "refuse": kind, "message": message})));
    let of = |k: &str| or_empty(body.get(k));
    let (path, table) = (call.path, of("table"));
    let done = match what {
        "tables" => {
            let why = admin::why_not(path);
            Ok(json!({"ok": true, "tables": admin::tables(path), "editable": why.is_empty(), "whyNot": why, "sourcePath": path}))
        }
        "rows" => {
            let dir = Some(of("sortDir")).filter(|d| !d.is_empty()).unwrap_or_else(|| "asc".into());
            admin::page(path, &table, &of("keyword"), &of("sort"), &dir).map(|mut page| {
                page.insert("ok".into(), true.into());
                page.into()
            })
        }
        // 直す・消す。全員の計算と印刷に響くので、合言葉が要る
        _ => {
            let save = what == "save";
            if !(call.password_ok)(&of("password")) {
                let mut no = need_password("マスタの書き換えには合言葉が要ります。");
                no["refuse"] = json!(admin::NOT_ALLOWED);
                return Ok((admin::status(admin::NOT_ALLOWED), no));
            }
            let given = body.get("rowId").unwrap_or(&J::Null);
            let new = save && (given.is_null() || given == "" || given == "new");
            let id = if given.is_array() || given.is_object() { None } else { py_int(&to_value(given)) };
            if id.is_none() && !new {
                return refused(admin::BAD_VALUE, "行の指定が不正です");
            }
            let done = if save {
                admin::save_row(path, &table, id.filter(|_| !new), body.get("values").unwrap_or(&J::Null), call.who)
            } else {
                admin::delete_row(path, &table, id.unwrap_or(0), call.who)
            };
            done.map(|mut body| {
                (call.changed)();
                body["level"] = "info".into();
                body
            })
        }
    };
    match done {
        Ok(body) => Ok((200, body)),
        Err(Fail::Refused(kind, message)) => refused(kind, &message),
        Err(Fail::Broken(why)) => Err(why),
    }
}

impl Pena {
    fn who(&self) -> Who {
        let who = record::who(&self.wf.cfg());
        let of = |k: &str| who[k].as_str().unwrap_or("").to_string();
        Who { pc: of("pc"), line: of("line"), user: of("user"), mode: of("mode") }
    }
    fn password_ok(&self, body: &Body) -> bool {
        self.outside.password_ok(&or_empty(body.get("password")))
    }

    /// `path` は `/api/` から後ろ
    pub fn api(&self, path: &str, body: &Body) -> Reply {
        // 使用権を持っていない画面からの書き換えは受け付けない(名乗らない相手は画面ではないので通す)
        let screen = or_empty(body.get("screenId"));
        if WRITES.contains(&path) && !strip(&screen).is_empty() && !self.screens.is_active(&screen) {
            return Ok((409, screen_taken()));
        }
        if let Some(what) = path.strip_prefix("master/").filter(|w| ["tables", "rows", "save", "delete"].contains(w)) {
            return master(what, body, &MasterCall {
                path: &self.wf.db_path(), who: &self.who(), password_ok: &|given| self.outside.password_ok(given),
                changed: &|| {
                    self.wf.refresh_label_sheets(true);
                },
            });
        }
        let wf = &self.wf;
        let state = || -> Result<FormState, String> {
            let mut st = wf.load_state()?;
            let cur = body.get("current").unwrap_or(&J::Null);
            (number(cur.get("selectedOb"))?, number(cur.get("selectedCb"))?);
            st.merge(body.get("current").unwrap_or(&J::Null));
            Ok(st)
        };
        let of = |k: &str| or_empty(body.get(k));
        let combo = || strip(&of("comboText")).to_string();
        let ok = |mut more: J| {
            more["ok"] = json!(true);
            more
        };
        let out = match path {
            "health" => self.health(),
            "state" => json!({"ok": true, "state": wf.load_state()?.to_json()}),
            "select-size" => wf.select_size(&mut state()?, number(body.get("obIdx"))?)?,
            "select-checkbox" if body.get("named").is_some_and(truthy) => wf.select_checkbox(&mut state()?, 0, true)?,
            "select-checkbox" => wf.select_checkbox(&mut state()?, number(body.get("cbIdx"))?, false)?,
            "apply-weight" => wf.apply_weight(&mut state()?)?,
            "lot-lookup" => wf.lookup_lot(&mut state()?, &of("lotNo"))?,
            "calc-tare" => wf.calc_tare(&mut state()?)?,
            "progress" => ok(wf.progress()),
            // 印刷用の別のタブから届く(入力画面でなくてよい)
            "print-log" => {
                let args: Vec<_> = query::parse(of("search").trim_start_matches('?')).into_iter().filter(|a| !a.1.is_empty()).collect();
                wf.record_print(&of("path"), &args, false, "")?
            }
            "calc-list" => {
                let st = state()?;
                wf.save_state(&st)?;
                wf.calc_list(&st)?
            }
            "clear" => wf.clear_all(&mut state()?)?,
            "print-targets" => wf.print_targets(&state()?)?,
            "quick-height" => {
                let st = state()?;
                let raw = of("coilCount");
                // 本数は 1 以上の整数だけ
                let digits: Option<String> = strip(&raw).chars().map(|c| digit(c).map(|d| char::from(b'0' + d))).collect();
                match digits.and_then(|d| d.parse::<f64>().ok()).filter(|n| *n > 0.0) {
                    Some(n) => wf.quick_height(&st, n)?,
                    None => warn("コイル積み数は 1 以上の整数で入力してください"),
                }
            }
            "materials" => self.materials(),
            "reload-materials" => {
                wf.materials().clear();
                self.materials()
            }
            "shutdown" if self.outside.stop() => json!({"ok": true, "message": "停止要求を受け付けました"}),
            "shutdown" => json!({"ok": false, "message": "停止要求を受け付けられません"}),
            "all-size/prepare" => wf.all_size.prepare(&wf.store, &combo())?,
            "all-size/submit" => {
                let w = ["w1", "w2", "w4", "w5"].map(|k| filter_numeric_text(&of(k)));
                let three = body.get("threeDigit").filter(|v| !v.is_null()).map(truthy);
                wf.all_size.submit(&wf.store, &Order { combo: combo(), kensa_no: filter_alnum_upper(&of("kensaNo")), three, w })?
            }
            "all-size/print-targets" => wf.all_size.print_targets(&wf.store, &combo())?,
            "settings/save" => self.settings_save(body)?,
            "settings/test-master" => self.test_master(body)?,
            "settings/csv-sample" => csv_sample::write_sample(&wf.cfg(), &of("key"), body.get("path")),
            "settings/check-path" => settings::check_input(&wf.cfg(), &of("key"), body.get("value").unwrap_or(&J::Null)),
            "settings/reset" => {
                // 参照先のパスも戻るので、合言葉が要る
                if !self.password_ok(body) {
                    return Ok((200, need_password("既定へ戻すには合言葉が要ります(参照先のパスも戻るため)。")));
                }
                let done = settings::reset(&wf.cfg())?;
                self.reread();
                done
            }
            "settings/check-password" if of("password").is_empty() => json!({"ok": false, "valid": false, "level": "warn", "message": "合言葉が空です"}),
            "settings/check-password" if self.password_ok(body) =>
                json!({"ok": true, "valid": true, "message": "合言葉は合っています。このままパスの変更やマスタの書き換えができます。"}),
            "settings/check-password" => json!({"ok": false, "valid": false, "level": "warn", "message": "合言葉が違います"}),
            "settings/visible-sizes" => return self.visible_sizes(body),
            "settings/size-add" => return self.size_add(body),
            "label/align" => self.label_align(body)?,
            "settings/distribution/state" => json!({"ok": true, "distribution": distribution::summary(&wf.cfg())}),
            "settings/distribution/export" => {
                let cfg = wf.cfg();
                distribution::reply(&cfg, &distribution::export(&cfg, self.password_ok(body), &distribution::keys_of(body.get("items"))))
            }
            "settings/distribution/remove" => {
                let cfg = wf.cfg();
                distribution::reply(&cfg, &distribution::remove(&cfg, self.password_ok(body)))
            }
            // 置いてある配布設定を読み込み直す(この端末にある値も上書き)
            "settings/distribution/reapply" => {
                let done = distribution::reapply(&wf.cfg(), self.password_ok(body));
                if done.ok && !done.applied.is_empty() {
                    self.reread();
                }
                distribution::reply(&wf.cfg(), &done)
            }
            "settings/distribution/build" => {
                let mut out = if self.password_ok(body) { self.outside.build_folder(body)? } else { need_password("配布用フォルダを作るには合言葉が要ります。") };
                out["distribution"] = distribution::summary(&wf.cfg());
                out
            }
            "screen/claim" => ok(self.screens.claim(&screen, body.get("force").is_some_and(truthy), visible(body))),
            "screen/ping" => ok(self.screens.heartbeat(&screen, visible(body))),
            "screen/release" => {
                self.screens.release(&screen);
                json!({"ok": true})
            }
            "screen/state" => {
                let Some(shown) = visible(body) else { return Ok((400, json!({"ok": false, "message": "visible がありません"}))) };
                let reason: String = of("reason").chars().take(40).collect();
                let said = self.screens.set_visibility(&screen, shown, &reason);
                if ["sleep", "resume"].contains(&reason.as_str()) && said["granted"] == true {
                    log::info(LOG, &format!("画面がスリープ・凍結から戻りました（{reason}）"));
                }
                ok(said)
            }
            _ => return Ok((404, json!({"ok": false, "message": format!("不明なAPIです: /api/{path}")}))),
        };
        Ok((200, out))
    }

    fn health(&self) -> J {
        let cfg = self.wf.cfg();
        let up = (chrono::Local::now() - self.site.started).num_milliseconds().max(0) as f64 / 1000.0;
        json!({
            "ok": true, "appId": cfg.text("app_id"), "appName": cfg.app_name(), "version": cfg.place.version, "build": cfg.place.build, "codeStamp": cfg.place.code_stamp,
            "ready": true, "pid": self.site.pid, "port": cfg.place.port, "uptimeSec": (up * 10.0).round() / 10.0,
            "materialSource": self.wf.materials().last_source, "monitorLevel": cfg.get("monitor_level"),
        })
    }

    /// いまの資材マスタの内容(計算内容の画面)
    fn materials(&self) -> J {
        let mut repo = self.wf.materials();
        match repo.load(true) {
            Err(why) => json!({"ok": false, "level": "error", "message": why, "rows": []}),
            Ok(table) => {
                let rows: Vec<J> = table.as_rows().into_iter().map(|(name, mass)| json!({"name": name, "mass": mass})).collect();
                json!({"ok": true, "rows": rows, "source": repo.last_source, "path": table.source, "fields": table.fields})
            }
        }
    }

    // -------------------------------------------------------------- 設定
    /// 保存してある設定を読み直して、動いているものへ反映する
    fn reread(&self) -> Vec<&'static str> {
        self.wf.adopt(Config::load(&self.wf.cfg().place, &|k| std::env::var(k).ok()))
    }

    fn settings_save(&self, body: &Body) -> Result<J, String> {
        let empty = json!({});
        let Some(values) = body.get("values").filter(|v| truthy(v)).unwrap_or(&empty).as_object() else { return Ok(warn("入力を解釈できません")) };
        let cfg = self.wf.cfg();
        // 参照先を変えると全員の計算に響くので、合言葉が要る
        let changed = settings::changed_path_keys(values, &cfg);
        if !changed.is_empty() && !self.password_ok(body) {
            let labels: Vec<&str> = changed.iter().map(|s| s.label.as_str()).collect();
            let mut no = need_password(format!("パス・テストモードの変更には合言葉が要ります。\n変更しようとした項目: {}", labels.join("、")));
            no["pathKeys"] = changed.iter().map(|s| json!(s.key)).collect();
            return Ok(no);
        }
        let mut done = settings::save(values, &cfg)?;
        if done["ok"] == true {
            done["applied"] = json!(self.reread());
        }
        Ok(done)
    }

    /// この端末の設定の一部だけを書き換える。読めないのを空と取り違えて保存すると、設定が全部消える
    fn keep(&self, values: &[(&str, &Vec<String>)]) -> Result<(), String> {
        let mut cfg = self.wf.cfg();
        let mut current = cfg.overrides_strict()?;
        for (key, value) in values {
            current.insert(key.to_string(), json!(value));
            cfg.set(key, json!(value));
        }
        cfg.save_overrides(&current)?;
        *self.wf.cfg.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        Ok(())
    }

    /// 指定サイズの画面と全サイズの一覧に出すサイズ(この PC)
    fn visible_sizes(&self, body: &Body) -> Reply {
        if !self.password_ok(body) {
            return Ok((200, need_password("出すサイズを変えるのには合言葉が要ります。")));
        }
        self.wf.refresh_sizes(false);
        if let Some(why) = self.wf.sizes_unread() {
            return Ok((200, warn(format!("足したサイズを読めないので保存しませんでした。しばらくしてからもう一度({why})"))));
        }
        let master = self.wf.master();
        let known = known_sizes(&master);
        let Some(want) = body.get("sizes").and_then(J::as_array) else { return Ok((400, warn("入力を解釈できません"))) };
        let want: Vec<String> = want.iter().map(|x| strip(&py_str(x)).to_string()).filter(|x| !x.is_empty()).collect();
        let unknown: Vec<&str> = want.iter().filter(|x| !known.contains(x)).map(String::as_str).collect();
        if !unknown.is_empty() {
            return Ok((200, warn(format!("知らないサイズです: {}(読み直してください)", unknown.join("、")))));
        }
        if want.is_empty() {
            return Ok((200, warn("1 つ以上のサイズにチェックを入れてください")));
        }
        let ordered: Vec<String> = known.iter().filter(|b| want.contains(b)).cloned().collect();
        // 外した「足したサイズ」を覚える(外していなければ、どの PC にも出す)
        let hidden: Vec<String> = known.iter().filter(|b| !want.contains(b) && master.all().any(|c| c.base_name == **b && master.is_extra(c.ob_idx))).cloned().collect();
        let before = self.wf.cfg().names("visible_sizes");
        if let Err(why) = self.keep(&[("visible_sizes", &ordered), ("hidden_extra_sizes", &hidden)]) {
            return Ok((200, warn(format!("この端末の設定ファイルを読めないので保存しませんでした({why})"))));
        }
        log::info(LOG, &format!("出すサイズを変えました: {} → {}", py_str(&json!(before)), py_str(&json!(ordered))));
        Ok((200, json!({"ok": true, "level": "info", "sizes": ordered, "message": format!("出すサイズを保存しました(このPC): {}", ordered.join("、"))})))
    }

    /// 新しいサイズを足す(共有の資材マスタに書く。全ライン共通)
    fn size_add(&self, body: &Body) -> Reply {
        if !self.password_ok(body) {
            return Ok((200, need_password("サイズを足すのには合言葉が要ります。")));
        }
        self.wf.refresh_sizes(true);
        let mut done = match size_extra::add(&self.wf.db_path(), &self.wf.master(), &body.clone().into(), &self.who()) {
            Ok(done) => done,
            Err(Fail::Refused(kind, message)) => return Ok((admin::status(kind), json!({"ok": false, "level": "warn", "refuse": kind, "message": message}))),
            Err(Fail::Broken(why)) => return Err(why),
        };
        self.wf.refresh_label_sheets(true);
        let name = py_str(&done["baseName"]);
        let mut message = format!("サイズを足しました: {name}(型番 {})。全ラインで選べるようになります。", py_str(&done["kataban"]));
        // 足したサイズは、どの PC にも出る。「このPCに出す」を外したときだけ、この PC で外す
        let show = body.get("show").is_none_or(truthy);
        let before = self.wf.cfg().names("hidden_extra_sizes");
        let mut hidden: Vec<String> = before.iter().filter(|b| **b != name).cloned().collect();
        if !show {
            hidden.push(name);
        }
        if hidden != before {
            if let Err(why) = self.keep(&[("hidden_extra_sizes", &hidden)]) {
                message += &format!("\nこの端末の設定ファイルを読めないので、「このPCに出す」は保存できませんでした({why})");
            }
        }
        message += if show { "\nどのPCの指定サイズの画面にも出ます(出したくないPCは、設定の「サイズ」でチェックを外す)。" } else {
            "\nこのPCの画面には出していません(ほかのPCには出ます)。"
        };
        if truthy(&done["backup"]) {
            message += &format!("\n書く前の控え: {}", py_str(&done["backup"]));
        }
        (done["level"], done["message"]) = (json!("info"), json!(message));
        Ok((200, done))
    }

    /// 試し刷りの実測から、印刷の補正を決めて保存する(この端末だけの値なので、合言葉は要らない)
    fn label_align(&self, body: &Body) -> Result<J, String> {
        let cur = calibration(&self.wf);
        let of = |k: &str| body.get(k).unwrap_or(&J::Null);
        let res = match body.get("mode").filter(|m| truthy(m)).map_or("measure".into(), py_str).as_str() {
            "nudge" => label_align::nudge(cur, of("dx"), of("dy"), of("dscale")),
            "reset" => Ok(AlignResult { cal: Calibration::default(), messages: vec!["補正を戻しました。".into()], clamped: false }),
            _ => label_align::plan(cur, of("spanX"), of("spanY"), of("crossX"), of("crossY")),
        };
        let res = match res {
            Ok(r) => r,
            Err(why) => return Ok(warn(why)),
        };
        let new = res.cal;
        let values = Map::from_iter([("label_offset_x_mm", new.offset_x), ("label_offset_y_mm", new.offset_y), ("label_scale_pct", new.scale_pct)].map(|(k, v)| (k.to_string(), json!(v))));
        let mut saved = settings::save(&values, &self.wf.cfg())?;
        if saved["ok"] != true {
            return Ok(saved);
        }
        let shown = |c: Calibration| format!("X {:+.2} / Y {:+.2} / 倍率 {:.2}%", c.offset_x, c.offset_y, c.scale_pct);
        let (before, after) = (shown(cur), shown(new));
        let more = json!({
            "applied": self.reread(), "stateText": label_align::describe(new, true), "plainMessage": format!("直しました。{}", label_align::describe(new, false)),
            "offsetXMm": new.offset_x, "offsetYMm": new.offset_y, "scalePct": new.scale_pct, "notes": res.messages,
            "message": format!("補正を決めました: {before} → {after}"), "before": before, "after": after,
        });
        saved.as_object_mut().expect("保存の答え").extend(more.as_object().cloned().unwrap_or_default());
        Ok(saved)
    }

    /// 入力中の参照先で、資材マスタを実際に読んでみる(保存しない)
    fn test_master(&self, body: &Body) -> Result<J, String> {
        let cfg = self.wf.cfg();
        let values = body.get("values").and_then(J::as_object).cloned().unwrap_or_default();
        let errors = settings::validate_all(&values, &cfg.place.app_root);
        if !errors.is_empty() {
            return Ok(json!({"ok": false, "level": "warn", "errors": errors, "message": "入力を確認してください"}));
        }
        let pick = |key: &str| match (values.get(key), settings::spec(key)) {
            (Some(raw), Some(spec)) => settings::coerce(spec, raw),
            _ => Ok(cfg.get(key).clone()),
        };
        let text = |key: &str| pick(key).map(|v| py_str(&v));
        let (db, csv) = (text("material_db_file")?, text("material_csv_file")?);
        let wait = Duration::from_secs(py_int(&to_value(&pick("access_timeout_sec")?)).unwrap_or(0).max(0) as u64);
        let bridge = AccessBridge::new(Path::new(&cfg.place.app_root), wait);
        let access = bridge.available();
        let places = Places { accdb_dir: text("aim_ref_path")?, csv: csv.clone(), db: db.clone(), prefer_access: truthy(&pick("prefer_access")?) };
        let mut probe = MaterialRepo::new(places, bridge, Duration::ZERO);
        let or = |v: String, none: &str| if v.is_empty() { none.to_string() } else { v };
        let mut lines = vec![
            esc(&format!("SQLite 参照先: {}", or(db, "(未設定)"))),
            esc(&format!("Access 参照先: {}", or(probe.accdb_path(), "(未設定)"))),
            format!("cscript 経由の読取: {}", if access { "使える" } else { "この環境では使えません（Windows 以外 / VBScript 無し）" }),
            esc(&format!("資材マスタ CSV(指定): {}", or(csv, "(未設定。同梱のサンプルは読みません)"))),
        ];
        let table = match probe.load(true) {
            Ok(t) => t,
            Err(why) => {
                lines.push("結果: 読めませんでした".into());
                lines.extend(why.split('\n').map(esc));
                return Ok(json!({"ok": false, "level": "error", "message": "資材マスタを読めませんでした", "detail": lines.join("<br>")}));
            }
        };
        let (src, n) = (source_label(probe.last_source), table.records.len());
        lines.push(format!("結果: <b>{src}</b> から {n} 件を読みました"));
        let missing: Vec<&str> = REQUIRED.into_iter().filter(|r| !table.units().iter().any(|u| u.0 == *r)).collect();
        if !missing.is_empty() {
            lines.push(format!("<b>不足している資材名: {}</b>（0kg として計算されます）", missing.join("、")));
        }
        if !probe.last_error.is_empty() {
            lines.push(esc(&format!("補足: {}", probe.last_error)));
        }
        Ok(json!({"ok": true, "level": if missing.is_empty() { "info" } else { "warn" }, "message": format!("{src} から読めました（{n} 件）"), "detail": lines.join("<br>")}))
    }
}
