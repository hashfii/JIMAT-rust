//! The Rust port of `app/core/pause_parser.py`.

#![forbid(unsafe_code)]

use regex::Regex;
use serde_json::{Number, Value, json};
use std::sync::LazyLock;

static PAUSE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\[PAUSE\s*:\s*(\d+(?:\.\d+)?)\s*\]").expect("valid regex"));

fn trim_py(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
}

fn json_float(x: f64) -> Value {
    Number::from_f64(x).map_or_else(
        || json!({"$num": if x.is_nan() { "NaN" } else { "Infinity" }}),
        Value::Number,
    )
}

/// Port of `parse_pause_markers` (`app/core/pause_parser.py:5`).
pub fn parse_pause_markers(text: Value) -> Result<Value, String> {
    let s = text
        .as_str()
        .ok_or_else(|| "TypeError: expected string or bytes-like object".to_string())?;
    let mut result = Vec::new();
    let mut pos = 0;
    for caps in PAUSE_RE.captures_iter(s) {
        let Some(m) = caps.get(0) else { continue };
        let speech = trim_py(&s[pos..m.start()]);
        if !speech.is_empty() {
            result.push(json!({"$tuple": ["speech", speech]}));
        }
        let secs = caps[1].parse::<f64>().unwrap_or(f64::INFINITY);
        result.push(json!({"$tuple": ["pause", json_float(secs)]}));
        pos = m.end();
    }
    let tail = trim_py(&s[pos..]);
    if !tail.is_empty() {
        result.push(json!({"$tuple": ["speech", tail]}));
    }
    if result.is_empty() && !trim_py(s).is_empty() {
        result.push(json!({"$tuple": ["speech", trim_py(s)]}));
    }
    Ok(Value::Array(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects() {
        let out = parse_pause_markers(json!("[PAUSE:1.5] Awal [pause:0.5]")).expect("ok");
        assert_eq!(out.as_array().map(Vec::len), Some(3));
        assert!(parse_pause_markers(json!(123)).is_err());
    }
}
