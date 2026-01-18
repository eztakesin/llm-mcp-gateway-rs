use anyhow::{anyhow, Result};
use once_cell::sync::Lazy;
use regex::Regex;

static FORBIDDEN_SQL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(INSERT|UPDATE|DELETE|MERGE|UPSERT|CREATE|ALTER|DROP|TRUNCATE|GRANT|REVOKE|COMMIT|ROLLBACK|SAVEPOINT|BEGIN|DECLARE|CALL|EXECUTE|DBMS_[A-Z0-9_]+|UTL_[A-Z0-9_]+)\b")
        .unwrap()
});
static FOR_UPDATE_SQL: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\bFOR\s+UPDATE\b").unwrap());
static STRIP_BLOCK_COMMENTS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)/\*.*?\*/").unwrap());
static STRIP_LINE_COMMENTS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)--[^\n]*").unwrap());
static FIND_SELECT_WITH: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\b(WITH|SELECT)\b").unwrap());

fn strip_sql_comments_for_checks(sql: &str) -> String {
    let s = STRIP_BLOCK_COMMENTS.replace_all(sql, " ");
    let s = STRIP_LINE_COMMENTS.replace_all(&s, " ");
    s.to_string()
}

fn strip_sql_leading_comments(sql: &str) -> String {
    let mut s = sql.trim_start().to_string();
    loop {
        if s.starts_with("--") {
            if let Some(pos) = s.find('\n') {
                s = s[pos + 1..].trim_start().to_string();
                continue;
            } else {
                return "".to_string();
            }
        }
        if s.starts_with("/*") {
            if let Some(pos) = s.find("*/") {
                s = s[pos + 2..].trim_start().to_string();
                continue;
            } else {
                return "".to_string();
            }
        }
        break;
    }
    s
}

pub fn sanitize_select_sql(sql: &str, max_rows: i64, max_chars: usize) -> Result<String> {
    let mut original = sql.trim().to_string();
    original = Regex::new(r";\s*$").unwrap().replace(&original, "").to_string();

    if original.is_empty() {
        return Err(anyhow!("SQL is empty"));
    }
    if original.len() > max_chars {
        return Err(anyhow!("SQL too long (>{} chars)", max_chars));
    }
    if let Some(pos) = original.find(';') {
        original = original[..pos].trim().to_string();
    }

    let mut candidate = strip_sql_leading_comments(&original);
    candidate = Regex::new(r"(?i)^(SQL|QUERY)\s*:\s*")
        .unwrap()
        .replace(&candidate, "")
        .to_string();
    candidate = candidate.trim_start().to_string();

    let m = FIND_SELECT_WITH.find(&candidate).ok_or_else(|| anyhow!("Only read-only SELECT/WITH queries are allowed"))?;
    if m.start() > 0 {
        candidate = candidate[m.start()..].trim_start().to_string();
    }

    let mut check_sql = strip_sql_comments_for_checks(&candidate);
    check_sql = strip_sql_leading_comments(&check_sql);
    check_sql = Regex::new(r"^\(+\s*").unwrap().replace(&check_sql, "").to_string();

    if FORBIDDEN_SQL.is_match(&check_sql) {
        return Err(anyhow!("Only read-only SELECT/WITH queries are allowed (DML/DDL/PLSQL forbidden)"));
    }
    if !Regex::new(r"(?i)^(WITH\b|SELECT\b)").unwrap().is_match(&check_sql) {
        return Err(anyhow!("Only read-only SELECT/WITH queries are allowed"));
    }
    if FOR_UPDATE_SQL.is_match(&check_sql) {
        return Err(anyhow!("SELECT ... FOR UPDATE is not allowed"));
    }

    Ok(format!("SELECT * FROM ({}) WHERE ROWNUM <= {}", candidate, max_rows))
}
