//! URL の文字(`%E3%81%82` と `a=1&b=2`)

/// `%E3%81%82` のような書き方を元の文字に戻す。崩れていれば `None`。
pub fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `a=1&b=%E3%81%82+x` を分ける
pub fn parse(query: &str) -> Vec<(String, String)> {
    let plain = |t: &str| {
        let t = t.replace('+', " ");
        decode(&t).unwrap_or(t)
    };
    query.split('&').filter(|kv| !kv.is_empty()).map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (plain(k), plain(v))
    }).collect()
}
