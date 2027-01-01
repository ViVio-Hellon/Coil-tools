//! 外枠が自分で出す画面。起動の待機画面と、起動できなかったときの画面。

use crate::bridge::Failure;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const STYLE: &str = r#"
 body{margin:0;min-height:100vh;display:grid;place-items:center;background:#eef1f5;color:#101720;
      font-family:system-ui,"Yu Gothic UI","Meiryo UI",sans-serif;line-height:1.7}
 .box{width:min(640px,calc(100vw - 48px));background:#fff;border:1px solid #c9d2dc;border-radius:4px;
      padding:28px 32px;box-shadow:0 6px 20px rgba(16,23,32,.08)}
 h1{margin:0 0 12px;font-size:19px}
 h1.ng{color:#b4232a}
 .hint{margin-top:16px;padding:14px;background:#fdeaea;border-left:4px solid #b4232a;white-space:pre-wrap}
 dt{color:#556171;font-size:13px;margin-top:14px}
 code,pre{font-family:ui-monospace,Consolas,monospace;font-size:12px;background:rgba(0,0,0,.05);
          padding:2px 5px;border-radius:2px;word-break:break-all}
 pre{padding:10px;max-height:16em;overflow:auto;white-space:pre-wrap}
 button{font:inherit;padding:8px 18px;margin-top:16px;cursor:pointer}
 .note{color:#556171;font-size:13px;margin-top:4px}
"#;

/// 起動の待機画面。`/api/health` を見て、段・つまずいた理由を出し、済んだら統合画面へ移る
pub fn boot(display_name: &str, version: &str, app_id: &str, token: &str, log_dir: &str) -> String {
    let js = |t: &str| serde_json::to_string(t).unwrap_or_else(|_| "\"\"".into()).replace('<', "\\u003c");
    include_str!("boot.html").replace("@@NAME@@", &escape(display_name)).replace("@@VERSION@@", &escape(&format!("VER{version}")))
        .replace("@@LOG@@", &escape(log_dir)).replace("@@TOKEN@@", &js(token)).replace("@@APP_ID@@", &js(app_id))
}

/// 準備中に、統合画面のほかを開いたとき。1秒ごとに読み直す
pub fn starting() -> String {
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta http-equiv="refresh" content="1"><title>コイル梱包ツール</title><style>{STYLE}</style></head>
<body><main class="box"><h1>起動しています…</h1><p>しばらくお待ちください。</p></main></body></html>"#
    )
}

/// 移り先へ移るだけのページ(画面の 302 の代わり)。
/// 移り先はアプリの中の経路だけにする(外へは移らない)。
pub fn moving_to(target: &str) -> String {
    let inside = target.starts_with('/') && !target.starts_with("//");
    let target = if inside { target } else { "/" };
    // `</script>` で抜け出させない(JSON は `<` をそのまま書くので、自分で崩す)
    let quoted = serde_json::to_string(target)
        .unwrap_or_else(|_| "\"/\"".into())
        .replace('<', "\\u003c");
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta http-equiv="refresh" content="0;url={url}"><title>コイル梱包ツール</title></head>
<body><script>location.replace({quoted});</script></body></html>"#,
        url = escape(target)
    )
}

/// 起動できず、待機画面も出せない(アプリ一式が無いなど)。**次に何をすればよいか**まで出す
pub fn failure(failure: Option<&Failure>, log_dir: &str) -> String {
    let (message, hint) = failure.map_or(("処理が止まりました", "もう一度起動してください。続けて起きるときは、ログを担当に送ってください。"), |f| (&f.message, &f.hint));
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>起動できませんでした</title>
<style>{STYLE}</style></head><body><main class="box">
<h1 class="ng">起動できませんでした</h1>
<p>{message}</p>
{hint}
<dt>ログの場所</dt><p><code>{log_dir}</code></p>
<button type="button" onclick="location.reload()">もう一度試す</button>
</main><script>setInterval(function(){{fetch("/api/health").catch(function(){{}});}},10000);</script></body></html>"#,
        message = escape(message),
        hint = if hint.is_empty() { String::new() } else { format!(r#"<div class="hint">{}</div>"#, escape(hint)) },
        log_dir = escape(log_dir),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 理由と次の一手が出て_タグは無害化される() {
        let html = failure(Some(&Failure::new("x", "<b>だめ</b>", "置き直す")), "C:\\logs");
        assert!(html.contains("&lt;b&gt;だめ&lt;/b&gt;") && html.contains("置き直す") && html.contains("C:\\logs"));
        assert!(failure(None, "").contains("止まりました"));
    }

    #[test]
    fn 待機画面は外へ取りに行かず_埋めた値が残らない() {
        let html = boot("コイル<梱包>", "1.4.6", "nlm.x", "t\"</script>", "D:\\ログ");
        assert!(html.contains("コイル&lt;梱包&gt;") && html.contains("VER1.4.6") && html.contains("D:\\ログ"));
        assert!(!html.contains("@@") && !html.contains("http://") && !html.contains("https://"));
        assert_eq!(html.matches("</script>").count(), 2);
    }

    #[test]
    fn 移り先はアプリの中だけ() {
        assert!(moving_to("/lot?x=1").contains(r#"location.replace("/lot?x=1")"#));
        assert!(moving_to("https://evil.example/").contains(r#"location.replace("/")"#));
        assert!(moving_to("//evil.example/").contains(r#"location.replace("/")"#));
        let tricky = moving_to("/a\"</script><script>alert(1)</script>");
        assert_eq!(tricky.matches("</script>").count(), 1, "{tricky}");
    }
}
