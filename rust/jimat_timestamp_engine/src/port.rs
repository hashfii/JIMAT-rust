//! The Rust port of `app/core/timestamp_engine.py`.

#![forbid(unsafe_code)]

use fancy_regex::Regex;
use num_bigint::BigUint;
use serde_json::Value;
use std::sync::LazyLock;

const ND_BASES: [u32; 68] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650,
    0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0,
    0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E950,
    0x1FBF0,
];

fn compile(pat: &str) -> Option<Regex> {
    Regex::new(pat).ok()
}

const WB_R: &str = r"(?![\p{L}\p{N}_])";
const PY_WS: &str = r"[ \t\n\r\x0b\x0c\x1c\x1d\x1e\x1f\p{White_Space}]";

static TIMESTAMP_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"\[(?:(\d{1,3}):)?(\d{1,2}):(\d{2})(?:[.,](\d+))?\]"));
static TIMESTAMP_FULL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"\A\[(?:(\d{1,3}):)?(\d{1,2}):(\d{2})(?:[.,](\d+))?\]\z"));
static MD_HEAD_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(&format!(r"(?m)^\s*[*#_]+{PY_WS}*")));
static INLINE_EDITOR_NOTE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?im){PY_WS}*[-—–]{PY_WS}*(?:keluarin|keluarkan|catatan|note|editor|visual tambahan|visual(?:nya)?|dialog(?:nya)?|kalimat(?:nya)?){WB_R}[^\n]*$"
    ))
});
static EDITOR_NOTE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i)\A{PY_WS}*(?:[-—–]{PY_WS}*)?(?:keluarin|keluarkan|keluar|visual|dialog|kalimat|catatan|note|editor|visual tambahan){WB_R}.*\z"
    ))
});
static MULTI_WS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile(&format!(r"{PY_WS}+")));
static MD_WRAP_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"[*_`]+"));
static SMPTE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"\A(\d{1,3}):(\d{2}):(\d{2}):(\d{2})\z"));
static COLON_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"\A(?:(\d{1,3}):)?(\d{1,2}):(\d{2})(?:[.,](\d+))?\z"));
static NAT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i)\A(?:(\d{{1,3}}){PY_WS}*(?:h|hr|hrs|hour|hours|jam){PY_WS}*)?(?:(\d{{1,3}}){PY_WS}*(?:m|min|mins|minute|minutes|menit){PY_WS}*)?(\d{{1,2}}(?:[.,]\d+)?){PY_WS}*(?:s|sec|secs|second|seconds|detik|dtk){WB_R}\z"
    ))
});
static DOT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"\A(?:(\d{1,3})\.)?(\d{1,2})\.(\d{2})\z"));
static NUMERIC_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"\A\d+(?:[.,]\d+)?\z"));

fn is_py_ws(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001c}'..='\u{001f}')
}

fn trim_py(s: &str) -> &str {
    s.trim_matches(is_py_ws)
}

fn sub_all(re: &Option<Regex>, text: &str, rep: &str) -> String {
    match re {
        Some(r) => r.replace_all(text, rep).into_owned(),
        None => text.to_string(),
    }
}

fn is_match(re: &Option<Regex>, text: &str) -> bool {
    re.as_ref()
        .is_some_and(|r| r.is_match(text).unwrap_or(false))
}

fn unicode_digit(ch: char) -> Option<u8> {
    let cp = ch as u32;
    let idx = ND_BASES.partition_point(|&b| b <= cp);
    idx.checked_sub(1)
        .filter(|&i| cp - ND_BASES[i] < 10)
        .map(|i| (cp - ND_BASES[i]) as u8)
}

fn ascii_digits(s: &str) -> String {
    s.chars()
        .filter_map(|c| unicode_digit(c).map(|d| char::from(b'0' + d)))
        .collect()
}

fn parse_uint(s: &str) -> Option<u64> {
    ascii_digits(s).parse::<u64>().ok()
}

fn parse_ufloat(s: &str) -> Option<f64> {
    let mut norm = String::with_capacity(s.len());
    for ch in s.chars() {
        if let Some(d) = unicode_digit(ch) {
            norm.push(char::from(b'0' + d));
        } else if ch == ',' || ch == '.' {
            norm.push('.');
        }
    }
    norm.parse::<f64>().ok()
}

fn py_splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut iter = s.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        if ch == '\r' {
            lines.push(&s[start..i]);
            if let Some(&(j, '\n')) = iter.peek() {
                iter.next();
                start = j + 1;
            } else {
                start = i + 1;
            }
        } else if matches!(
            ch,
            '\n' | '\u{000b}' | '\u{000c}' | '\u{001c}'
                ..='\u{001e}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(&s[start..i]);
            start = i + ch.len_utf8();
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// Port of `clean_narration` (`app/core/timestamp_engine.py:79`).
pub fn clean_narration(text: String) -> Result<String, String> {
    let mut t = sub_all(&MD_HEAD_RE, &text, "");
    t = sub_all(&INLINE_EDITOR_NOTE_RE, &t, "");
    let mut lines = Vec::new();
    for line in py_splitlines(&t) {
        let s = trim_py(line);
        if s.is_empty() || is_match(&EDITOR_NOTE_RE, s) || is_match(&TIMESTAMP_FULL_RE, s) {
            continue;
        }
        let cleaned = sub_all(&TIMESTAMP_RE, s, "");
        let trimmed = trim_py(&cleaned);
        if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
    }
    let joined = lines.join(" ");
    let collapsed = sub_all(&MULTI_WS_RE, &joined, " ");
    Ok(trim_py(&collapsed).to_string())
}

/// Port of `parse_timestamp_to_seconds` (`app/core/timestamp_engine.py:99`).
pub fn parse_timestamp_to_seconds(
    ts: Value,
    allow_dot: Option<bool>,
    allow_numeric: Option<bool>,
    fps: Option<f64>,
) -> Result<Option<f64>, String> {
    let allow_dot = allow_dot.unwrap_or(false);
    let allow_numeric = allow_numeric.unwrap_or(false);
    let fps = fps.unwrap_or(30.0);
    let raw_str = match &ts {
        Value::Bool(_) | Value::Null | Value::Array(_) => return Ok(None),
        Value::Number(n) => {
            if let Some(v) = n.as_f64() {
                return Ok((allow_numeric && v >= 0.0).then_some(v));
            }
            return Ok(None);
        }
        Value::Object(o) => {
            if o.len() == 1
                && let Some(Value::String(kind)) = o.get("$num")
            {
                let v = match kind.as_str() {
                    "Infinity" => f64::INFINITY,
                    "-Infinity" => f64::NEG_INFINITY,
                    "-0" => -0.0,
                    _ => f64::NAN,
                };
                return Ok((allow_numeric && v >= 0.0).then_some(v));
            }
            if o.len() == 1
                && let Some(Value::String(s)) = o.get("$int")
            {
                if !allow_numeric || s.starts_with('-') {
                    return Ok(None);
                }
                return Ok(s.parse::<f64>().ok().filter(|v| *v >= 0.0));
            }
            return Ok(None);
        }
        Value::String(s) => s.as_str(),
    };

    let stripped = sub_all(&MD_WRAP_RE, raw_str, "");
    let mut raw = trim_py(&stripped);
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.chars().count() >= 2
        && let (Some(first), Some(last)) = (raw.chars().next(), raw.chars().next_back())
        && "[({<".contains(first)
        && "])}>".contains(last)
    {
        let inner = &raw[first.len_utf8()..raw.len() - last.len_utf8()];
        raw = trim_py(inner);
    }

    if let Some(re) = &*SMPTE_RE
        && let Ok(Some(caps)) = re.captures(raw)
        && let (Some(hh), Some(mm), Some(ss), Some(ff)) = (
            caps.get(1).and_then(|m| parse_uint(m.as_str())),
            caps.get(2).and_then(|m| parse_uint(m.as_str())),
            caps.get(3).and_then(|m| parse_uint(m.as_str())),
            caps.get(4).and_then(|m| parse_uint(m.as_str())),
        )
    {
        if mm >= 60 || ss >= 60 || ff >= 60 {
            return Ok(None);
        }
        let eff_fps = if fps.is_nan() { fps } else { fps.max(1.0) };
        return Ok(Some(
            (hh * 3600 + mm * 60 + ss) as f64 + (ff as f64 / eff_fps),
        ));
    }

    if let Some(re) = &*COLON_RE
        && let Ok(Some(caps)) = re.captures(raw)
        && let (Some(minutes), Some(seconds)) = (
            caps.get(2).and_then(|m| parse_uint(m.as_str())),
            caps.get(3).and_then(|m| parse_uint(m.as_str())),
        )
    {
        if seconds >= 60 {
            return Ok(None);
        }
        let hours = match caps.get(1) {
            Some(h) => {
                if minutes >= 60 {
                    return Ok(None);
                }
                parse_uint(h.as_str()).unwrap_or(0)
            }
            None => 0,
        };
        let mut total = (hours * 3600 + minutes * 60 + seconds) as f64;
        if let Some(ms) = caps.get(4)
            && let Ok(frac) = format!("0.{}", ascii_digits(ms.as_str())).parse::<f64>()
        {
            total += frac;
        }
        return Ok(Some(total));
    }

    if let Some(re) = &*NAT_RE
        && let Ok(Some(caps)) = re.captures(raw)
        && let Some(seconds) = caps.get(3).and_then(|m| parse_ufloat(m.as_str()))
    {
        let h_m = caps.get(1);
        let m_m = caps.get(2);
        let hours = h_m.and_then(|m| parse_uint(m.as_str())).unwrap_or(0);
        let minutes = m_m.and_then(|m| parse_uint(m.as_str())).unwrap_or(0);
        if seconds >= 60.0 && (h_m.is_some() || m_m.is_some()) {
            return Ok(None);
        }
        if minutes >= 60 && h_m.is_some() {
            return Ok(None);
        }
        return Ok(Some((hours * 3600 + minutes * 60) as f64 + seconds));
    }

    if allow_dot
        && let Some(re) = &*DOT_RE
        && let Ok(Some(caps)) = re.captures(raw)
        && let (Some(minutes), Some(seconds)) = (
            caps.get(2).and_then(|m| parse_uint(m.as_str())),
            caps.get(3).and_then(|m| parse_uint(m.as_str())),
        )
    {
        if seconds >= 60 {
            return Ok(None);
        }
        let hours = match caps.get(1) {
            Some(h) => {
                if minutes >= 60 {
                    return Ok(None);
                }
                parse_uint(h.as_str()).unwrap_or(0)
            }
            None => 0,
        };
        return Ok(Some((hours * 3600 + minutes * 60 + seconds) as f64));
    }

    if allow_numeric && is_match(&NUMERIC_RE, raw) {
        return Ok(parse_ufloat(raw).filter(|&v| v >= 0.0));
    }

    Ok(None)
}

/// Port of `format_seconds` (`app/core/timestamp_engine.py:183`).
pub fn format_seconds(mut sec: f64) -> Result<String, String> {
    if sec.is_nan() {
        return Err("ValueError: cannot convert float NaN to integer".to_string());
    }
    if sec < 0.0 {
        sec = 0.0;
    }
    if sec.is_infinite() {
        return Err("OverflowError: cannot convert float infinity to integer".to_string());
    }
    let whole_f = sec.trunc();
    let mut whole = if whole_f == 0.0 {
        BigUint::ZERO
    } else {
        let bits = whole_f.to_bits();
        let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
        let mant = (1u64 << 52) | (bits & ((1u64 << 52) - 1));
        let shift = exp - 52;
        if shift >= 0 {
            BigUint::from(mant) << (shift as usize)
        } else {
            BigUint::from(mant >> ((-shift) as usize))
        }
    };
    let mut frac = sec - whole_f;
    if frac >= 0.9995 {
        whole += 1u32;
        frac = 0.0;
    }
    let (q3600, rem3600) = (&whole / 3600u32, &whole % 3600u32);
    let minutes = &rem3600 / 60u32;
    let seconds = &rem3600 % 60u32;
    let base = format!("{q3600:02}:{minutes:02}:{seconds:02}");
    if frac >= 0.001 {
        let formatted = format!("{frac:.3}");
        let tail = formatted.strip_prefix('0').unwrap_or(&formatted);
        let trimmed = tail.trim_end_matches('0');
        return Ok(format!("{base}{trimmed}"));
    }
    Ok(base)
}

/// Port of `normalize_timestamp` (`app/core/timestamp_engine.py:202`).
pub fn normalize_timestamp(
    ts: Value,
    allow_dot: Option<bool>,
    allow_numeric: Option<bool>,
) -> Result<Option<String>, String> {
    match parse_timestamp_to_seconds(ts, allow_dot, allow_numeric, Some(30.0))? {
        Some(sec) => format_seconds(sec).map(Some),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_formats() {
        assert_eq!(
            normalize_timestamp(json!("01:02.5"), Some(false), Some(false)).expect("ok"),
            Some("00:01:02.5".to_string())
        );
        assert_eq!(
            parse_timestamp_to_seconds(json!(true), Some(false), Some(true), Some(30.0))
                .expect("ok"),
            None
        );
    }
}
