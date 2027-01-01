//! 画面の要求の振り分け(**Axum の Router。窓もブラウザ版も同じもの**)
//!
//! ```text
//! 窓(app://)──┐
//!              ├─▶ 入口の確かめ ─▶ 静的ファイル / 起動の途中の答え / features(業務の口) / 無ければ 404
//! ブラウザ版 ──┘
//! ```

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use serde_json::json;
use tower::ServiceExt;

use crate::bridge::{Bridge, Phase};
use crate::{config, control, features, pages};

/// 受け付け開始の前に来た、画面以外の要求が待つ上限
const CALL_WAIT: Duration = Duration::from_secs(120);
/// 本文の上限
const BODY_LIMIT: usize = 64 * 1024 * 1024;

/// 要求がどこから来るか
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Via {
    /// 窓。外枠の中だけの宛先なので、合言葉は外枠が付ける
    Window,
    /// ブラウザ版(ポート)。ほかのページ・ほかのプロセスからも届くので、Host と Origin を確かめ、
    /// 合言葉は**付け足さない**(画面が持っているものを照合する)
    Browser(u16),
}

#[derive(Clone)]
pub struct Shared {
    pub bridge: Arc<Bridge>,
    pub via: Via,
    born: Instant,
    /// 最後に要求が来た時刻(`born` からの秒)
    touched: Arc<AtomicU64>,
}

impl Shared {
    pub fn new(bridge: Arc<Bridge>, via: Via) -> Self {
        features::install(&bridge);
        Self { bridge, via, born: Instant::now(), touched: Arc::new(AtomicU64::new(0)) }
    }

    /// 最後の要求から何秒たったか
    pub fn quiet_secs(&self) -> u64 {
        self.born.elapsed().as_secs().saturating_sub(self.touched.load(Ordering::SeqCst))
    }
}

pub fn router(shared: Shared) -> Router {
    Router::new()
        .fallback(relay)
        .layer(middleware::from_fn_with_state(shared.clone(), gate))
        .with_state(shared)
}

/// 窓の要求1件に答える(窓の宛先は Axum の待ち受けを通らないので、ここから Router を呼ぶ)
pub async fn answer(router: Router, request: axum::http::Request<Vec<u8>>) -> axum::http::Response<Vec<u8>> {
    let reply = match router.oneshot(request.map(Body::from)).await {
        Ok(reply) => reply,
        Err(never) => match never {},
    };
    let (parts, body) = reply.into_parts();
    let body = to_bytes(body, usize::MAX).await.map(|b| b.to_vec()).unwrap_or_default();
    axum::http::Response::from_parts(parts, body)
}

// ------------------------------------------------------------------
// 入口の確かめ
// ------------------------------------------------------------------
async fn gate(State(shared): State<Shared>, request: Request, next: Next) -> Response {
    shared.touched.store(shared.born.elapsed().as_secs(), Ordering::SeqCst);
    if let Via::Browser(port) = shared.via {
        if let Err((code, why)) = allowed(port, request.headers()) {
            return json_error(StatusCode::FORBIDDEN, code, why);
        }
    }
    next.run(request).await
}

/// ブラウザ版: このアプリの宛先への、このアプリの画面からの要求か。
///
/// Host は別の名前でこのPCを指す手口(DNS リバインディング)を、Origin は別のページからの送信を断る。
/// 送信元を隠した要求(Origin: null)は、ブラウザが同じ画面からだと言っているときだけ通す
fn allowed(port: u16, headers: &HeaderMap) -> Result<(), (&'static str, &'static str)> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    let names = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !names.iter().any(|n| n == text("host")) {
        return Err(("bad_host", "このアドレスからは利用できません"));
    }
    let origin = text("origin");
    let same = origin.is_empty()
        || names.iter().any(|n| origin == format!("http://{n}"))
        || (origin == "null" && text("sec-fetch-site") == "same-origin");
    if !same {
        return Err(("cross_origin", "別のページからは利用できません"));
    }
    Ok(())
}

// ------------------------------------------------------------------
// 答え方
// ------------------------------------------------------------------
fn html(status: StatusCode, body: String) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body))
        .expect("画面")
}

fn json_reply(status: StatusCode, body: serde_json::Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .expect("JSON")
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    json_reply(status, json!({"error": {"code": code, "message": message}}))
}

/// 起動の途中の `/api/health`(身元は合っていて、まだ使えない)
fn health_before_start(bridge: &Bridge) -> Response {
    let stage = bridge.stage();
    json_reply(
        StatusCode::OK,
        json!({
            "app_id": config::app_id(), "display_name": config::display_name(), "version": config::version(), "version_set": config::version_set(),
            "mode": "main", "pid": std::process::id(), "ready": false, "stage": stage.text, "stage_key": stage.key,
            "startup_error": stage.error, "uptime_sec": (bridge.uptime() * 10.0).round() / 10.0, "job": null,
        }),
    )
}
fn boot_page(bridge: &Bridge) -> Response {
    let logs = bridge.logs().map_or_else(config::log_hint, |l| l.dir().display().to_string());
    html(StatusCode::OK, pages::boot(&config::display_name(), &config::version(), &config::app_id(), bridge.token(), &logs))
}

pub(crate) use coil_biz::query::decode as percent_decode;

/// 拡張子から中身の種類
fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("ico") => "image/vnd.microsoft.icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// 静的ファイル。版の付いた URL(`?v=`)は長く控えてよく、それ以外は使う前に確かめてもらう。
/// 表に無い・ファイルが無いときは `None`
fn serve_static(bridge: &Bridge, path: &str, query: &str) -> Option<Response> {
    for (head, folder) in bridge.statics() {
        let Some(rest) = path.strip_prefix(head.as_str()) else { continue };
        let rel = percent_decode(rest)?;
        // フォルダの外へ出させない(`..`・絶対パス・ドライブ名)
        if rel.contains('\\')
            || rel.contains(':')
            || rel.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return None;
        }
        let file = folder.join(&rel).canonicalize().ok()?;
        if !file.starts_with(&folder) || !file.is_file() {
            return None;
        }
        let body = std::fs::read(&file).ok()?;
        let versioned = query.split('&').any(|kv| kv.starts_with("v=") && kv.len() > 2);
        let cache = if versioned { "public, max-age=604800, immutable" } else { "no-cache" };
        return Response::builder()
            .header(header::CONTENT_TYPE, content_type(&file))
            .header(header::CACHE_CONTROL, cache)
            .header("X-Content-Type-Options", "nosniff")
            // 外枠が返した印(試験と、困ったときの切り分け用)
            .header("X-Served-By", "desktop")
            .body(Body::from(body))
            .ok();
    }
    None
}

// ------------------------------------------------------------------
// 1件に答える
// ------------------------------------------------------------------
async fn relay(State(shared): State<Shared>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, BODY_LIMIT).await else {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "大きすぎます");
    };
    // ファイル・DB を読むので、待ち受けのスレッドは使わない
    tokio::task::spawn_blocking(move || relay_blocking(&shared, &parts, &body))
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", "処理できませんでした"))
}

/// 統合画面か(待機画面ではなく)。「終了」のボタンは統合画面にだけある(窓の × も同じ印で見分ける)
fn is_main_screen(body: &[u8]) -> bool {
    let mark = br#"id="quit""#;
    body.windows(mark.len()).any(|w| w == mark)
}

/// 起動の途中の答え。受け付けが始まっていれば `None`
fn before_start(shared: &Shared, parts: &axum::http::request::Parts, wants_page: bool) -> Option<Response> {
    let bridge = &shared.bridge;
    if bridge.phase() == Phase::Started {
        return None;
    }
    let path = parts.uri.path();
    if path == "/api/health" {
        return Some(health_before_start(bridge));
    }
    let given = parts.headers.get("x-tool-token").and_then(|v| v.to_str().ok()).unwrap_or("");
    if path == "/api/shutdown" && parts.method == Method::POST && bridge.failure().is_some() {
        // 起動できなかった画面の「このまま終了する」
        if shared.via != Via::Window && given != bridge.token() {
            return Some(json_error(StatusCode::UNAUTHORIZED, "bad_token", "この画面は無効になりました"));
        }
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(400));
            control::request_exit(0);
        });
        return Some(json_reply(StatusCode::OK, json!({"stopped": true, "stopping": true, "message": "終了します"})));
    }
    if wants_page {
        return Some(match bridge.phase() {
            Phase::Ended => html(StatusCode::SERVICE_UNAVAILABLE, pages::failure(bridge.failure().as_ref(), &config::log_hint())),
            _ if path == "/" || bridge.failure().is_some() => boot_page(bridge),
            _ => html(StatusCode::OK, pages::starting()),
        });
    }
    (!bridge.wait_started(CALL_WAIT)).then(|| json_error(StatusCode::SERVICE_UNAVAILABLE, "starting", "起動していません。アプリを開き直してください。"))
}

fn relay_blocking(shared: &Shared, parts: &axum::http::request::Parts, body: &[u8]) -> Response {
    let bridge = &shared.bridge;
    let path = parts.uri.path();
    let query = parts.uri.query().unwrap_or("");
    let get = parts.method == Method::GET || parts.method == Method::HEAD;
    let wants_page = get && !path.contains("/api/") && !path.contains("/static/");
    if let Some(reply) = before_start(shared, parts, wants_page) {
        return reply;
    }
    if get {
        if let Some(reply) = serve_static(bridge, path, query) {
            return reply;
        }
    }

    let mut headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    if shared.via == Via::Window {
        // 窓からの要求は外枠の中だけのもの。宛先と合言葉は外枠が付ける(ブラウザ版には付けない ──
        // 付けると、合言葉を持たない相手の要求まで通ってしまう)
        headers.retain(|(k, _)| !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("x-tool-token"));
        headers.push(("Host".into(), parts.uri.host().unwrap_or("app.localhost").to_string()));
        headers.push(("X-Tool-Token".into(), bridge.token().into()));
    }
    let Some(reply) = features::answer(bridge, shared.via, parts.method.as_str(), path, query, &headers, body) else {
        // 準備が済む前の統合画面は、待機画面
        return boot_page(bridge);
    };
    if shared.via == Via::Window && wants_page && (300..400).contains(&reply.status) {
        // **画面の移り先(302 など)は、WebView が独自の宛先ではたどらない**
        // (「Redirecting...」のまま止まった)。移り先へ自分で移るページに替える
        let target = reply
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("/");
        return html(StatusCode::OK, pages::moving_to(target));
    }
    if shared.via == Via::Window && path == "/" && reply.status == 200 && is_main_screen(&reply.body) {
        control::screen_shown();
    }
    let mut builder = Response::builder().status(reply.status);
    for (k, v) in &reply.headers {
        // 長さと転送の方法は送る側が自分で決める
        if ["content-length", "transfer-encoding", "connection"].iter().any(|n| k.eq_ignore_ascii_case(n)) {
            continue;
        }
        builder = builder.header(k.as_str(), v.as_str());
    }
    builder
        .body(Body::from(reply.body))
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "bad_reply", "応答を組み立てられませんでした"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Shell;

    fn headers(items: &[(&'static str, &str)]) -> HeaderMap {
        items.iter().map(|(k, v)| (axum::http::HeaderName::from_static(k), v.parse().unwrap())).collect()
    }

    #[test]
    fn 自分の画面からの要求だけ通す() {
        let ok = |items: &[(&'static str, &str)]| allowed(5000, &headers(items)).is_ok();
        assert!(ok(&[("host", "127.0.0.1:5000")]));
        assert!(ok(&[("host", "localhost:5000"), ("origin", "http://localhost:5000")]));
        assert!(!ok(&[]), "Host が無い");
        assert!(!ok(&[("host", "127.0.0.1:5001")]), "ポート違い");
        assert!(!ok(&[("host", "evil.example:5000")]));
        assert!(!ok(&[("host", "127.0.0.1:5000"), ("origin", "http://127.0.0.1:8740")]), "同じPCの別のアプリ");
        assert!(!ok(&[("host", "127.0.0.1:5000"), ("origin", "null")]));
        assert!(ok(&[("host", "127.0.0.1:5000"), ("origin", "null"), ("sec-fetch-site", "same-origin")]));
    }

    #[test]
    fn 元の文字に戻す() {
        assert_eq!(percent_decode("css/a%20b.css").as_deref(), Some("css/a b.css"));
        assert_eq!(percent_decode("%E6%A2%B1.png").as_deref(), Some("梱.png"));
        assert_eq!(percent_decode("%ZZ"), None);
        assert_eq!(content_type(Path::new("x/app.CSS")), "text/css; charset=utf-8");
        assert_eq!(content_type(Path::new("font.ttf")), "font/ttf");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn 準備中は身元だけ答え_画面には起動していますを出す() {
        let shell = Shell { kind: "browser", port: 5000, diagnostic: false };
        let bridge = Bridge::new(std::path::PathBuf::from("/nowhere"), "secret".into(), shell);
        let failed = bridge.clone();
        let router = router(Shared::new(bridge, Via::Browser(5000)));
        let again = router.clone();
        let ask = |path: &str| axum::http::Request::builder().uri(path).header("host", "127.0.0.1:5000").body(vec![]).unwrap();
        let reply = answer(router.clone(), ask("/api/health")).await;
        let v: serde_json::Value = serde_json::from_slice(reply.body()).unwrap();
        assert_eq!(v["pid"], std::process::id());
        assert_eq!(v["ready"], false);
        let page = answer(router, ask("/")).await;
        assert_eq!(page.status(), 200);
        assert!(String::from_utf8_lossy(page.body()).contains("起動しています"));
        // 起動できなかったら、理由を答え、「このまま終了する」は合言葉のある画面からだけ
        failed.fail(crate::bridge::Failure::new("config_error", "だめ", "直す"));
        let reply = answer(again.clone(), ask("/api/health")).await;
        let v: serde_json::Value = serde_json::from_slice(reply.body()).unwrap();
        assert_eq!(v["startup_error"], "だめ\n直す");
        assert_eq!(answer(again.clone(), ask("/details/api/lot")).await.status(), 503);
        let stop = axum::http::Request::builder().method("POST").uri("/api/shutdown").header("host", "127.0.0.1:5000").body(vec![]).unwrap();
        assert_eq!(answer(again, stop).await.status(), 401);
    }
}
