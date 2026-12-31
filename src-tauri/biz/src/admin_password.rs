//! 管理者パスワードの照合(土5。元: `meisai/admin_password.py`)。
//!
//! 既定の値は**ここに書かない**(持ち主に聞く)。値はログにも応答にも出さない

use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::details::{Details, No, SHARED};
use crate::log;
use crate::pynum::strip;
use crate::shared_settings::{Snapshot, FILE_NAME};

const NAME: &str = "meisai.admin_password";
/// 短すぎるものは断る。厳しくすると紙に書いて貼られる
pub const MIN_LENGTH: usize = 4;
pub const WRONG: &str = "wrong_password";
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

/// 変えてあれば、撹拌した値
pub fn stored(shared: &Snapshot) -> Option<&str> {
    shared.values.get(KEY).and_then(|v| v.as_str()).filter(|v| !strip(v).is_empty())
}

/// 合っているか。控えの JSON が読めないときは断る(「変えていない」と取り違えない)
pub fn verify(password: &str, shared: &Snapshot, is_default: &dyn Fn(&str) -> bool) -> bool {
    if let Some(stored) = stored(shared) {
        return matches(password, stored);
    }
    if !shared.json_problem.is_empty() {
        log::warn(NAME, &format!("管理者パスワードの控えを読めないので断りました: {}", shared.json_problem));
        return false;
    }
    is_default(password)
}

impl Details {
    pub fn verify_with(&self, password: &str, shared: &Snapshot) -> bool {
        verify(password, shared, &*self.is_default_password)
    }
    pub fn verify(&self, password: &str) -> bool {
        self.verify_with(password, &self.shared())
    }

    /// 変える前の関門。**何が違うのかは言わない**(総当たりの手がかりになる)
    fn password_gate(&self, current: &str) -> Result<Snapshot, No> {
        let snap = self.shared();
        if snap.source != "shared" {
            return Err(No::new(SHARED, format!("共有に届かないので変えられません。{}", snap.problem)));
        }
        if self.verify_with(current, &snap) { Ok(snap) } else { Err(No::new(WRONG, "いまのパスワードが違います。")) }
    }
    fn save_password(&self, value: &str, action: &str) -> Result<(), No> {
        self.share(KEY, value).map_err(|why| {
            log::warn(NAME, &format!("管理者パスワードを共有へ書けませんでした: {why}"));
            No::new(SHARED, format!("共有に書けないので変えていません。{why}"))
        })?;
        log::info(NAME, if action == "変更" { "管理者パスワードを変更しました(全ライン)" } else { "管理者パスワードを既定に戻しました(全ライン)" });
        self.note_secret(FILE_NAME, KEY, "管理者パスワード", action, "管理者パスワード");
        Ok(())
    }

    pub fn change_password(&self, current: &str, new: &str, confirm: &str) -> Result<String, No> {
        let snap = self.password_gate(current).inspect_err(|no| if no.reason == WRONG {
            log::warn(NAME, "管理者パスワードの変更に失敗しました(いまの値が違う)");
        })?;
        if new.chars().count() < MIN_LENGTH {
            return Err(No::new("too_short", format!("新しいパスワードは{MIN_LENGTH}文字以上にしてください。")));
        }
        if new != confirm {
            return Err(No::new("mismatch", "確認用と一致しません。"));
        }
        if self.verify_with(new, &snap) {
            return Err(No::new("same", "いまと同じパスワードです。"));
        }
        let salt = uuid::Uuid::new_v4();                         // 塩は毎回ちがえばよい(秘密ではない)
        self.save_password(&encode(new, salt.as_bytes(), ITERATIONS), "変更")?;
        Ok("管理者パスワードを変えました(全ラインで共有)。".into())
    }

    pub fn reset_password(&self, current: &str) -> Result<String, No> {
        self.password_gate(current)?;
        self.save_password("", "初期化")?;
        Ok("既定のパスワードに戻しました。".into())
    }
}
