//! 管理者パスワードの照合(土5。元: `meisai/admin_password.py`)。
//!
//! 既定の値は**ここに書かない**(呼ぶ側が渡す)。変える・戻す(共有への書き込み)は、画面を切り替えるときに移す

use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::log;
use crate::pynum::strip;
use crate::shared_settings::Snapshot;

pub const KEY: &str = "admin_password";
const SCHEME: &str = "pbkdf2";
pub const ITERATIONS: u32 = 200_000;
pub const SALT_BYTES: usize = 16;

/// `pbkdf2$<繰り返し>$<塩>$<結果>`
pub fn encode(password: &str, salt: &[u8], iterations: u32) -> String {
    let digest = pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(password.as_bytes(), salt, iterations);
    format!("{SCHEME}${iterations}${}${}", STANDARD.encode(salt), STANDARD.encode(digest))
}

/// 長さ・中身の違いで時間が変わらない比べ方
fn same(a: &str, b: &str) -> bool {
    let tag = |t: &str| Hmac::<Sha256>::new_from_slice(b"compare").expect("鍵").chain_update(t.as_bytes());
    tag(a).verify_slice(&tag(b).finalize().into_bytes()).is_ok()
}

/// 撹拌した値と合うか。壊れた値は合わない
pub fn matches(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let [SCHEME, iterations, salt, _] = parts[..] else {
        return false;
    };
    match (iterations.parse::<u32>(), STANDARD.decode(salt)) {
        (Ok(n), Ok(salt)) if n > 0 => same(&encode(password, &salt, n), stored),
        _ => false,
    }
}

/// 合っているか。控えの JSON が読めないときは断る(「変えていない」と取り違えない)
pub fn verify(password: &str, shared: &Snapshot, default: &str) -> bool {
    let stored = shared.values.get(KEY).and_then(|v| v.as_str()).filter(|v| !strip(v).is_empty());
    if let Some(stored) = stored {
        return matches(password, stored);
    }
    if !shared.json_problem.is_empty() {
        log::warn("meisai.admin_password", &format!("管理者パスワードの控えを読めないので断りました: {}", shared.json_problem));
        return false;
    }
    same(password, default)
}
