//! Access(.accdb)を読む(ペ1。元: `repositories/access_bridge.py`)。cscript → VBScript → ADODB → ACE。
//!
//! `query_accdb.vbs` は Python と同じ物を使う(ASCII だけ・CRLF)。ACE は 32bit と 64bit が別物なので、
//! 駄目なら、もう一方のビット数の cscript で試す

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value as J;

use super::to_value;
use crate::log;
use crate::pyjson::py_str;
use crate::pynum::{strip, Value};
use crate::source_db::decode_cp932;

const LOG: &str = "modules.packing_pena_label.app.repositories.access_bridge";
/// VBScript の場所(アプリのフォルダから)
pub const VBS: &str = "modules/packing_pena_label/app/repositories/vbs/query_accdb.vbs";

#[derive(Clone, Debug)]
pub struct AccessBridge {
    pub vbs: PathBuf,
    pub timeout: Duration,
    /// 試す cscript.exe の順
    pub candidates: Vec<PathBuf>,
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

enum NoRun {
    /// その場所に cscript が無い
    Missing,
    TimedOut,
    Other(String),
}

impl AccessBridge {
    pub fn new(app_root: &Path, timeout: Duration) -> Self {
        let mut candidates = vec![PathBuf::from("cscript.exe")];
        if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").map_or(PathBuf::from(r"C:\Windows"), PathBuf::from);
            for sub in ["SysWOW64", "Sysnative", "System32"] {
                let path = root.join(sub).join("cscript.exe");
                if sub == "Sysnative" || path.exists() {
                    candidates.push(path);
                }
            }
        }
        Self { vbs: app_root.join(VBS), timeout, candidates }
    }

    pub fn available(&self) -> bool {
        cfg!(windows) && self.vbs.exists()
    }

    /// 黒い窓を出さずに動かす。答えは ASCII、cscript 自身の文はその PC のコードページ
    fn run(&self, exe: &Path, first: &[&str], args: &[&str], timeout: Duration) -> Result<Ran, NoRun> {
        let mut command = Command::new(exe);
        command.args(first).arg(&self.vbs).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => NoRun::Missing,
            _ => NoRun::Other(crate::pyos::os_error(&e, exe)),
        })?;
        fn reader(from: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
            std::thread::spawn(move || {
                let mut out = vec![];
                if let Some(mut f) = from {
                    let _ = f.read_to_end(&mut out);
                }
                out
            })
        }
        let (out, err) = (reader(child.stdout.take()), reader(child.stderr.take()));
        let end = Instant::now() + timeout;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(NoRun::TimedOut);
                }
                Err(e) => return Err(NoRun::Other(e.to_string())),
            }
        };
        let text = |t: std::thread::JoinHandle<Vec<u8>>| {
            let raw = t.join().unwrap_or_default();
            let text = if cfg!(windows) { decode_cp932(&raw, true).unwrap_or_default() } else { String::from_utf8_lossy(&raw).into_owned() };
            text.replace("\r\n", "\n")
        };
        Ok(Ran { code, out: text(out), err: text(err) })
    }

    /// `//B` が出さなかった本当の理由を、一度だけ拾い直す(`//T` で区切るので止まらない)
    fn diagnose(&self, args: &[&str]) -> String {
        let detail = match self.run(&self.candidates[0], &["//nologo", "//T:10"], args, Duration::from_secs(20)) {
            Ok(r) => strip(&(r.err + &r.out)).chars().take(500).collect::<String>(),
            Err(NoRun::Missing) => return "（詳細の取得に失敗: cscript がありません）".into(),
            Err(NoRun::TimedOut) => return "（詳細の取得に失敗: 時間切れ）".into(),
            Err(NoRun::Other(why)) => return format!("（詳細の取得に失敗: {why}）"),
        };
        if detail.is_empty() { detail } else { format!("\n詳細: {detail}") }
    }

    /// 表を読む。(列名, 行)
    pub fn fetch(&self, db: &Path, table: &str) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
        if !self.vbs.exists() {
            return Err(format!("VBScript が見つかりません: {}", self.vbs.display()));
        }
        if !db.exists() {
            return Err(format!("Access ファイルが見つかりません: {}", db.display()));
        }
        let path = db.display().to_string();
        let args = [path.as_str(), table, ""];
        log::info(LOG, &format!("Access 読取: table={table} filter='' db={path}"));
        let mut errors = vec![];
        for (i, exe) in self.candidates.iter().enumerate() {
            let name = exe.display();
            let ran = match self.run(exe, &["//nologo", "//B"], &args, self.timeout) {
                Ok(r) => r,
                Err(NoRun::Missing) => continue,
                Err(NoRun::TimedOut) => return Err(format!("Access 読取がタイムアウトしました ({}s)", self.timeout.as_secs())),
                Err(NoRun::Other(why)) => return Err(why),
            };
            let out = strip(&ran.out);
            if out.is_empty() {
                errors.push(format!("{name}: 応答が空 rc={} stderr={}", ran.code, strip(&ran.err)));
                continue;
            }
            let Ok(data) = serde_json::from_str::<J>(out) else {
                errors.push(format!("{name}: 応答を解釈できません {}", out.chars().take(200).collect::<String>()));
                continue;
            };
            if !super::truthy(&data["ok"]) {
                errors.push(format!("{name}: {}", if super::truthy(&data["error"]) { py_str(&data["error"]) } else { "読取に失敗".into() }));
                continue;
            }
            if i > 0 {
                log::info(LOG, &format!("Access 読取は {name} で成功しました（既定の cscript とは別のビット数）"));
            }
            let list = |v: &J| v.as_array().cloned().unwrap_or_default();
            let fields: Vec<String> = list(&data["fields"]).iter().map(py_str).collect();
            let records: Vec<Vec<Value>> = list(&data["records"]).iter().map(|r| list(r).iter().map(to_value).collect()).collect();
            log::info(LOG, &format!("Access 読取 完了: {} 列 / {} 行", fields.len(), records.len()));
            return Ok((fields, records));
        }
        Err(format!("Access を読めません。\n{}{}", errors.join("\n"), self.diagnose(&args)))
    }
}
