//! The Rust port of `app/core/document_reader.py`.

#![forbid(unsafe_code)]

const CP1252_HIGH: [Option<char>; 32] = [
    Some('\u{20AC}'),
    None,
    Some('\u{201A}'),
    Some('\u{0192}'),
    Some('\u{201E}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02C6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017D}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02DC}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203A}'),
    Some('\u{0153}'),
    None,
    Some('\u{017E}'),
    Some('\u{0178}'),
];

fn try_decode_utf16(raw: &[u8]) -> Option<String> {
    let (le, body) = if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        (true, rest)
    } else {
        (false, raw.strip_prefix(&[0xFE, 0xFF])?)
    };
    let (pairs, rem) = body.as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|&pair| {
        if le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .ok()
}

fn try_decode_cp1252(raw: &[u8]) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    for &b in raw {
        if (0x80..=0x9F).contains(&b) {
            out.push(CP1252_HIGH[(b - 0x80) as usize]?);
        } else {
            out.push(char::from(b));
        }
    }
    Some(out)
}

/// Port of `read_plain_bytes` (`app/core/document_reader.py:50`).
pub fn read_plain_bytes(raw_bytes: Vec<u8>) -> Result<String, String> {
    if raw_bytes.is_empty() {
        return Ok(String::new());
    }
    if let Some(s) = try_decode_utf16(&raw_bytes) {
        return Ok(s);
    }
    if let Some(rest) = raw_bytes.strip_prefix(&[0xEF, 0xBB, 0xBF])
        && let Ok(s) = std::str::from_utf8(rest)
    {
        return Ok(s.to_string());
    }
    if let Ok(s) = std::str::from_utf8(&raw_bytes) {
        return Ok(s.to_string());
    }
    if let Some(s) = try_decode_cp1252(&raw_bytes) {
        return Ok(s);
    }
    Ok(raw_bytes.iter().map(|&b| char::from(b)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_boms_and_fallbacks() {
        assert_eq!(
            read_plain_bytes(b"\xef\xbb\xbfhi".to_vec()).expect("ok"),
            "hi"
        );
        assert_eq!(
            read_plain_bytes(b"\xff\xfeh\x00".to_vec()).expect("ok"),
            "h"
        );
        assert_eq!(read_plain_bytes(vec![0x81]).expect("ok"), "\u{0081}");
    }
}
