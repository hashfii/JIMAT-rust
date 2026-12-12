//! Pembaca dokumen multi-format murni Rust (15+ format):
//! DOCX, ODT, ODS, XLSX/XLSM/XLS, CSV/TSV, PDF, RTF, HTML/HTM, XML, DOC legacy, dan plain text.

use crate::gated_ports::decode_plain_bytes;
use calamine::{Data, Reader, open_workbook_auto};
use quick_xml::Reader as XmlReader;
use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use regex::Regex;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::LazyLock;
use zip::ZipArchive;

const MAX_DOC_BYTES: u64 = 32 * 1024 * 1024; // 32 MB

#[derive(Debug, Clone)]
pub struct DocumentReadResult {
    pub text: String,
    pub format: String,
    pub warnings: Vec<String>,
}

fn read_zip_xml_bounded<R: Read>(mut entry: R, label: &str) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut limited = entry.by_ref().take(MAX_DOC_BYTES + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| format!("Gagal membaca {label}: {e}"))?;
    if (buf.len() as u64) > MAX_DOC_BYTES {
        return Err(format!(
            "Ukuran XML dokumen ({label}) melebihi batas aman 32 MB."
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("Encoding XML {label} bukan UTF-8 valid: {e}"))
}

fn read_file_bounded(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("Gagal membaca metadata {label} {}: {e}", path.display()))?;
    if meta.len() > MAX_DOC_BYTES {
        return Err(format!(
            "Ukuran file {label} ({:.1} MB) melebihi batas aman 32 MB.",
            meta.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    fs::read(path).map_err(|e| format!("Gagal membaca {label} {}: {e}", path.display()))
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn decode_xml_entity(ref_bytes: &quick_xml::events::BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = ref_bytes.resolve_char_ref() {
        return ch.to_string();
    }
    let name: &str = ref_bytes.as_ref();
    if let Some(resolved) = resolve_predefined_entity(name) {
        return resolved.to_string();
    }
    format!("&{name};")
}

pub fn read_docx_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Gagal membuka DOCX {}: {e}", path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| format!("File DOCX tidak valid ({}): {e}", path.display()))?;

    let xml_str = {
        let doc_xml = archive
            .by_name("word/document.xml")
            .map_err(|e| format!("word/document.xml tidak ditemukan: {e}"))?;
        read_zip_xml_bounded(doc_xml, "word/document.xml")?
    };

    let mut reader = XmlReader::from_str(&xml_str);
    reader.config_mut().trim_text(false);

    let mut lines: Vec<String> = Vec::new();
    let mut current_para = String::new();
    let mut table_row_depth = 0usize;
    let mut row_cells: Vec<String> = Vec::new();
    let mut cell_depth = 0usize;
    let mut cell_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let name = local_name(e.name().as_ref()).to_string();
                match name.as_str() {
                    "tr" => {
                        table_row_depth += 1;
                        if table_row_depth == 1 {
                            row_cells.clear();
                        }
                    }
                    "tc" => {
                        cell_depth += 1;
                        if cell_depth == 1 {
                            cell_buf.clear();
                        }
                    }
                    "tab" => {
                        if cell_depth > 0 {
                            cell_buf.push('\t');
                        } else {
                            current_para.push('\t');
                        }
                    }
                    "br" | "cr" => {
                        if cell_depth > 0 {
                            cell_buf.push('\n');
                        } else {
                            current_para.push('\n');
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let name = local_name(e.name().as_ref()).to_string();
                match name.as_str() {
                    "p" => {
                        if cell_depth > 0 {
                            if !cell_buf.ends_with(' ') && !cell_buf.is_empty() && !cell_buf.ends_with('\n') {
                                cell_buf.push(' ');
                            }
                        } else {
                            let trimmed = current_para.trim_end().to_string();
                            lines.push(trimmed);
                            current_para.clear();
                        }
                    }
                    "tc" => {
                        if cell_depth == 1 && table_row_depth > 0 {
                            row_cells.push(cell_buf.trim().to_string());
                            cell_buf.clear();
                        }
                        cell_depth = cell_depth.saturating_sub(1);
                    }
                    "tr" => {
                        if table_row_depth == 1 && !row_cells.is_empty() {
                            let joined = row_cells.join(" | ").trim().to_string();
                            if !joined.is_empty() {
                                lines.push(joined);
                            }
                            row_cells.clear();
                        }
                        table_row_depth = table_row_depth.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                let t = e.xml_content(XmlVersion::Implicit1_0);
                if cell_depth > 0 {
                    cell_buf.push_str(&t);
                } else {
                    current_para.push_str(&t);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                let s = decode_xml_entity(&e);
                if cell_depth > 0 {
                    cell_buf.push_str(&s);
                } else {
                    current_para.push_str(&s);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML DOCX rusak: {e}")),
            _ => {}
        }
    }

    if !current_para.trim().is_empty() {
        lines.push(current_para.trim_end().to_string());
    }
    Ok(lines.join("\n"))
}

pub fn read_odt_ods_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Gagal membuka ODT/ODS {}: {e}", path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| format!("File ODT/ODS tidak valid: {e}"))?;

    let xml_str = {
        let content_xml = archive
            .by_name("content.xml")
            .map_err(|e| format!("content.xml tidak ditemukan: {e}"))?;
        read_zip_xml_bounded(content_xml, "content.xml")?
    };

    let mut reader = XmlReader::from_str(&xml_str);
    reader.config_mut().trim_text(false);

    let mut lines: Vec<String> = Vec::new();
    let mut para = String::new();
    let mut row_depth = 0usize;
    let mut cells: Vec<String> = Vec::new();
    let mut cell_depth = 0usize;
    let mut cell = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let name = local_name(e.name().as_ref()).to_string();
                match name.as_str() {
                    "table-row" => {
                        row_depth += 1;
                        if row_depth == 1 {
                            cells.clear();
                        }
                    }
                    "table-cell" => {
                        cell_depth += 1;
                        if cell_depth == 1 {
                            cell.clear();
                        }
                    }
                    "tab" => {
                        if cell_depth > 0 {
                            cell.push('\t');
                        } else {
                            para.push('\t');
                        }
                    }
                    "line-break" => {
                        if cell_depth > 0 {
                            cell.push('\n');
                        } else {
                            para.push('\n');
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = local_name(e.name().as_ref()).to_string();
                match name.as_str() {
                    "tab" => {
                        if cell_depth > 0 {
                            cell.push('\t');
                        } else {
                            para.push('\t');
                        }
                    }
                    "line-break" => {
                        if cell_depth > 0 {
                            cell.push('\n');
                        } else {
                            para.push('\n');
                        }
                    }
                    "s" => {
                        let count = e
                            .attributes()
                            .flatten()
                            .find(|a| local_name(a.key.as_ref()) == "c")
                            .and_then(|a| a.value.as_ref().parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(32);
                        for _ in 0..count {
                            if cell_depth > 0 {
                                cell.push(' ');
                            } else {
                                para.push(' ');
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::End(ref e)) => {
                let name = local_name(e.name().as_ref()).to_string();
                match name.as_str() {
                    "p" | "h" => {
                        if cell_depth > 0 {
                            if !cell.is_empty() && !cell.ends_with(' ') {
                                cell.push(' ');
                            }
                        } else {
                            lines.push(para.trim_end().to_string());
                            para.clear();
                        }
                    }
                    "table-cell" => {
                        if cell_depth == 1 && row_depth > 0 {
                            cells.push(cell.trim().to_string());
                            cell.clear();
                        }
                        cell_depth = cell_depth.saturating_sub(1);
                    }
                    "table-row" => {
                        if row_depth == 1 && !cells.is_empty() {
                            let joined = cells.join(" | ").trim().to_string();
                            if !joined.is_empty() {
                                lines.push(joined);
                            }
                            cells.clear();
                        }
                        row_depth = row_depth.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                let t = e.xml_content(XmlVersion::Implicit1_0);
                if cell_depth > 0 {
                    cell.push_str(&t);
                } else {
                    para.push_str(&t);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                let s = decode_xml_entity(&e);
                if cell_depth > 0 {
                    cell.push_str(&s);
                } else {
                    para.push_str(&s);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XML ODT/ODS rusak: {e}")),
            _ => {}
        }
    }
    if !para.trim().is_empty() {
        lines.push(para.trim_end().to_string());
    }
    Ok(lines.join("\n"))
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Float(f) => {
            if (f.fract()).abs() < 1e-9 {
                format!("{:.0}", f)
            } else {
                format!("{f}")
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => format!("{dt}"),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Error(e) => format!("{e:?}"),
    }
}

pub fn read_xlsx_text(path: &Path) -> Result<String, String> {
    let mut workbook = open_workbook_auto(path)
        .map_err(|e| format!("Gagal membuka spreadsheet {}: {e}", path.display()))?;
    let sheet_names = workbook.sheet_names();
    let mut lines = Vec::new();
    for sheet in sheet_names {
        if let Ok(range) = workbook.worksheet_range(&sheet) {
            for row in range.rows() {
                let vals: Vec<String> = row
                    .iter()
                    .map(cell_to_string)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !vals.is_empty() {
                    lines.push(vals.join(" | "));
                }
            }
        }
    }
    Ok(lines.join("\n"))
}

pub fn read_csv_tsv_text(path: &Path, is_tsv: bool) -> Result<String, String> {
    let bytes = read_file_bounded(path, "CSV/TSV")?;
    let text = decode_plain_bytes(&bytes)?;
    let delim = if is_tsv {
        b'\t'
    } else {
        let first_line = text.lines().next().unwrap_or("");
        let commas = first_line.matches(',').count();
        let semis = first_line.matches(';').count();
        let tabs = first_line.matches('\t').count();
        if tabs > commas && tabs >= semis {
            b'\t'
        } else if semis > commas {
            b';'
        } else {
            b','
        }
    };

    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delim)
        .from_reader(text.as_bytes());

    let mut lines = Vec::new();
    for rec in rdr.records().flatten() {
        let vals: Vec<String> = rec
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        if !vals.is_empty() {
            lines.push(vals.join(" | "));
        }
    }
    Ok(lines.join("\n"))
}

pub fn read_rtf_text(path: &Path) -> Result<String, String> {
    let bytes = read_file_bounded(path, "RTF")?;
    let raw = String::from_utf8_lossy(&bytes);
    let mut out = String::with_capacity(raw.len() / 2);
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut skip_group_depth: Option<i32> = None;

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '{' => {
                depth += 1;
                i += 1;
            }
            '}' => {
                if skip_group_depth == Some(depth) {
                    skip_group_depth = None;
                }
                depth -= 1;
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                let next = chars[i];
                if next == '\\' || next == '{' || next == '}' {
                    if skip_group_depth.is_none() {
                        out.push(next);
                    }
                    i += 1;
                } else if next == '\'' && i + 2 < chars.len() {
                    let hex: String = chars[i + 1..i + 3].iter().collect();
                    if let Ok(byte) = u8::from_str_radix(&hex, 16)
                        && skip_group_depth.is_none()
                    {
                        out.push(byte as char);
                    }
                    i += 3;
                } else if next == '*' {
                    skip_group_depth = Some(depth);
                    i += 1;
                } else {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word: String = chars[start..i].iter().collect();
                    let mut num_str = String::new();
                    if i < chars.len() && (chars[i] == '-' || chars[i].is_ascii_digit()) {
                        if chars[i] == '-' {
                            num_str.push('-');
                            i += 1;
                        }
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            num_str.push(chars[i]);
                            i += 1;
                        }
                    }
                    if i < chars.len() && chars[i] == ' ' {
                        i += 1;
                    }
                    if matches!(
                        word.as_str(),
                        "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "object"
                    ) {
                        skip_group_depth = Some(depth);
                    } else if skip_group_depth.is_none() {
                        match word.as_str() {
                            "par" | "line" => out.push('\n'),
                            "tab" => out.push('\t'),
                            "emdash" => out.push('—'),
                            "endash" => out.push('–'),
                            "u" => {
                                if let Ok(code) = num_str.parse::<i32>() {
                                    let u = if code < 0 {
                                        (65536 + code) as u32
                                    } else {
                                        code as u32
                                    };
                                    if let Some(c) = char::from_u32(u) {
                                        out.push(c);
                                    }
                                    // Skip fallback char
                                    if i < chars.len() && !matches!(chars[i], '\\' | '{' | '}') {
                                        i += 1;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            '\r' | '\n' => i += 1,
            _ => {
                if skip_group_depth.is_none() {
                    out.push(ch);
                }
                i += 1;
            }
        }
    }
    Ok(out)
}

static HTML_STYLE_SCRIPT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<script[^>]*>.*?</script>|<style[^>]*>.*?</style>|<head[^>]*>.*?</head>")
        .expect("valid regex")
});
static HTML_BLOCK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)</?(p|div|br|li|tr|h[1-6]|blockquote|section|article)[^>]*>")
        .expect("valid regex")
});
static HTML_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]+>").expect("valid"));

pub fn read_html_text(path: &Path) -> Result<String, String> {
    let bytes = read_file_bounded(path, "HTML")?;
    let raw = decode_plain_bytes(&bytes)?;
    let stripped = HTML_STYLE_SCRIPT_RE.replace_all(&raw, "");
    let with_breaks = HTML_BLOCK_RE.replace_all(&stripped, "\n");
    let no_tags = HTML_TAG_RE.replace_all(&with_breaks, " ");
    let decoded = no_tags
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    let lines: Vec<&str> = decoded
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    Ok(lines.join("\n"))
}

pub fn read_xml_text(path: &Path) -> Result<String, String> {
    let bytes = read_file_bounded(path, "XML")?;
    let raw = decode_plain_bytes(&bytes)?;
    let mut reader = XmlReader::from_str(&raw);
    let mut out = Vec::new();
    let mut buf = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::End(_)) => {
                let t = buf.trim().to_string();
                if !t.is_empty() {
                    out.push(t);
                }
                buf.clear();
            }
            Ok(Event::Text(e)) => {
                buf.push_str(&e.xml_content(XmlVersion::Implicit1_0));
            }
            Ok(Event::GeneralRef(e)) => {
                buf.push_str(&decode_xml_entity(&e));
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    Ok(out.join("\n"))
}

pub fn read_pdf_text(path: &Path) -> Result<(String, Vec<String>), String> {
    let doc = lopdf::Document::load(path)
        .map_err(|e| format!("Gagal membaca PDF {}: {e}", path.display()))?;
    let pages = doc.get_pages();
    let mut warnings = Vec::new();
    if pages.is_empty() {
        return Err("PDF tidak memiliki halaman yang dapat dibaca.".to_string());
    }
    let mut page_texts = Vec::new();
    let mut empty_pages = 0usize;
    for page_num in pages.keys() {
        match doc.extract_text(&[*page_num]) {
            Ok(text) if !text.trim().is_empty() => page_texts.push(text.trim().to_string()),
            Ok(_) => empty_pages += 1,
            Err(e) => {
                empty_pages += 1;
                warnings.push(format!("Halaman {page_num} gagal diekstrak: {e}"));
            }
        }
    }
    if empty_pages > 0 && page_texts.is_empty() {
        warnings.push(
            "PDF tidak mengandung teks terseleksi (kemungkinan hasil scan gambar).".to_string(),
        );
    }
    Ok((page_texts.join("\n"), warnings))
}

pub fn read_doc_legacy_text(path: &Path) -> Result<(String, Vec<String>), String> {
    let bytes = read_file_bounded(path, "DOC")?;
    let mut runs: Vec<String> = Vec::new();
    // Cari run UTF-16LE yang umum pada dokumen Word biner (.doc)
    let mut i = 0usize;
    let mut cur = String::new();
    while i + 1 < bytes.len() {
        let code = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if (0x20..=0x7E).contains(&code)
            || (0x00A0..=0x024F).contains(&code)
            || code == 0x0A
            || code == 0x0D
        {
            if let Some(ch) = char::from_u32(code as u32) {
                cur.push(ch);
            }
            i += 2;
        } else {
            if cur.trim().len() >= 12 {
                runs.push(cur.trim().to_string());
            }
            cur.clear();
            i += 2;
        }
    }
    if cur.trim().len() >= 12 {
        runs.push(cur.trim().to_string());
    }

    let warnings = vec![
        "Format .doc lama dibaca via ekstraksi biner; untuk hasil terbaik simpan ulang sebagai .docx."
            .to_string(),
    ];
    Ok((runs.join("\n"), warnings))
}

pub fn read_document(path: &Path) -> Result<DocumentReadResult, String> {
    if !path.is_file() {
        return Err(format!("File tidak ditemukan: {}", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut warnings = Vec::new();
    let (text, format) = match ext.as_str() {
        "docx" => (read_docx_text(path)?, "DOCX".to_string()),
        "odt" => (read_odt_ods_text(path)?, "ODT".to_string()),
        "ods" => match read_xlsx_text(path) {
            Ok(t) if !t.trim().is_empty() => (t, "ODS".to_string()),
            _ => (read_odt_ods_text(path)?, "ODS".to_string()),
        },
        "xlsx" | "xlsm" | "xls" => (read_xlsx_text(path)?, ext.to_ascii_uppercase()),
        "csv" => (read_csv_tsv_text(path, false)?, "CSV".to_string()),
        "tsv" => (read_csv_tsv_text(path, true)?, "TSV".to_string()),
        "rtf" => (read_rtf_text(path)?, "RTF".to_string()),
        "html" | "htm" => (read_html_text(path)?, "HTML".to_string()),
        "xml" => (read_xml_text(path)?, "XML".to_string()),
        "pdf" => {
            let (t, w) = read_pdf_text(path)?;
            warnings.extend(w);
            (t, "PDF".to_string())
        }
        "doc" => {
            let (t, w) = read_doc_legacy_text(path)?;
            warnings.extend(w);
            (t, "DOC".to_string())
        }
        _ => {
            let bytes = read_file_bounded(path, "teks")?;
            (decode_plain_bytes(&bytes)?, "TEXT".to_string())
        }
    };

    Ok(DocumentReadResult {
        text,
        format,
        warnings,
    })
}
