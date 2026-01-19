use regex::Regex;
use std::sync::OnceLock;

static TOKEN_RE: OnceLock<Regex> = OnceLock::new();
static WS_RE: OnceLock<Regex> = OnceLock::new();

fn token_re() -> &'static Regex {
    TOKEN_RE.get_or_init(|| Regex::new(r"[A-Za-z0-9_]+").expect("TOKEN_RE regex must compile"))
}

fn ws_re() -> &'static Regex {
    WS_RE.get_or_init(|| Regex::new(r"\s+").expect("WS_RE regex must compile"))
}

fn fts_escape_phrase(s: &str) -> String {
    // FTS5 phrase uses double quotes; escape internal quotes by removing them (simple + safe)
    let s = s.replace('"', " ");
    let s = ws_re().replace_all(&s, " ");
    let s = s.trim().to_string();
    if s.is_empty() {
        "".to_string()
    } else {
        format!("\"{}\"", s)
    }
}

/// Build a SAFE FTS5 query string.
///
/// Key idea:
/// - Don't pass tokens containing '.' directly (causes: fts5 near ".")
/// - For identifiers like 140.1 or PKG.FUNC, build phrase + token ORs:
///     "140 1" OR "140" OR "1"
///     "PKG COM" OR "PKG" OR "COM"
pub fn fts_query_from_user(query: &str) -> String {
    let q = query.trim();
    if q.is_empty() {
        return "".to_string();
    }

    let tokens: Vec<String> = token_re()
        .find_iter(q)
        .map(|m| m.as_str().to_string())
        .take(12)
        .collect();

    if tokens.is_empty() {
        return fts_escape_phrase(q);
    }

    let phrase = tokens.join(" ");
    let mut parts: Vec<String> = Vec::new();

    let p = fts_escape_phrase(&phrase);
    if !p.is_empty() {
        parts.push(p);
    }

    for t in tokens {
        let tt = fts_escape_phrase(&t);
        if !tt.is_empty() {
            parts.push(tt);
        }
    }

    parts.join(" OR ")
}
