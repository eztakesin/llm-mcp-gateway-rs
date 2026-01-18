use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

static UTILITY_TITLE_REGEX: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(create\s+short\s+chat\s+titles|short\s+chat\s+titles)").unwrap()
});

pub fn is_utility_title_request(body: &Value) -> bool {
    body.get("instructions")
        .and_then(|v| v.as_str())
        .map(|s| UTILITY_TITLE_REGEX.is_match(s))
        .unwrap_or(false)
}
