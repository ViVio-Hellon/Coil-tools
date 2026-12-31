//! 見出しクリックの並び替え(元: `common/sql_sort.py`)。数字は数の大きさ → 文字 → 空はいつも最後

fn looks_numeric(col: &str) -> String {
    let t = format!("trim(CAST({col} AS TEXT))");
    format!("(typeof({col}) IN ('integer', 'real') OR ({t} <> '' AND {t} GLOB '*[0-9]*' AND {t} NOT GLOB '*[^0-9.+-]*' \
             AND {t} NOT GLOB '?*[+-]*' AND {t} NOT GLOB '*.*.*'))")
}

/// `ORDER BY` に並べる式。`col` は**実在する列だけ**を引用して渡す
pub fn order_terms(col: &str, direction: &str) -> String {
    let d = if direction.eq_ignore_ascii_case("DESC") { "DESC" } else { "ASC" };
    let num = looks_numeric(col);
    let blank = format!("(trim(CAST({col} AS TEXT)) = '' OR {col} IS NULL)");
    format!("CASE WHEN {blank} THEN 1 ELSE 0 END ASC, CASE WHEN {num} THEN 0 ELSE 1 END {d}, \
             CASE WHEN {num} THEN CAST({col} AS REAL) END {d}, {col} {d}")
}
