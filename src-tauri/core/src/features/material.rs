//! 資材計算の画面とボタンの口(資2・資3・資4。元: `modules/packing_material_calculation/app/`)。
//!
//! 計算・取り込み・設定は `coil_biz::material`。ここは受け渡しだけ。作業状態・画面の持ち主・手元DB・この PC の設定を2つにしないので、
//! 3つの区切りは一緒に切り替え、一緒に戻す。まだ Python に聞くのは、ログの場所と、管理者パスワード(明5 を戻したとき)だけ

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use coil_biz::lot_lookup::{lookup, Lookup};
use coil_biz::material::admin_session::Session;
use coil_biz::material::api::{Material, Outside};
use coil_biz::material::config::{Config, Known};
use coil_biz::material::data_sync::{all_ok, Sync};
use coil_biz::material::distribution::Distribution;
use coil_biz::material::door::Door;
use coil_biz::pena::truthy;
use coil_biz::{admin_password, log, shared_settings};
use minijinja::value::{Kwargs, Value as V};
use minijinja::{context, Environment};
use serde_json::{json, Map, Value};

use super::{details_import, details_page, details_settings, html, html_reply, json_reply, ours, pena, shell, static_of, Reply, Req};
use crate::bridge::Bridge;

const BASE: &str = "/material";
const LAUNCHER: &str = "coil_tool.launcher";
/// マスタを直せる時間(最後に使ってから)
const ADMIN_IDLE: Duration = Duration::from_secs(30 * 60);

/// 画面: (名前, 見出し, 説明)
const PAGES: [(&str, &str, &str); 4] = [
    ("calc", "資材計算", "ロットから資材の員数を出す"),
    ("checklist", "チェックリスト", "計算結果を15行に積む"),
    ("order", "発注票", "チェックリストから倉庫へ出す票を作る"),
    ("settings", "設定", "取り込み元の置き場所・マスタ管理・ライン・担当者"),
];

fn inside(path: &str) -> &str {
    path.strip_prefix("/material/").unwrap_or("")
}
pub fn is_page(path: &str) -> bool {
    PAGES.iter().any(|p| p.0 == inside(path))
}
pub fn is_report(path: &str) -> bool {
    inside(path).starts_with("report/")
}
pub fn is_api(path: &str) -> bool {
    inside(path).starts_with("api/")
}
/// 心拍・起動の確かめ・停止は、プロセス全体の持ち主(Python)が答える
pub fn known(req: &Req) -> bool {
    Material::known(req.post, inside(&req.path)) && inside(&req.path) != "api/alive"
}

// ------------------------------------------------------------------ 動いているもの
static HELD: Mutex<Option<Arc<Material>>> = Mutex::new(None);

struct Owner(Weak<Bridge>);

impl Owner {
    fn live(&self) -> Option<(Arc<Bridge>, Arc<Value>)> {
        let bridge = self.0.upgrade()?;
        let facts = bridge.facts()?;
        Some((bridge, facts))
    }
    fn ask(&self, name: &str, body: &Value) -> Value {
        self.live().and_then(|(b, _)| b.ask_owner(name, body).ok()).unwrap_or_default()
    }
    /// 明5 が Rust なら、その部品で答える
    fn details<T>(&self, work: impl FnOnce(&coil_biz::details::Details) -> T) -> Option<T> {
        self.live().filter(|(_, f)| ours(f, "明5")).map(|(b, f)| work(&details_settings::details(&b, &f)))
    }
}
impl Outside for Owner {
    fn password_ok(&self, given: &str) -> bool {
        self.live().is_some_and(|(b, facts)| pena::password_ok(&b, &facts, given))
    }
    fn password_custom(&self) -> bool {
        self.details(|d| admin_password::stored(&d.shared()).is_some()).unwrap_or_else(|| self.ask("material.password", &json!({}))["custom"] == true)
    }
    fn change_password(&self, current: &str, new: &str, confirm: &str) -> Result<String, (String, String)> {
        if let Some(done) = self.details(|d| d.change_password(current, new, confirm)) {
            return done.map_err(|no| (no.reason.into(), no.message));
        }
        let said = self.ask("material.password", &json!({"current": current, "new": new, "confirm": confirm}));
        let text = |k: &str, other: &str| said[k].as_str().unwrap_or(other).to_string();
        if said["ok"] == true { Ok(text("message", "")) } else { Err((text("reason", "failed"), text("message", "パスワードを変えられませんでした"))) }
    }
    fn password_place(&self) -> String {
        self.details(|d| d.json_dir().join(shared_settings::FILE_NAME).display().to_string())
            .unwrap_or_else(|| self.ask("material.password", &json!({}))["place"].as_str().unwrap_or("").into())
    }
    fn log_places(&self) -> Value {
        self.ask("details.places", &json!({}))
    }
    fn find_lot(&self, lot: &str) -> Lookup {
        self.live().map(|(_, facts)| lookup(&details_import::sources(&facts), lot, false)).unwrap_or_default()
    }
    fn state_changed(&self, state: &Value) {
        // 頼みは並んで処理されるので、番号で新しいほうだけを残してもらう
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if let Some((b, _)) = self.live().filter(|(_, f)| !shell::here(f)) {
            b.tell_owner("material.state", &json!({"no": NEXT.fetch_add(1, Ordering::SeqCst), "state": state}));
        }
    }
}

fn known_of(facts: &Value) -> Known {
    let m = &facts["material"];
    let text = |k: &str| m[k].as_str().unwrap_or("").to_string();
    let path = |k: &str| PathBuf::from(text(k));
    let pair = |v: &Value| Some((v[0].as_str()?.to_string(), v[1].as_str()?.to_string()));
    Known {
        app_root: path("app_root"), db: path("db"), user_config: path("user_config"), cache: path("cache"),
        master_dir: path("master_dir"), master_db: text("master_db"), lot_dir: path("lot_dir"),
        lot_dir2: Some(path("lot_dir2")).filter(|p| !p.as_os_str().is_empty()), lot_files: m["lot_files"].as_array().into_iter().flatten().filter_map(pair).collect(),
        konpo_dir: path("konpo_dir"), konpo_file: text("konpo_file"),
        workers: m["workers"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(String::from)).collect(),
        spec_url: text("spec_url"), display_name: text("display_name"), version: text("version"), node: text("node"),
        distribution: path("distribution"), distribution_shown: text("distribution_shown"), auto_import: m["auto_import"] == true,
    }
}

/// 1つだけ開く
fn material(bridge: &Arc<Bridge>, facts: &Value) -> Arc<Material> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.get_or_insert_with(|| Arc::new(Material::new(
        Sync::new(Config::new(known_of(facts))), Door::new(Duration::from_millis(html::HEARTBEAT_MS.into())), Session::new(ADMIN_IDLE),
        facts["material"]["about"].clone(), Box::new(Owner(Arc::downgrade(bridge)))))).clone()
}

/// コイル外径を引く仕掛ファイルの場所 (フォルダ, 名前)。ペナラベルも使う
pub fn results(bridge: &Arc<Bridge>, facts: &Value) -> ((PathBuf, String), Option<(PathBuf, String)>) {
    let p = material(bridge, facts).sync.cfg.places();
    let second = p.lot_dirs.get(1).map(|d| (d.clone(), p.ls4_file2.clone()));
    ((p.konpo_dir, p.konpo_file), second)
}

/// 共有の梱包資材マスタ (フォルダ, ファイル)
pub fn master_place(bridge: &Arc<Bridge>, facts: &Value) -> (PathBuf, Option<PathBuf>) {
    let m = material(bridge, facts);
    let p = m.sync.cfg.places();
    let db = p.find_master(&m.sync.cfg.known.master_db);
    (p.master_dir, db)
}
/// 走っている処理の名前
pub fn running(bridge: &Arc<Bridge>, facts: &Value) -> Option<String> {
    material(bridge, facts).sync.jobs.running_label()
}
/// 起動時の取り込みがまだ続いているか
pub fn booting() -> bool {
    BOOTING.load(Ordering::SeqCst)
}
static BOOTING: AtomicBool = AtomicBool::new(false);
pub fn work_now(bridge: &Arc<Bridge>, facts: &Value) -> Value {
    material(bridge, facts).work_now()
}
pub fn put_back(bridge: &Arc<Bridge>, facts: &Value, state: &Value) -> bool {
    material(bridge, facts).put_back(state)
}

// ------------------------------------------------------------------ 裏の仕事(起動・15分おき)
/// 頼まれた仕事を別スレッドで行う。**失敗しても、終わったことは必ず知らせる**(起動が待っている)
pub fn on_kick(bridge: &Weak<Bridge>, what: &str) {
    let (bridge, what) = (bridge.clone(), what.to_string());
    if what == "material.boot" {
        BOOTING.store(true, Ordering::SeqCst);
    }
    let started = std::thread::Builder::new().name("material-work".into()).spawn(move || {
        let Some(bridge) = bridge.upgrade() else { return };
        let facts = bridge.facts().unwrap_or_default();
        let work = std::panic::AssertUnwindSafe(|| {
            let m = material(&bridge, &facts);
            match what.as_str() {
                "material.distribution" => Distribution(&m.sync.cfg).apply_on_start(),
                "material.boot" => boot(&m),
                "material.refresh" => m.sync.refresh_in_background(),
                "material.restore" => if let Ok(state) = bridge.ask_owner("material.kept_state", &json!({})) {
                    m.restore(&state);
                },
                _ => {}
            }
        });
        if std::panic::catch_unwind(work).is_err() {
            log::warn(LAUNCHER, &format!("資材計算の裏の仕事が途中で止まりました: {what}"));
        }
        if what == "material.boot" {
            BOOTING.store(false, Ordering::SeqCst);
        }
        let _ = bridge.ask_owner("done", &json!({"what": what}));
    });
    if let Err(e) = started {
        log::error(LAUNCHER, &format!("資材計算の裏の仕事を始められません: {e}"));
    }
}

/// 取り込み元を診てログに残し、変わったものを取り込む
fn boot(m: &Material) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.sync.diagnose())).is_err() {
        log::warn(LAUNCHER, "取り込み元の診断に失敗しました");
    }
    if !m.sync.cfg.auto_import() {
        return;
    }
    m.sync.jobs.run("import", "起動時の自動取り込み", |progress| {
        // 進みの文が「全部の数」なのは、Python の動きのまま(台帳の7章)
        Ok(all_ok(&m.sync.auto_import(&m.sync.db(), &|done, total, _| progress(done as i64, &total.to_string()))))
    });
}

// ------------------------------------------------------------------ 受け渡し
fn refuse(status: u16, reason: &str, message: &str) -> Option<Reply> {
    Some(json_reply(status, &json!({"ok": false, "reason": reason, "message": message})))
}
/// 合言葉・準備が済んだか・画面の持ち主
pub fn guard(req: &Req) -> Option<Reply> {
    let path = inside(&req.path);
    if ["api/screen", "api/screen/claim", "api/screen/release"].contains(&path) {
        return None;
    }
    if !req.same_origin() {
        return refuse(403, "cross_origin", "別のページからは利用できません");
    }
    if !req.token_ok() {
        return refuse(403, "bad_token", "この画面を開き直してください");
    }
    if path.starts_with("api/") && !req.bridge.is_ready() {
        return refuse(503, "starting", "起動しています");
    }
    if req.post && path != "api/shutdown" && !material(req.bridge, &req.facts).door.owns(req.header("x-app-screen")) {
        return refuse(409, "screen_taken", "この画面は使われていません。別の画面で開いているので、そちらを使うか、この画面を開き直してください");
    }
    None
}

pub fn api(req: &Req) -> Reply {
    let (status, body) = material(req.bridge, &req.facts).api(req.post, inside(&req.path), &|k| req.arg(k).to_string(), &req.json());
    json_reply(status, &body)
}
pub fn report(req: &Req) -> Reply {
    let (status, html) = material(req.bridge, &req.facts).report(inside(&req.path));
    html_reply(status, html)
}

/// 心拍の便(`/api/alive`)から、画面の持ち主の分を取る。戻り値は「まだ持ち主か」
pub fn alive(req: &Req) -> bool {
    let (body, m): (Map<String, Value>, _) = (req.json(), material(req.bridge, &req.facts));
    let screen = super::text_of(&body, "screen", "");
    if body.get("closing").is_some_and(truthy) {
        m.door.release(&screen);
        return false;
    }
    screen.is_empty() || m.door.beat(&screen, body.get("hidden").map(truthy))
}

// ------------------------------------------------------------------ 画面
fn url_for(version: String) -> V {
    V::from_function(move |to: String, args: Kwargs| -> Result<String, minijinja::Error> {
        let name: String = args.get("filename")?;
        // `v=None` は版を付けない(ほかのスクリプトが版なしで読む部品と、同じ道にするため)
        let plain = args.has("v");
        let _: Option<V> = args.get("v")?;
        args.assert_all_used()?;
        if to != "material.static" {
            return Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("知らない道: {to}")));
        }
        Ok(if plain { format!("{BASE}/static/{name}") } else { static_of(BASE, "modules/packing_material_calculation/app/static", &version, &name) })
    })
}

pub fn page(req: &Req) -> Reply {
    static ENV: LazyLock<Environment<'static>> = LazyLock::new(|| details_page::environment("packing_material_calculation"));
    let m = material(req.bridge, &req.facts);
    let conn = m.sync.db();
    let pages: Vec<Value> = PAGES.iter().map(|(key, label, detail)| json!({"key": key, "path": format!("/{key}"), "label": label, "detail": detail})).collect();
    let page = pages.iter().find(|p| p["key"] == inside(&req.path));
    let name = format!("{}.html", inside(&req.path));
    let ribbon = m.ribbon(&conn);
    let master = if name == "settings.html" { m.master_frame(&conn) } else { Value::Null };
    let known = &m.sync.cfg.known;
    let body = ENV.get_template(&name).and_then(|t| t.render(context! {
        url_for => url_for(known.version.clone()), base => BASE, page, pages, ribbon, master, token => req.bridge.token(), url_hoso => known.spec_url,
    }));
    html_reply(200, body.unwrap_or_else(|e| panic!("画面を作れません: {e:#}")))
}
