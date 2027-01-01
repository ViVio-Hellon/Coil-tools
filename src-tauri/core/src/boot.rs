//! 起動の準備(前の版の `start_app.py`)。
//!
//! ```text
//! 置き場所 → ログ → 前の版が動いていないか → 前の版のデータの引き継ぎ → 受け付け開始(待機画面から業務の口へ)
//!   → 管理者以外停止か → 機能ごとの用意(手元DB・配布設定・取り込み) → ready → 15分おきの見比べ
//! ```
//! 1つの機能の用意に失敗しても、ほかは続ける(待機画面に理由を出す)

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use coil_biz::{data_sync, db_recover, log, lot_lookup, pyos, source_db, startup};
use serde_json::{json, Value};

use crate::bridge::{Bridge, Event, Failure, Phase, StaticMap};
use crate::features::{details_import, details_settings, material, pena};
use crate::{config, control, features, old_version, owner, places};

const NAME: &str = "coil_packing_tools.launcher";
const RETRY: &str = "書き込みの権限があるか、ディスクの空きがあるか確認してください。";
/// 配布設定を読み終わるのを待つ上限
const DIST_WAIT: Duration = Duration::from_secs(30);
const PENA_WAIT: Duration = Duration::from_secs(180);
const IMPORT_WAIT: Duration = Duration::from_secs(120);
/// 起動時の取り込みを待つ上限(過ぎたら画面を開き、取り込みは裏で続ける)
const INIT_WAIT: Duration = Duration::from_secs(150);
const REFRESH_EVERY: Duration = Duration::from_secs(15 * 60);
/// 管理者以外停止の知らせを出しておく秒数
const BLOCKED_SECS: u64 = 60;

pub fn run(b: &Arc<Bridge>) {
    let me = b.clone();
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || work(&me))).is_err() {
        b.fail(Failure::new("internal", "起動の途中で思わぬ失敗がありました", "もう一度起動してください。続けて起きるときは、ログを担当に送ってください。"));
    }
}

fn work(b: &Arc<Bridge>) {
    if !config::is_app_root(b.root()) {
        let why = format!("アプリ一式が見つかりません: {}", b.root().display());
        let hint = "コイル梱包ツール.exe は、アプリ一式が入ったフォルダ(Start.vbs と同じ所)に置いてください(ショートカットを作るのは大丈夫です)。";
        let failure = Failure::new("config_error", why, hint);
        b.set_phase(Phase::Ended, Some(failure.clone()));
        return b.tell(Event::Failed(failure));
    }
    let mut facts = places::facts(b.port());
    let logs = b.open_logs(owner::log_place(&facts));
    log::info(NAME, &"=".repeat(60));
    log::info(NAME, &format!("起動: mode=main pid={} ({})", std::process::id(), if b.kind() == "browser" { "ブラウザ版" } else { "デスクトップ版" }));
    log::info(NAME, &format!("アプリ本体: {}", config::app_root().display()));
    log::info(NAME, &format!("版: {}", places::versions_line(&facts)));
    log::info(NAME, &format!("ローカル領域: {}", config::local_root().display()));
    if let Err(failure) = make_areas(&facts) {
        log::error(NAME, &format!("{} {}", failure.message, failure.hint));
        return b.fail(failure);
    }
    if old_still_running(b, &facts) {
        return;
    }
    carry();

    // ログの出力先は、共通の配布設定と引き継いだ設定で決まる
    let done = owner::log_distribution(&facts).apply_on_start();
    if !done.applied.is_empty() {
        let kept = if done.kept.is_empty() { String::new() } else { format!("(すでにあったので読まなかったもの: {})", done.kept.join("・")) };
        log::info(NAME, &format!("配布設定(共通)を読み込みました: {}{kept}", done.applied.join("・")));
    }
    if !done.message.is_empty() {
        log::warn(NAME, &format!("配布設定(共通): {}", done.message));
    }
    logs.apply_settings();
    facts["pena"]["log_dir"] = json!(logs.dir().display().to_string());
    say_places(&facts, &logs);
    clean(b);

    b.set_statics(statics());
    b.set_facts(facts);
    let facts = b.facts().expect("いま入れた");

    if let Some(why) = features::shell::startup_block(b, BLOCKED_SECS) {
        b.fail(Failure::new("data_unavailable", why, ""));
        // 画面を読む間だけ残す
        thread::sleep(Duration::from_secs(BLOCKED_SECS));
        return control::request_exit(1);
    }
    b.set_phase(Phase::Started, None);
    b.kick("shell.watch");
    prepare(b, &facts);
}

// ------------------------------------------------------------------ 置き場所
fn make_areas(facts: &Value) -> Result<(), Failure> {
    for (label, root, inside) in places::areas(facts) {
        let of = if label.is_empty() { String::new() } else { format!("{label}の") };
        for dir in std::iter::once(root.clone()).chain(inside.iter().map(|n| root.join(n))) {
            pyos::make_dirs(&dir).map_err(|e| Failure::new("config_error", format!("{of}作業用フォルダを作れません: {e}"), RETRY))?;
        }
        let probe = root.join("runtime").join(".write-test");
        if let Err(e) = std::fs::write(&probe, "ok").and_then(|()| std::fs::remove_file(&probe)) {
            return Err(Failure::new("config_error", format!("{of}作業用フォルダに書き込めません: {}", root.display()), format!("{e}\n{RETRY}")));
        }
    }
    Ok(())
}
fn statics() -> StaticMap {
    [("/details/static/", "modules/packing_details/app/static"), ("/pena/static/", "modules/packing_pena_label/app/static"),
     ("/material/static/", "modules/packing_material_calculation/app/static"), ("/static/", "static")]
        .into_iter().filter_map(|(head, folder)| Some((head.to_string(), config::app_root().join(folder).canonicalize().ok()?))).collect()
}
fn say_places(facts: &Value, logs: &coil_biz::logs::Logs) {
    let of = |v: &Value| v.as_str().unwrap_or("").to_string();
    let areas = places::areas(facts);
    for (i, db) in [(1, of(&facts["details"]["db"])), (3, of(&facts["material"]["db"]))] {
        log::info(NAME, &format!("{}: 手元の領域 {} / 手元DB {db}", areas[i].0, areas[i].1.display()));
    }
    let problem = of(&facts["shell"]["health_details"]["db_path_problem"]);
    if !problem.is_empty() {
        log::warn(NAME, &problem);
    }
    log::info(NAME, &format!("ペナラベル: 手元の領域 {}", areas[2].1.display()));
    for name in ["PACKING_DETAILS_LOG_DIR", "COIL_TOOL_LOG_DIR"] {
        if config::env_text(name).is_some() {
            log::warn(NAME, &format!("環境変数 {name} は統合版では使いません。ログは {} に出ます(変えるときは COIL_PACKING_TOOLS_LOG_DIR)", logs.dir().display()));
        }
    }
    let keep = coil_biz::local_settings::log_keep_days(&coil_biz::local_settings::load(&logs.place.settings));
    log::info(NAME, &format!("ログ: {}(PC {}・残す日数 {keep} 日)", logs.dir().display(), logs.place.pc_name));
    if !logs.problem().is_empty() {
        log::warn(NAME, &format!("ログの出力先: {}", logs.problem()));
    }
}

// ------------------------------------------------------------------ 前の版
/// 前の版が使用中なら true(こちらは始めない)
fn old_still_running(b: &Arc<Bridge>, facts: &Value) -> bool {
    if let Some((url, pid)) = old_version::existing() {
        if b.kind() == "browser" {
            b.set_phase(Phase::Starting, None);
            b.tell(Event::Existing(url, pid));
        } else {
            b.fail(Failure::new("already_running_other_mode", "ブラウザ版のコイル梱包ツールが動いています",
                                "ブラウザ版と同じデータを使うので、同時には動かせません。ブラウザの画面で「終了」を押すか stop.bat で止めてから、もう一度開いてください。"));
        }
        return true;
    }
    let names = old_version::standalone(&places::standalone_locks(facts));
    if names.is_empty() {
        return false;
    }
    b.fail(Failure::new("already_running_other_mode", format!("統合前の単体版が動いています: {}", names.join("、")),
                        "単体版の画面を閉じるか、単体版のフォルダの stop.bat で止めてから、もう一度開いてください。"));
    true
}
/// Microsoft Store の Python で動いていた前の版のデータを、いつもの場所へ写す(無ければ何もしない)
fn carry() {
    let (done, failed) = startup::carry_private(&config::local_base(), &places::carried(), &config::local_root().join("data").join("引き継ぎ.json"));
    if !done.is_empty() {
        let shown = done.iter().filter(|n| !n.contains("logs")).take(20).cloned().collect::<Vec<_>>().join("・");
        log::info(NAME, &format!("前の版(Microsoft Store の Python)のデータを {} 件引き継ぎました: {shown}", done.len()));
    }
    failed.iter().for_each(|why| log::warn(NAME, &format!("前の版のデータを引き継げませんでした: {why}")));
}

// ------------------------------------------------------------------ 機能ごとの用意
/// 待機画面に出す段。終わっていない機能を並べる
struct Stages<'a> {
    b: &'a Arc<Bridge>,
    now: Mutex<[Option<(String, &'static str)>; 3]>,
}
impl Stages<'_> {
    fn set(&self, at: usize, text: &str, key: &'static str) {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        now[at] = (!text.is_empty()).then(|| (text.to_string(), key));
        let all: Vec<&str> = now.iter().flatten().map(|s| s.0.as_str()).collect();
        if !all.is_empty() && self.b.stage().error.is_empty() {
            let key = if now.iter().flatten().any(|s| s.1 == "import") { "import" } else { "prepare" };
            log::info(NAME, &format!("段: {}", all.join(" / ")));
            self.b.set_stage(&all.join(" / "), key);
        }
    }
}

const LABELS: [&str; 3] = ["梱包明細", "ペナラベル", "資材計算"];

/// 用意が済んだ機能。`waiting` は、終わるのを待つ裏の取り込み
struct Waiting {
    at: usize,
    what: &'static str,
    /// 前に取り込んだ写しがある(待たずに画面を開ける)
    has_copy: bool,
}

fn prepare(b: &Arc<Bridge>, facts: &Arc<Value>) {
    let stages = Stages { b, now: Mutex::default() };
    let mut waiting = vec![];
    type Step = fn(&Arc<Bridge>, &Value, &dyn Fn(&str, &'static str)) -> Result<Option<(&'static str, bool)>, String>;
    for (at, step) in [details as Step, pena_label, material_calc].into_iter().enumerate() {
        if b.closing() {
            return;
        }
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(b, facts, &|text, key| stages.set(at, text, key))))
            .unwrap_or_else(|_| Err("思わぬ失敗".into()));
        match done {
            Ok(Some((what, has_copy))) => waiting.push(Waiting { at, what, has_copy }),
            Ok(None) => stages.set(at, "", "prepare"),
            Err(why) => {
                log::error(NAME, &format!("{}: 初期化に失敗しました: {why}", LABELS[at]));
                stages.set(at, "", "prepare");
                b.trouble(&format!("{}: 初期化に失敗しました: {why}", LABELS[at]));
            }
        }
    }
    wait_imports(b, &stages, waiting);
    if b.closing() {
        return;
    }
    if b.stage().error.is_empty() {
        b.set_ready();
        log::info(NAME, "起動完了");
    } else {
        let why = b.stage().error;
        return b.fail(Failure::new("internal", why, ""));
    }
    b.kick("shell.start");
    watch_sources(b);
}

fn wait_imports(b: &Arc<Bridge>, stages: &Stages, waiting: Vec<Waiting>) {
    let names = |w: &[Waiting]| w.iter().map(|w| LABELS[w.at]).collect::<Vec<_>>().join("・");
    if !waiting.is_empty() && waiting.iter().all(|w| w.has_copy) {
        log::info(NAME, &format!("前に取り込んだ写しがあるので、取り込みを待たずに画面を開きます({})", names(&waiting)));
        let b = b.clone();
        thread::spawn(move || for w in waiting {
            if b.wait_done(w.what, Duration::from_secs(3600)) {
                log::info(NAME, &format!("{} の起動時の取り込みが終わりました", LABELS[w.at]));
            }
        });
        return;
    }
    let end = Instant::now() + INIT_WAIT;
    let mut left = waiting;
    while !left.is_empty() && !b.closing() {
        left.retain(|w| {
            let done = b.is_done(w.what);
            if done {
                stages.set(w.at, "", "import");
            }
            !done
        });
        if Instant::now() > end {
            log::warn(NAME, &format!("取り込みが {}秒 で終わらないので、先に画面を開きます({})", INIT_WAIT.as_secs(), names(&left)));
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn path(v: &Value) -> PathBuf {
    v.as_str().unwrap_or("").into()
}
fn make_parent(path: &Path) -> Result<(), String> {
    path.parent().map_or(Ok(()), |d| pyos::make_dirs(d).map_err(|e| e.to_string()))
}
/// 配布設定を読み終わるまで待つ(取り込み元の場所が変わるので、取り込みより先)
fn distribution(b: &Arc<Bridge>, what: &str) {
    b.kick(what);
    if !b.wait_done(what, DIST_WAIT) {
        log::warn(NAME, "配布設定を読み終わるのを待ちきれませんでした(起動は続けます)");
    }
}

fn details(b: &Arc<Bridge>, facts: &Value, stage: &dyn Fn(&str, &'static str)) -> Result<Option<(&'static str, bool)>, String> {
    stage("梱包明細: アプリを準備中", "prepare");
    let db = path(&facts["details"]["db"]);
    make_parent(&db)?;
    make_parent(&path(&facts["details"]["user_config"]))?;
    if startup::prepare_db(&db, "梱包明細", false)? {
        stage("梱包明細: 手元のDBが壊れていたので作り直しました(取り込み直します)", "prepare");
    }
    distribution(b, "details.distribution");
    b.kick("details.history");
    let src = details_import::sources(facts);
    diagnose(&src);
    let on = details_settings::details(b, facts).get("auto_import_on_start").as_bool().unwrap_or(true);
    if !on {
        log::info("meisai.launcher", "起動時の自動取り込みは設定でOFFになっています");
        return Ok(None);
    }
    stage("梱包明細: 取り込み中", "import");
    let has_copy = db_recover::open_local(&db).ok().is_some_and(|c| data_sync::has_lot_data(&c).unwrap_or(false));
    b.kick("details.boot_import");
    Ok(Some(("details.boot_import", has_copy)))
}
/// 取り込み元を1つずつ開いてみて、結果をログに残す(現場の「取れない」を、ログだけで切り分ける)
fn diagnose(src: &data_sync::Sources) {
    const NAME: &str = "meisai.launcher";
    let found = src.find();
    if found.is_empty() {
        log::warn(NAME, &format!("取り込み元が1つも見つかりません: 台帳={} 梱包課共有={}", src.lot_dir.display(), src.konpo_dir.display()));
        return;
    }
    for (table, file) in src.files() {
        let Some((_, path)) = found.iter().find(|(t, _)| t == table) else {
            log::warn(NAME, &format!("取り込み元 {table} ({file}) が見つかりません"));
            continue;
        };
        let (p, name) = (source_db::probe(path), path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let side = if p.sidecars.is_empty() { String::new() } else { format!(" / 付き添い {}", p.sidecars.join(",")) };
        let size = coil_biz::master_browse::commas(p.size as i64);
        if p.opened_by.is_empty() {
            log::warn(NAME, &format!("取り込み元 {table} ({name}): 開けません({size} バイト / 印={}{side}): {}", if p.is_sqlite { "あり" } else { "なし" }, p.error));
        } else {
            log::info(NAME, &format!("取り込み元 {table} ({name}): 開けました({} / {}表 / {} / {size} バイト{side})", p.opened_by, p.tables.len(), p.journal));
        }
    }
}

fn pena_label(b: &Arc<Bridge>, _: &Value, stage: &dyn Fn(&str, &'static str)) -> Result<Option<(&'static str, bool)>, String> {
    stage("ペナラベル: 資材マスタを読み込み中", "prepare");
    b.kick("pena.boot");
    if !b.wait_done("pena.boot", PENA_WAIT) {
        log::warn(NAME, &format!("ペナラベルの準備が {} 秒で終わりませんでした。続きは裏でします", PENA_WAIT.as_secs()));
    }
    Ok(None)
}

fn material_calc(b: &Arc<Bridge>, facts: &Value, stage: &dyn Fn(&str, &'static str)) -> Result<Option<(&'static str, bool)>, String> {
    stage("資材計算: アプリを準備中", "prepare");
    let (db, own) = (path(&facts["material"]["db"]), path(&facts["material"]["user_config"]));
    make_parent(&db)?;
    make_parent(&own)?;
    startup::migrate_material(config::app_root(), &db, &own);
    if startup::prepare_db(&db, "資材計算", true)? {
        stage("資材計算: 手元のDBが壊れていたので作り直しました(取り込み直します)", "prepare");
    }
    distribution(b, "material.distribution");
    let (on, has_copy) = material::before_import(b, facts);
    if on {
        stage("資材計算: 取り込み中", "import");
    } else {
        log::info("coil_tool.launcher", "起動時の自動取り込みは設定でOFFになっています");
    }
    b.kick("material.boot");
    if !on {
        return Ok(None);
    }
    // 取り込みの上限は資材計算だけ短い(前の版と同じ)。過ぎたら待つのをやめ、裏で続ける
    let late = b.clone();
    thread::spawn(move || {
        if !late.wait_done("material.boot", IMPORT_WAIT) && !late.is_ready() {
            log::warn("coil_tool.launcher", &format!("取り込みが {}秒 で終わらないので、先に画面を開きます", IMPORT_WAIT.as_secs()));
        }
        late.mark_done("material.boot.wait");
    });
    Ok(Some(("material.boot.wait", has_copy)))
}

// ------------------------------------------------------------------ 15分おきの見比べ
fn watch_sources(b: &Arc<Bridge>) {
    const NAME: &str = "coil_packing_tools.auto_refresh";
    log::info(NAME, &format!("参照パスと手元の写しの見比べを {} 分おきに行います", REFRESH_EVERY.as_secs() / 60));
    let b = Arc::downgrade(b);
    thread::spawn(move || loop {
        thread::sleep(REFRESH_EVERY);
        let Some(b) = b.upgrade().filter(|b| !b.closing()) else { return };
        b.kick("details.refresh");
        b.kick("material.refresh");
        let Some(facts) = b.facts() else { return };
        let look = std::panic::AssertUnwindSafe(|| lot_lookup::refresh_copies(&details_import::sources(&facts)));
        if std::panic::catch_unwind(look).is_err() {
            log::warn(NAME, "ペナラベル: 参照パスとの見比べに失敗しました(次の回にまた見ます)");
        }
        // 長く動かし続けても、古いログとエラーの記録がたまらないように
        clean(&b);
    });
}
/// 残す日数を過ぎたログとエラーの記録を消す(1日1回)
fn clean(b: &Bridge) {
    static LAST: Mutex<Option<chrono::NaiveDate>> = Mutex::new(None);
    let (today, Some(logs)) = (Local::now().date_naive(), b.logs()) else { return };
    if LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(today) == Some(today) {
        return;
    }
    let n = logs.cleanup_old(today).len() + b.incidents().map_or(0, |i| i.cleanup_old(today).len());
    if n > 0 {
        let keep = coil_biz::local_settings::log_keep_days(&coil_biz::local_settings::load(&logs.place.settings));
        log::info(NAME, &format!("古いログとエラーの記録を {n} 件消しました({keep} 日より前)"));
    }
}

/// 終わるとき
pub fn close(b: &Bridge) {
    if b.logs().is_none() {
        return;
    }
    // 共有の上のDB などで閉じるのに手間取っても、終わるのを待たせない
    let (tell, done) = std::sync::mpsc::channel();
    thread::spawn(move || {
        pena::close();
        let _ = tell.send(());
    });
    let _ = done.recv_timeout(Duration::from_secs(3));
    log::info(NAME, &format!("終了しました: mode=main({})", if b.kind() == "browser" { "ブラウザ版" } else { "デスクトップ版" }));
}
