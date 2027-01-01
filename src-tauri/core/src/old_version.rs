//! 前の版がまだ動いていないか(1.2.83 以前のブラウザ版と、統合前の単体版3つ)。
//!
//! どちらも Python がポートで待ち受け、**いまの版と同じ手元のデータ**を読み書きする。同時には動かせない。
//! 記録(`main.lock` など)は、いつもの場所のほか、Microsoft Store の Python だけが見る場所にも残る。
//! 見分けられないことで起動は止めない

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use coil_biz::log;
use coil_biz::startup::private_places;
use serde_json::{json, Value};

use crate::{config, process};

const NAME: &str = "coil_packing_tools.launch_guard";
const PROBE: Duration = Duration::from_millis(1500);
/// 錠を書いた時刻とプロセスの起動時刻を比べるときの余裕(秒)
const SLACK: f64 = 2.0;
/// 前の版が終わるのを待つ上限
const GONE: Duration = Duration::from_secs(10);

/// 前の版が書いた錠
struct Lock {
    path: PathBuf,
    pid: u32,
    port: u16,
    url: String,
    token: String,
    written: f64,
}

/// 記録を探す所。いつもの場所と、Store の Python だけが見る場所
fn folders(usual: PathBuf, name: &str) -> Vec<PathBuf> {
    let mut out = vec![usual];
    out.extend(private_places(&config::local_base()).into_iter().map(|p| p.join(name).join("runtime")));
    out
}
fn locks() -> Vec<PathBuf> {
    if config::separate_place() {
        return vec![config::local_root().join("runtime").join("main.lock")];
    }
    folders(config::local_root().join("runtime"), "CoilPackingTools").into_iter().map(|d| d.join("main.lock")).collect()
}

/// 無ければ None。**あるのに読めないのを「無い」と取り違えない**
fn read(path: &Path) -> Option<Result<Lock, String>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(Err(e.to_string())),
    };
    let v: Value = match serde_json::from_str(&text) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => return Some(Err("形が違います".into())),
        Err(e) => return Some(Err(e.to_string())),
    };
    let of = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Some(Ok(Lock { path: path.into(), pid: v["pid"].as_u64().unwrap_or(0) as u32, port: v["port"].as_u64().unwrap_or(0) as u16,
                   url: of("url"), token: of("token"), written: v["started_at"].as_f64().unwrap_or(0.0) }))
}

// ------------------------------------------------------------------ 自分の PC の中だけの通信
/// 127.0.0.1 へ1回たずねる(プロキシは通らない)。(状態, 本文の JSON)
fn ask(port: u16, method: &str, path: &str, token: &str, body: &str, limit: Duration) -> Option<(u16, Value)> {
    let end = Instant::now() + limit;
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), limit).ok()?;
    s.set_write_timeout(Some(limit)).ok()?;
    let token = if token.is_empty() { String::new() } else { format!("X-Tool-Token: {token}\r\n") };
    let text = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{token}Content-Type: application/json\r\n\
               Content-Length: {}\r\n\r\n{body}", body.len());
    s.write_all(text.as_bytes()).ok()?;
    let (mut got, mut part) = (Vec::new(), [0u8; 4096]);
    loop {
        let left = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        s.set_read_timeout(Some(left)).ok()?;
        match s.read(&mut part) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&part[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(_) => return None,
        }
        if got.len() > 1 << 20 {
            return None;
        }
    }
    let text = String::from_utf8_lossy(&got);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.split(' ').nth(1)?.parse().ok()?;
    // 分けて送る形(chunked)でも、JSON は最初の { から最後の } まで
    let json = body.find('{').zip(body.rfind('}')).and_then(|(a, b)| serde_json::from_str(body.get(a..=b)?).ok());
    Some((status, json.unwrap_or(Value::Null)))
}
fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(500)).is_ok()
}
fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

impl Lock {
    /// 書いた本人がまだ居るか。番号は使い回されるので、起動した時刻も見る
    fn owner_alive(&self) -> bool {
        match process::started_secs(self.pid) {
            None => process::started(self.pid).is_some(),
            Some(started) => self.written <= 0.0 || started <= self.written + SLACK,
        }
    }
    fn health(&self) -> Option<Value> {
        ask(self.port, "GET", "/api/health", "", "", PROBE).map(|r| r.1)
    }
    fn is_ours(health: &Value) -> bool {
        health["app_id"] == config::app_id().as_str() && health["mode"] == "main"
    }
    fn remove(&self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => log::info(NAME, "前の版の起動の印を片付けました"),
            Err(e) => log::warn(NAME, &format!("前の版の起動の印を消せませんでした: {e}")),
        }
    }
    fn gone(&self, limit: Duration) -> bool {
        until(limit, || !self.owner_alive())
    }
}

// ------------------------------------------------------------------ 起動してよいか
/// 前の版が使用中なら、その画面 (url, pid)。違う版なら先に終わってもらう
pub fn existing() -> Option<(String, u32)> {
    locks().iter().find_map(|path| match read(path)? {
        Ok(lock) => check(&lock),
        Err(why) => {
            log::warn(NAME, &format!("前の版の起動の印を読めませんでした ({}): {why}", path.display()));
            None
        }
    })
}
fn check(lock: &Lock) -> Option<(String, u32)> {
    let join = || Some((lock.url.clone(), lock.pid));
    if !lock.owner_alive() {
        lock.remove();
        return None;
    }
    let Some(health) = lock.health() else {
        if listening(lock.port) {
            log::warn(NAME, &format!("前の版(pid {})が答えません。処理の途中かもしれないので、そちらを使います", lock.pid));
            return join();
        }
        if lock.gone(GONE) {
            lock.remove();
        }
        return None;
    };
    if !Lock::is_ours(&health) {
        lock.remove();
        return None;
    }
    // force は付けない。取り込みの途中・画面で確かめ中なら断られ、そのときは動いている方を使う
    log::warn(NAME, &format!("前の版({})が動いています。終わってもらいます", health["version"].as_str().unwrap_or("不明")));
    let said = ask(lock.port, "POST", "/api/shutdown", &lock.token, "{}", Duration::from_secs(5));
    if said.is_none_or(|(status, _)| status != 200) || !lock.gone(GONE) {
        log::warn(NAME, "前の版を終わらせられませんでした。動いている方を使います");
        return join();
    }
    lock.remove();
    None
}

/// 統合前の単体版(3つとも、いまの版と同じ手元のデータを使う)で、動いているもの
pub fn standalone(usual: &[PathBuf; 3]) -> Vec<String> {
    const APPS: [(&str, &str, u16, &str); 3] = [("梱包明細(単体版)", "nlm.packing-details", 8733, "PackingDetails"), ("ペナラベル(単体版)", "PackingPenaLabel", 8731, "PackingPenaLabel"),
                                                ("資材計算(単体版)", "nlm.coil-material-tool", 8733, "CoilMaterialTool")];
    let mut found = vec![];
    for ((label, id, port, name), path) in APPS.iter().zip(usual) {
        let file = path.file_name().unwrap_or_default();
        let known = if config::separate_place() { vec![path.clone()] } else {
            folders(path.parent().unwrap_or(path).into(), name).into_iter().map(|d| d.join(file)).collect()
        };
        let noted = known.iter().filter_map(|p| serde_json::from_str::<Value>(&std::fs::read_to_string(p).ok()?).ok()).collect::<Vec<_>>();
        // 記録が無ければ、決まりのポートも見る(試しの場所で動くときは、ふだんの版を見ない)
        let mut ports: Vec<(u16, u64)> = noted.iter().map(|v| (v["port"].as_u64().unwrap_or(0) as u16, v["pid"].as_u64().unwrap_or(0))).filter(|p| p.0 > 0).collect();
        if !config::separate_place() && !ports.iter().any(|p| p.0 == *port) {
            ports.push((*port, 0));
        }
        for (port, pid) in ports {
            let Some((_, v)) = ask(port, "GET", "/api/health", "", "", Duration::from_millis(600)) else { continue };
            if [&v["app_id"], &v["appId"]].iter().any(|x| x.as_str() == Some(id)) {
                found.push(format!("{label}(ポート {port}{})", if pid > 0 { format!("・pid {pid}") } else { String::new() }));
                break;
            }
        }
    }
    found
}

// ------------------------------------------------------------------ 止める(--stop)
const STOPPED: i32 = 0;
const FAILED: i32 = 1;
const REFUSED: i32 = 3;
const GONE_ALREADY: &str = "すでに終了していました。残っていた起動の印を片付けました。Start.vbs で起動できます";

/// 前の版が残っていれば止める。(1行目に結果を書いた文, 終了コード)。残っていなければ None
pub fn stop(force: bool) -> Option<(String, i32)> {
    let mut out = None;
    for path in locks() {
        let (message, code) = match read(&path) {
            None => continue,
            Some(Err(_)) => ("起動の印(ロック)を読めないので、止まったか確かめられません。しばらくしてもう一度試すか、タスクマネージャーで確かめてください".into(), FAILED),
            Some(Ok(lock)) => stop_one(&lock, force),
        };
        let line = if code == STOPPED { format!("[済] main: {message}") } else { format!("止めませんでした: {message}") };
        if code != STOPPED {
            return Some((line, code));
        }
        out = Some((line, code));
    }
    out
}
fn stop_one(lock: &Lock, force: bool) -> (String, i32) {
    let health = lock.health().filter(Lock::is_ours);
    let Some(health) = health else {
        if !lock.owner_alive() {
            lock.remove();
            return ("動いていませんでした。残っていた起動の印を片付けました。Start.vbs で起動できます".into(), STOPPED);
        }
        return by_pid(lock, force, false);
    };
    let (status, said) = ask(lock.port, "POST", "/api/shutdown", &lock.token, &json!({"force": force}).to_string(), Duration::from_secs(10)).unwrap_or_default();
    let message = |other: &str| said["message"].as_str().filter(|m| !m.is_empty()).unwrap_or(other).to_string();
    match said["reason"].as_str() {
        Some("asking") => {
            return if until(Duration::from_secs(15), || !listening(lock.port)) {
                lock.remove();
                ("画面で確かめてもらい、終了しました".into(), STOPPED)
            } else {
                ("まだ画面で確認中です。画面を見てください(済めば自分で終わります)".into(), REFUSED)
            };
        }
        Some("refused") => return (message("画面で「閉じない」が選ばれました"), REFUSED),
        _ => {}
    }
    if status == 409 {
        let running: Vec<&str> = said["running"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        return (format!("実行中の処理があります: {}\n    中断して止めるには --force を付けてください", running.join(", ")), REFUSED);
    }
    if status == 200 && lock.gone(Duration::from_secs(16)) {
        lock.remove();
        let failed = health["startup_error"].as_str().is_some_and(|e| !e.is_empty());
        return (if failed { "終了しました(起動できなかった画面から)" } else { "正常に終了しました" }.into(), STOPPED);
    }
    by_pid(lock, force, health["pid"] == lock.pid)
}
/// 答えないとき。落とすのは --force があり、本人と分かったときだけ
fn by_pid(lock: &Lock, force: bool, answered: bool) -> (String, i32) {
    if !lock.owner_alive() {
        lock.remove();
        return (GONE_ALREADY.into(), STOPPED);
    }
    if !answered && !process::looks_like_python(lock.pid) {
        return (format!("pid {} はこのアプリではないようなので止めません。\n    手動で確認してください(ロック: {})", lock.pid, lock.path.display()), FAILED);
    }
    if !force {
        return ("終了要求に応じません(処理の途中かもしれません)。少し待ってからもう一度、強制的に止めるには --force を付けてください".into(), FAILED);
    }
    process::kill(lock.pid);
    if !lock.gone(Duration::from_secs(5)) {
        return (format!("強制終了を頼みましたが、まだ動いています(pid {})。\n    タスクマネージャーで python を確かめてください", lock.pid), FAILED);
    }
    lock.remove();
    ("終了しました".into(), STOPPED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// 1回だけ答える前の版の代わり
    fn answer(replies: Vec<(u16, Value)>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || for (status, body) in replies {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 2048];
            let _ = s.read(&mut b);
            let body = body.to_string();
            let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        });
        port
    }
    fn lock(name: &str, pid: u32, port: u16, written: f64) -> Lock {
        let path = std::env::temp_dir().join(format!("coil-old-{name}-{}.lock", std::process::id()));
        std::fs::write(&path, json!({"pid": pid, "port": port, "url": "http://x/", "token": "t", "started_at": written}).to_string()).unwrap();
        read(&path).unwrap().unwrap()
    }
    fn now() -> f64 {
        coil_biz::shell::remote_stop::now()
    }

    #[test]
    fn 居ない人の印は片付けて進む() {
        // 番号は自分だが、印を書いたあとに起動したことになる = 使い回し
        let l = lock("reused", std::process::id(), 9, 1000.0);
        assert!(check(&l).is_none());
        assert!(!l.path.exists());
        let l = lock("gone", u32::MAX - 7, 9, now());
        assert_eq!(stop_one(&l, false).1, STOPPED);
        assert!(!l.path.exists());
    }

    #[test]
    fn 断られたら_止めずに動いている方を使う() {
        let ours = json!({"app_id": config::app_id(), "mode": "main", "version": "1.2.83", "pid": std::process::id()});
        let busy = json!({"reason": "busy", "running": ["取り込み"]});
        let l = lock("busy", std::process::id(), answer(vec![(200, ours.clone()), (409, busy.clone())]), now());
        assert_eq!(check(&l), Some(("http://x/".into(), std::process::id())));
        assert!(l.path.exists());
        let l = Lock { port: answer(vec![(200, ours), (409, busy)]), ..l };
        let (text, code) = stop_one(&l, false);
        assert_eq!(code, REFUSED, "{text}");
        assert!(text.contains("取り込み"));
        // 別のアプリが同じポートに居る: 印だけ片付ける
        let l = Lock { port: answer(vec![(200, json!({"app_id": "other"}))]), ..l };
        assert!(check(&l).is_none());
        assert!(!l.path.exists());
    }
}
