//! The Rust port of `app/core/text_normalizer.py`.

#![forbid(unsafe_code)]

use fancy_regex::{Captures, Regex};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

const ONES: [&str; 10] = [
    "", "satu", "dua", "tiga", "empat", "lima", "enam", "tujuh", "delapan", "sembilan",
];
const DIGIT_WORDS: [&str; 10] = [
    "nol", "satu", "dua", "tiga", "empat", "lima", "enam", "tujuh", "delapan", "sembilan",
];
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

const WB_L: &str = r"(?<![\p{L}\p{N}_])";
const WB_R: &str = r"(?![\p{L}\p{N}_])";

static PAUSE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"(?i)\[PAUSE\s*:\s*(\d+(?:\.\d+)?)\s*\]"));
static RP_SCALE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}(?:Rp|IDR)\.?\s*(\d+(?:[.,]\d+)?)\s+(ribu|juta|miliar|milyar|triliun){WB_R}"
    ))
});
static RP_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}(?:Rp|IDR)\.?\s*(\d{{1,3}}(?:\.\d{{3}})+|\d+)(?:,(\d{{1,2}}))?(?:\s*,-)?{WB_R}"
    ))
});
static USD_SCALE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}(?:US)?\$\s*(\d+(?:[.,]\d+)?)\s+(ribu|juta|miliar|milyar|triliun){WB_R}"
    ))
});
static USD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}(?:US)?\$\s*(\d{{1,3}}(?:,\d{{3}})+|\d+)(?:\.(\d{{1,2}}))?{WB_R}"
    ))
});
static PERCENT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"{WB_L}(\d{{1,3}}(?:\.\d{{3}})+|\d+)(?:([.,])(\d+))?\s*%"
    ))
});
static THOUSAND_DOT_DEC_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"{WB_L}(\d{{1,3}}(?:\.\d{{3}})+)(?:,(\d+))?{WB_R}"
    ))
});
static DECIMAL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(&format!(r"{WB_L}(\d+)[.,](\d+){WB_R}")));
static INTEGER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(&format!(r"{WB_L}(\d+){WB_R}")));
static MULTI_SPACE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r" {2,}"));

static ABBREVIATIONS: LazyLock<Vec<(Option<Regex>, &'static str)>> = LazyLock::new(|| {
    [
        (r"Prof\.", "profesor"),
        (r"Mrs\.", "misis"),
        (r"Mr\.", "mister"),
        (r"Ms\.", "mis"),
        (r"Dr\.", "dokter"),
        (r"vs\.?", "versus"),
        (r"yg", "yang"),
        (r"tdk", "tidak"),
        (r"gk", "tidak"),
        (r"dgn", "dengan"),
        (r"utk", "untuk"),
        (r"krn", "karena"),
        (r"sdh", "sudah"),
        (r"blm", "belum"),
        (r"dlm", "dalam"),
        (r"trs", "terus"),
    ]
    .into_iter()
    .map(|(p, r)| (compile(&format!(r"(?i){WB_L}{p}{WB_R}")), r))
    .collect()
});

fn is_py_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001c}'..='\u{001f}')
}

fn trim_py(s: &str) -> &str {
    s.trim_matches(is_py_whitespace)
}

fn unicode_digit(ch: char) -> Option<u8> {
    let cp = ch as u32;
    let idx = ND_BASES.partition_point(|&b| b <= cp);
    idx.checked_sub(1)
        .filter(|&i| cp - ND_BASES[i] < 10)
        .map(|i| (cp - ND_BASES[i]) as u8)
}

fn sub_with(re: &Option<Regex>, text: &str, f: impl FnMut(&Captures<'_, str>) -> String) -> String {
    match re {
        Some(r) => r.replace_all(text, f).into_owned(),
        None => text.to_string(),
    }
}

fn int_to_indonesian_words(n: u64) -> String {
    if n == 0 {
        return "nol".to_string();
    }
    if n < 10 {
        return ONES[n as usize].to_string();
    }
    if n == 10 {
        return "sepuluh".to_string();
    }
    if n == 11 {
        return "sebelas".to_string();
    }
    if n < 20 {
        return format!("{} belas", ONES[(n - 10) as usize]);
    }
    if n < 100 {
        let (tens, rem) = (n / 10, n % 10);
        let base = format!("{} puluh", ONES[tens as usize]);
        return if rem != 0 {
            format!("{base} {}", int_to_indonesian_words(rem))
        } else {
            base
        };
    }
    if n < 200 {
        let rem = n - 100;
        return if rem != 0 {
            format!("seratus {}", int_to_indonesian_words(rem))
        } else {
            "seratus".to_string()
        };
    }
    if n < 1000 {
        let (hundreds, rem) = (n / 100, n % 100);
        let base = format!("{} ratus", ONES[hundreds as usize]);
        return if rem != 0 {
            format!("{base} {}", int_to_indonesian_words(rem))
        } else {
            base
        };
    }
    if n < 2000 {
        let rem = n - 1000;
        return if rem != 0 {
            format!("seribu {}", int_to_indonesian_words(rem))
        } else {
            "seribu".to_string()
        };
    }
    if n < 1_000_000 {
        let (q, rem) = (n / 1_000, n % 1_000);
        let base = format!("{} ribu", int_to_indonesian_words(q));
        return if rem != 0 {
            format!("{base} {}", int_to_indonesian_words(rem))
        } else {
            base
        };
    }
    if n < 1_000_000_000 {
        let (q, rem) = (n / 1_000_000, n % 1_000_000);
        let base = format!("{} juta", int_to_indonesian_words(q));
        return if rem != 0 {
            format!("{base} {}", int_to_indonesian_words(rem))
        } else {
            base
        };
    }
    let (q, rem) = (n / 1_000_000_000, n % 1_000_000_000);
    let base = format!("{} miliar", int_to_indonesian_words(q));
    if rem != 0 {
        format!("{base} {}", int_to_indonesian_words(rem))
    } else {
        base
    }
}

fn digits_to_indonesian_words(raw_digits: &str) -> String {
    let ascii: String = raw_digits
        .chars()
        .filter_map(|c| unicode_digit(c).map(|d| char::from(b'0' + d)))
        .collect();
    let trimmed = ascii.trim_start_matches('0');
    if trimmed.is_empty() {
        return "nol".to_string();
    }
    if trimmed.len() <= 12
        && let Ok(n) = trimmed.parse::<u64>()
    {
        return int_to_indonesian_words(n);
    }
    trimmed
        .bytes()
        .map(|b| DIGIT_WORDS[(b - b'0') as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

fn fraction_to_words(frac: &str) -> String {
    frac.chars()
        .filter_map(|c| unicode_digit(c).map(|d| DIGIT_WORDS[d as usize]))
        .collect::<Vec<_>>()
        .join(" ")
}

fn number_token_to_words(token: &str) -> String {
    if let Some((whole_str, frac_str)) = token.split_once(',') {
        let whole: String = whole_str.chars().filter(|&c| c != '.').collect();
        let w = if whole.is_empty() { "0" } else { &whole };
        return format!(
            "{} koma {}",
            digits_to_indonesian_words(w),
            fraction_to_words(frac_str)
        );
    }
    if token.contains('.') {
        let is_thousands = token.split('.').enumerate().all(|(i, p)| {
            !p.is_empty()
                && p.chars().all(|c| unicode_digit(c).is_some())
                && if i == 0 { p.len() <= 3 } else { p.len() == 3 }
        });
        if is_thousands && token.split('.').count() >= 2 {
            let joined: String = token.chars().filter(|&c| c != '.').collect();
            return digits_to_indonesian_words(&joined);
        }
        if let Some((whole_str, frac_str)) = token.split_once('.') {
            return format!(
                "{} koma {}",
                digits_to_indonesian_words(whole_str),
                fraction_to_words(frac_str)
            );
        }
    }
    digits_to_indonesian_words(token)
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => {
            if o.len() == 1 && o.contains_key("$undefined") {
                return false;
            }
            if let Some(Value::Array(items)) = o.get("$dict").filter(|_| o.len() == 1) {
                return !items.is_empty();
            }
            !o.is_empty()
        }
    }
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if !s.contains('\'') || s.contains('"') {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
            } else {
                format!("\"{}\"", s.replace('\\', "\\\\"))
            }
        }
        Value::Array(items) => {
            let inner = items.iter().map(py_repr).collect::<Vec<_>>().join(", ");
            format!("[{inner}]")
        }
        Value::Object(o) => {
            let inner = o
                .iter()
                .map(|(k, val)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
    }
}

fn py_val_to_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                String::new()
            }
        }
        Value::Number(n) => {
            if n.as_f64() == Some(0.0) {
                String::new()
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

fn extract_glossary(glossary: Option<&Value>) -> Result<HashMap<String, String>, String> {
    let Some(val) = glossary else {
        return Ok(HashMap::new());
    };
    if !is_truthy(val) {
        return Ok(HashMap::new());
    }
    let mut cleaned = HashMap::new();
    match val {
        Value::Object(o) if o.len() == 1 && o.contains_key("$dict") => {
            if let Some(Value::Array(pairs)) = o.get("$dict") {
                for pair in pairs {
                    if let Some(arr) = pair.as_array()
                        && arr.len() == 2
                    {
                        let ks_raw = py_val_to_str(&arr[0]);
                        let vs_raw = py_val_to_str(&arr[1]);
                        let ks = trim_py(&ks_raw);
                        let vs = trim_py(&vs_raw);
                        if !ks.is_empty() && !vs.is_empty() {
                            cleaned.insert(ks.to_lowercase(), vs.to_string());
                        }
                    }
                }
            }
        }
        Value::Object(o) => {
            let map = if o.len() == 1
                && let Some(Value::Object(inner)) = o.get("$object")
            {
                inner
            } else {
                o
            };
            for (k, v) in map {
                let ks = trim_py(k);
                let vs_raw = py_val_to_str(v);
                let vs = trim_py(&vs_raw);
                if !ks.is_empty() && !vs.is_empty() {
                    cleaned.insert(ks.to_lowercase(), vs.to_string());
                }
            }
        }
        _ => return Err("AttributeError: object has no attribute 'items'".to_string()),
    }
    Ok(cleaned)
}

fn apply_glossary_map(text: &str, cleaned: &HashMap<String, String>) -> String {
    if text.is_empty() || cleaned.is_empty() {
        return text.to_string();
    }
    let mut keys: Vec<&String> = cleaned.keys().collect();
    keys.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    let pat = keys
        .into_iter()
        .map(|k| format!(r"{WB_L}{}{WB_R}", regex::escape(k)))
        .collect::<Vec<_>>()
        .join("|");
    let Ok(re) = Regex::new(&format!("(?i){pat}")) else {
        return text.to_string();
    };
    re.replace_all(text, |caps: &Captures<'_, str>| {
        let m = caps.get(0).map_or("", |m| m.as_str());
        cleaned
            .get(&m.to_lowercase())
            .cloned()
            .unwrap_or_else(|| m.to_string())
    })
    .into_owned()
}

/// Port of `apply_glossary` (`app/core/text_normalizer.py:141`).
pub fn apply_glossary(text: String, glossary: Option<Value>) -> Result<String, String> {
    if text.is_empty() {
        return Ok(text);
    }
    let cleaned = extract_glossary(glossary.as_ref())?;
    Ok(apply_glossary_map(&text, &cleaned))
}

fn integer_token_to_words(tok: &str) -> String {
    if tok.chars().count() >= 2 && tok.starts_with('0') {
        return fraction_to_words(tok);
    }
    digits_to_indonesian_words(tok)
}

fn cap_str<'a>(caps: &'a Captures<'_, str>, idx: usize) -> &'a str {
    caps.get(idx).map_or("", |m| m.as_str())
}

fn normalize_speech_segment(text: &str, glossary: &HashMap<String, String>) -> String {
    let mut out = apply_glossary_map(text, glossary);
    out = sub_with(&RP_SCALE_RE, &out, |c| {
        format!(
            "{} {} rupiah",
            number_token_to_words(cap_str(c, 1)),
            cap_str(c, 2).to_lowercase()
        )
    });
    out = sub_with(&RP_RE, &out, |c| {
        let whole_raw: String = cap_str(c, 1).chars().filter(|&ch| ch != '.').collect();
        let mut words = digits_to_indonesian_words(&whole_raw);
        let frac = cap_str(c, 2);
        if !frac.is_empty() && frac.chars().any(|ch| unicode_digit(ch) != Some(0)) {
            words = format!("{words} koma {}", fraction_to_words(frac));
        }
        format!("{words} rupiah")
    });
    out = sub_with(&USD_SCALE_RE, &out, |c| {
        format!(
            "{} {} dolar",
            number_token_to_words(cap_str(c, 1)),
            cap_str(c, 2).to_lowercase()
        )
    });
    out = sub_with(&USD_RE, &out, |c| {
        let whole_raw: String = cap_str(c, 1).chars().filter(|&ch| ch != ',').collect();
        let mut words = digits_to_indonesian_words(&whole_raw);
        let frac = cap_str(c, 2);
        if !frac.is_empty() && frac.chars().any(|ch| unicode_digit(ch) != Some(0)) {
            words = format!("{words} koma {}", fraction_to_words(frac));
        }
        format!("{words} dolar")
    });
    out = sub_with(&PERCENT_RE, &out, |c| {
        let whole_raw: String = cap_str(c, 1).chars().filter(|&ch| ch != '.').collect();
        let mut words = digits_to_indonesian_words(&whole_raw);
        let sep = cap_str(c, 2);
        let frac = cap_str(c, 3);
        if !sep.is_empty() && !frac.is_empty() {
            words = format!("{words} koma {}", fraction_to_words(frac));
        }
        format!("{words} persen")
    });
    for (pat, rep) in ABBREVIATIONS.iter() {
        out = sub_with(pat, &out, |_| (*rep).to_string());
    }
    out = sub_with(&THOUSAND_DOT_DEC_RE, &out, |c| {
        let whole_raw: String = cap_str(c, 1).chars().filter(|&ch| ch != '.').collect();
        let words = digits_to_indonesian_words(&whole_raw);
        let frac = cap_str(c, 2);
        if !frac.is_empty() {
            format!("{words} koma {}", fraction_to_words(frac))
        } else {
            words
        }
    });
    out = sub_with(&DECIMAL_RE, &out, |c| {
        format!(
            "{} koma {}",
            digits_to_indonesian_words(cap_str(c, 1)),
            fraction_to_words(cap_str(c, 2))
        )
    });
    out = sub_with(&INTEGER_RE, &out, |c| integer_token_to_words(cap_str(c, 1)));
    sub_with(&MULTI_SPACE_RE, &out, |_| " ".to_string())
}

/// Port of `normalize_indonesian_tts` (`app/core/text_normalizer.py:225`).
pub fn normalize_indonesian_tts(text: String, glossary: Option<Value>) -> Result<String, String> {
    if trim_py(&text).is_empty() {
        return Ok(String::new());
    }
    let cleaned = extract_glossary(glossary.as_ref())?;
    let mut parts: Vec<String> = Vec::new();
    let mut pos = 0usize;
    if let Some(pause_re) = &*PAUSE_RE {
        for m in pause_re.find_iter(&text).flatten() {
            if m.start() > pos {
                let seg = &text[pos..m.start()];
                let trimmed = trim_py(seg);
                if !trimmed.is_empty() {
                    let lead = if seg.chars().next().is_some_and(is_py_whitespace) {
                        " "
                    } else {
                        ""
                    };
                    let trail = if seg.chars().next_back().is_some_and(is_py_whitespace) {
                        " "
                    } else {
                        ""
                    };
                    let norm = normalize_speech_segment(trimmed, &cleaned);
                    parts.push(format!("{lead}{norm}{trail}"));
                } else if !parts.is_empty() {
                    parts.push(" ".to_string());
                }
            }
            parts.push(m.as_str().to_string());
            pos = m.end();
        }
    }
    if pos < text.len() {
        let tail = &text[pos..];
        let trimmed = trim_py(tail);
        if !trimmed.is_empty() {
            let lead = if tail.chars().next().is_some_and(is_py_whitespace) {
                " "
            } else {
                ""
            };
            let trail = if tail.chars().next_back().is_some_and(is_py_whitespace) {
                " "
            } else {
                ""
            };
            let norm = normalize_speech_segment(trimmed, &cleaned);
            parts.push(format!("{lead}{norm}{trail}"));
        }
    }
    let joined = parts.concat();
    let collapsed = sub_with(&MULTI_SPACE_RE, &joined, |_| " ".to_string());
    Ok(trim_py(&collapsed).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_currency_and_glossary() {
        let out = normalize_indonesian_tts(
            "[PAUSE:1.0] Dr. Budi punya Rp 50.000".to_string(),
            Some(json!({"Budi": "Bu-di"})),
        )
        .expect("ok");
        assert!(out.contains("[PAUSE:1.0]"));
        assert!(out.contains("dokter Bu-di"));
        assert!(out.contains("lima puluh ribu rupiah"));
        assert_eq!(
            normalize_indonesian_tts("Agen 007 nomor 0812".to_string(), None).expect("ok"),
            "Agen nol nol tujuh nomor nol delapan satu dua"
        );
    }
}
