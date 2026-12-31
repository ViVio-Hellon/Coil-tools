//! 説明の文書(Markdown)を画面の形にする(明1。元: `app/routes/settings.py` の `_render_markdown`)。
//! 使う記法だけ: 見出し・表・箇条書き・引用・コード・区切り線・段落

use std::sync::LazyLock;

use regex::Regex;

use crate::pynum::strip;

/// Python の `html.escape`
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// Python の `splitlines`(行の終わりは落とす)
pub fn split_lines(text: &str) -> Vec<&str> {
    let end = |c: char| matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(end) {
        out.push(&rest[..at]);
        let c = rest[at..].chars().next().unwrap_or('\n');
        let skip = if rest[at..].starts_with("\r\n") { 2 } else { c.len_utf8() };
        rest = &rest[at + skip..];
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// 行の中の記法。コードを先に取り分ける(中の `**` を強調と読まない)
fn inline(text: &str) -> String {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new("`([^`]+)`").unwrap());
    static STRONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*(.+?)\*\*").unwrap());
    static KEPT: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{0}([0-9]+)\u{0}").unwrap());
    let mut codes = Vec::new();
    let out = escape(text);
    let out = CODE.replace_all(&out, |m: &regex::Captures| {
        codes.push(format!("<code>{}</code>", &m[1]));
        format!("\u{0}{}\u{0}", codes.len() - 1)
    });
    let out = STRONG.replace_all(&out, "<strong>$1</strong>");
    KEPT.replace_all(&out, |m: &regex::Captures| m[1].parse().ok().and_then(|i: usize| codes.get(i).cloned()).unwrap_or_default())
        .into_owned()
}

#[derive(Default)]
struct Page {
    html: String,
    rows: Vec<String>,
    items: Vec<String>,
    para: Vec<String>,
    quote: Vec<String>,
}

impl Page {
    fn flush_para(&mut self) {
        if !self.para.is_empty() {
            self.html += &format!("<p>{}</p>", inline(&self.para.join(" ")));
            self.para.clear();
        }
    }
    fn flush_quote(&mut self) {
        if self.quote.is_empty() {
            return;
        }
        self.html += "<blockquote>";
        for lines in self.quote.split(String::is_empty).filter(|p| !p.is_empty()) {
            self.html += &format!("<p>{}</p>", inline(&lines.join(" ")));
        }
        self.html += "</blockquote>";
        self.quote.clear();
    }
    fn flush_list(&mut self) {
        if !self.items.is_empty() {
            let items: String = self.items.iter().map(|i| format!("<li>{}</li>", inline(i))).collect();
            self.html += &format!("<ul>{items}</ul>");
            self.items.clear();
        }
    }
    fn flush_table(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let cells: Vec<Vec<&str>> =
            self.rows.iter().map(|r| strip(r).trim_matches('|').split('|').map(strip).collect()).collect();
        let row = |cells: &[&str], tag: &str| -> String {
            let inside: String = cells.iter().map(|c| format!("<{tag}>{}</{tag}>", inline(c))).collect();
            format!("<tr>{inside}</tr>")
        };
        // 2行目が `---` の区切りなら、1行目が見出し
        let headed = cells.len() > 1 && cells[1].concat().chars().all(|c| "-: ".contains(c));
        let mut out = String::from("<table>");
        if headed {
            out += &format!("<thead>{}</thead>", row(&cells[0], "th"));
        }
        out += "<tbody>";
        for r in &cells[if headed { 2 } else { 0 }..] {
            out += &row(r, "td");
        }
        self.html += &(out + "</tbody></table>");
        self.rows.clear();
    }
    fn flush_all(&mut self) {
        self.flush_para();
        self.flush_quote();
        self.flush_list();
        self.flush_table();
    }
}

pub fn render(text: &str) -> String {
    let mut p = Page::default();
    let mut code: Vec<&str> = Vec::new();
    let mut in_code = false;
    for line in split_lines(text) {
        let stripped = strip(line);
        if stripped.starts_with("```") {
            if in_code {
                p.html += &format!("<pre><code>{}</code></pre>", escape(&code.join("\n")));
                code.clear();
            } else {
                p.flush_all();
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            code.push(line);
            continue;
        }
        if stripped.is_empty() {
            p.flush_all();
            continue;
        }
        if stripped.starts_with('|') {
            p.flush_para();
            p.flush_quote();
            p.flush_list();
            p.rows.push(stripped.into());
            continue;
        }
        p.flush_table();
        if let Some(rest) = stripped.strip_prefix("- ") {
            p.flush_para();
            p.flush_quote();
            p.items.push(rest.into());
            continue;
        }
        // 字下げした行は、直前の項目の続き
        if line.starts_with([' ', '\t']) {
            if let Some(last) = p.items.last_mut() {
                *last += &format!(" {stripped}");
                continue;
            }
        }
        p.flush_list();
        if let Some(rest) = stripped.strip_prefix('>') {
            p.flush_para();
            p.quote.push(strip(rest).into());
            continue;
        }
        p.flush_quote();
        if let Some(level) = [1, 2, 3].into_iter().find(|n| stripped.starts_with(&format!("{} ", "#".repeat(*n)))) {
            p.flush_para();
            p.html += &format!("<h{level}>{}</h{level}>", inline(&stripped[level + 1..]));
            continue;
        }
        if stripped.len() >= 3 && stripped.chars().all(|c| c == '-') {
            p.flush_para();
            p.html += "<hr>";
            continue;
        }
        p.para.push(stripped.into());
    }
    if in_code && !code.is_empty() {
        p.html += &format!("<pre><code>{}</code></pre>", escape(&code.join("\n")));
    }
    p.flush_all();
    p.html
}
