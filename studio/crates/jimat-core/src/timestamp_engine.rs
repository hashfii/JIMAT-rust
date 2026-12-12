//! Engine ekstraksi, validasi, auto-fix, dan ekspor timestamp naskah.

use crate::crash_guard::write_text_atomic;
use crate::gated_ports::{
    clean_narration_text, format_timestamp_sec, normalize_timestamp_str, parse_timestamp_sec,
};
use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

fn default_kind() -> String {
    "narration".to_string()
}
fn default_cut_mode() -> String {
    "310".to_string()
}
fn default_status() -> String {
    "active".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TimestampSegment {
    pub index: usize,
    pub part_number: usize,
    pub start: String,
    pub end: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub narration: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_cut_mode")]
    pub cut_mode: String,
    pub editor_note: String,
    #[serde(default = "default_status")]
    pub status: String,
    pub source_line: usize,
    pub raw_line: String,
}

impl Default for TimestampSegment {
    fn default() -> Self {
        Self {
            index: 1,
            part_number: 1,
            start: "00:00".to_string(),
            end: "00:00".to_string(),
            start_sec: 0.0,
            end_sec: 0.0,
            narration: String::new(),
            kind: default_kind(),
            cut_mode: default_cut_mode(),
            editor_note: String::new(),
            status: default_status(),
            source_line: 0,
            raw_line: String::new(),
        }
    }
}

impl TimestampSegment {
    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    pub fn is_visual_gap(&self) -> bool {
        self.kind == "visual_gap"
    }

    pub fn duration_seconds(&self) -> f64 {
        (self.end_sec - self.start_sec).max(0.0)
    }

    pub fn file_stem(&self) -> String {
        if self.kind == "visual_gap" {
            format!("Part_{:03}_VISUAL", self.part_number)
        } else {
            format!("Part_{:03}", self.part_number)
        }
    }

    pub fn label(&self) -> String {
        if self.kind == "visual_gap" {
            format!("Part {:03} (Visual/Dialog)", self.part_number)
        } else {
            format!("Part {:03}", self.part_number)
        }
    }

    pub fn estimated_vo_seconds(&self, speed: f64) -> f64 {
        if self.kind == "visual_gap" || self.narration.trim().is_empty() {
            return 0.0;
        }
        let spd = speed.clamp(0.5, 2.5);
        let chars = self.narration.trim().chars().count() as f64;
        (chars / 14.5 / spd).max(0.8)
    }

    pub fn estimated_clip_seconds(&self, take_sec: f64, skip_sec: f64) -> f64 {
        let dur = self.duration_seconds();
        if dur <= 0.0 {
            return 0.0;
        }
        if self.cut_mode != "310" {
            return dur;
        }
        let take = take_sec.max(0.2);
        let skip = skip_sec.max(0.0);
        let step = take + skip;
        if step <= 0.0 {
            return dur;
        }
        let mut cursor = 0.0;
        let mut total = 0.0;
        let mut guard = 0usize;
        while cursor < dur && guard < 10_000 {
            let chunk = (dur - cursor).min(take);
            total += chunk;
            cursor += step;
            guard += 1;
        }
        total
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: String, // "error" | "warning"
    pub code: String,
    pub segment_index: Option<usize>,
    pub part_number: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ValidationResult {
    pub ok: bool,
    pub issues: Vec<ValidationIssue>,
    pub errors: usize,
    pub warnings: usize,
    pub total_active: usize,
    pub total_narration: usize,
    pub total_visual_gaps: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub segments: Vec<TimestampSegment>,
    pub unmatched_lines: Vec<String>,
    pub warnings: Vec<String>,
    pub source_format: String,
}

static RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        (?:^|[\s\[\(\|\-:;])
        (?P<s1>(?:\d{1,2}:)?\d{1,2}[:.]\d{2}(?:[.,]\d{1,3})?)
        \s*(?:-|–|—|~|to|s\.?d\.?|sampai)\s*
        (?P<s2>(?:\d{1,2}:)?\d{1,2}[:.]\d{2}(?:[.,]\d{1,3})?)
        [\]\)\|\s:\-;]*
        ",
    )
    .expect("valid RANGE_RE")
});

static SINGLE_TS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?x)(?:^|[\s\[\(\|])(?P<ts>(?:\d{1,2}:)?\d{1,2}[:.]\d{2}(?:[.,]\d{1,3})?)[\]\)\|\s:\-;]*")
        .expect("valid SINGLE_TS_RE")
});

static VISUAL_MARKER_RE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(
        r"(?i)^\s*(?:\[?\s*(?:visual|dialog|dialogue|musik|music|sfx|tanpa\s*vo|no\s*vo|clip\s*only|scene\s*only|pause|jeda)\s*\]?|[-—–]{2,})\s*$",
    )
    .expect("valid VISUAL_MARKER_RE")
});

static PART_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:part|bagian|segmen|segment|scene|klip|clip)\s*#?\s*\d+\s*[:\-|.\)]*\s*")
        .expect("valid PART_PREFIX_RE")
});

static BRACKET_OR_COLON_TS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[?(?:(\d{1,2}):)?(\d{1,2}):(\d{2})\]?")
        .expect("valid BRACKET_OR_COLON_TS_RE")
});

static VISUAL_CUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:keluarin|keluarkan|keluar|visual|dialog|kalimat|tampilkan|munculkan|full|utuh)\b")
        .expect("valid VISUAL_CUE_RE")
});

fn clean_editor_note(raw_tail: &str) -> String {
    raw_tail
        .trim()
        .trim_start_matches(['-', '—', '–', ':', '|'])
        .trim()
        .to_string()
}

fn attach_visual_gaps(segments: Vec<TimestampSegment>, require_cue: bool) -> Vec<TimestampSegment> {
    let narrs: Vec<TimestampSegment> = segments
        .iter()
        .filter(|s| s.kind == "narration")
        .cloned()
        .collect();
    let mut out = Vec::with_capacity(segments.len() * 2);
    let mut narr_pos = 0usize;

    for seg in segments {
        let is_narr = seg.kind == "narration";
        out.push(seg.clone());
        if !is_narr {
            continue;
        }
        if narr_pos + 1 < narrs.len() {
            let nxt = &narrs[narr_pos + 1];
            let has_note = if require_cue {
                !seg.editor_note.trim().is_empty() && VISUAL_CUE_RE.is_match(&seg.editor_note)
            } else {
                !seg.editor_note.trim().is_empty()
            };
            if has_note && nxt.start_sec > seg.end_sec + 0.05 {
                out.push(TimestampSegment {
                    index: out.len() + 1,
                    part_number: seg.part_number,
                    start: seg.end.clone(),
                    end: nxt.start.clone(),
                    start_sec: seg.end_sec,
                    end_sec: nxt.start_sec,
                    narration: String::new(),
                    kind: "visual_gap".to_string(),
                    cut_mode: "full".to_string(),
                    editor_note: seg.editor_note.clone(),
                    status: "active".to_string(),
                    source_line: seg.source_line,
                    raw_line: format!("{} - {} {}", seg.end, nxt.start, seg.editor_note),
                });
            }
        }
        narr_pos += 1;
    }
    for (i, s) in out.iter_mut().enumerate() {
        s.index = i + 1;
    }
    out
}

fn looks_like_visual_gap(narration: &str) -> bool {
    let trimmed = narration.trim();
    if trimmed.is_empty() {
        return true;
    }
    VISUAL_MARKER_RE.is_match(trimmed).unwrap_or(false)
}

fn suggest_cut_mode(start_sec: f64, end_sec: f64, narration: &str, kind: &str) -> String {
    if kind == "visual_gap" {
        return "full".to_string();
    }
    let dur = (end_sec - start_sec).max(0.0);
    let est_vo = (narration.chars().count() as f64 / 14.5).max(1.0);
    if dur <= 8.0 || dur <= est_vo * 1.65 {
        "full".to_string()
    } else {
        "310".to_string()
    }
}

pub fn extract_from_script(
    raw_text: &str,
    fps: f64,
    allow_dot: bool,
    allow_numeric: bool,
) -> ExtractionResult {
    let mut result = ExtractionResult {
        source_format: "script".to_string(),
        ..Default::default()
    };

    // 1. Manifest JIMAT (`[PART_01]` / `[Part_001]` + `TIME:`)
    let upper = raw_text.to_ascii_uppercase();
    if upper.contains("[PART_") && upper.contains("TIME:") {
        let parsed = parse_manifest_txt(raw_text);
        if !parsed.is_empty() {
            result.segments = parsed;
            result.source_format = "MANIFEST".to_string();
            return result;
        }
    }

    // 2. Skrip Recap per paragraf `[START] narasi... [END] — note`
    let paragraphs: Vec<&str> = raw_text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let two_ts_paras = paragraphs
        .iter()
        .filter(|p| BRACKET_OR_COLON_TS_RE.find_iter(p).count() >= 2 && !RANGE_RE.is_match(p))
        .count();

    if two_ts_paras >= 1 {
        let mut base_segs = Vec::new();
        for (idx, para) in paragraphs.iter().enumerate() {
            let matches: Vec<_> = BRACKET_OR_COLON_TS_RE.find_iter(para).collect();
            if matches.is_empty() {
                if base_segs.is_empty() {
                    result.unmatched_lines.push((*para).to_string());
                }
                continue;
            }
            let part_num = base_segs.len() + 1;
            if matches.len() >= 2 {
                let first_m = matches[0];
                let last_m = matches[matches.len() - 1];
                let s_raw = first_m.as_str().trim_matches(['[', ']']);
                let e_raw = last_m.as_str().trim_matches(['[', ']']);
                let s_sec = parse_timestamp_sec(s_raw, false, false, fps).unwrap_or(0.0);
                let e_sec = parse_timestamp_sec(e_raw, false, false, fps).unwrap_or(s_sec + 3.0);
                let start = normalize_timestamp_str(s_raw, false, false)
                    .unwrap_or_else(|| format_timestamp_sec(s_sec));
                let end = normalize_timestamp_str(e_raw, false, false)
                    .unwrap_or_else(|| format_timestamp_sec(e_sec));
                let body = clean_narration_text(&para[first_m.end()..last_m.start()]);
                let note = clean_editor_note(&para[last_m.end()..]);
                let cut_mode = suggest_cut_mode(s_sec, e_sec, &body, "narration");
                base_segs.push(TimestampSegment {
                    index: part_num,
                    part_number: part_num,
                    start,
                    end,
                    start_sec: s_sec,
                    end_sec: e_sec,
                    narration: body,
                    kind: "narration".to_string(),
                    cut_mode,
                    editor_note: note,
                    status: "active".to_string(),
                    source_line: idx + 1,
                    raw_line: (*para).to_string(),
                });
            } else {
                let only_m = matches[0];
                let s_raw = only_m.as_str().trim_matches(['[', ']']);
                let s_sec = parse_timestamp_sec(s_raw, false, false, fps).unwrap_or(0.0);
                let start = normalize_timestamp_str(s_raw, false, false)
                    .unwrap_or_else(|| format_timestamp_sec(s_sec));
                let body = clean_narration_text(&para[only_m.end()..]);
                base_segs.push(TimestampSegment {
                    index: part_num,
                    part_number: part_num,
                    start,
                    end: String::new(),
                    start_sec: s_sec,
                    end_sec: s_sec,
                    narration: body,
                    kind: "narration".to_string(),
                    cut_mode: "310".to_string(),
                    editor_note: String::new(),
                    status: "active".to_string(),
                    source_line: idx + 1,
                    raw_line: (*para).to_string(),
                });
            }
        }
        // Lengkapi end_sec yang belum terisi dari segmen berikutnya
        let len = base_segs.len();
        for i in 0..len {
            if base_segs[i].end.is_empty() {
                let inf_end = if i + 1 < len && base_segs[i + 1].start_sec > base_segs[i].start_sec {
                    base_segs[i + 1].start_sec
                } else {
                    base_segs[i].start_sec + 5.0
                };
                base_segs[i].end_sec = inf_end;
                base_segs[i].end = format_timestamp_sec(inf_end);
            }
        }
        result.segments = attach_visual_gaps(base_segs, false);
        result.source_format = "SKRIP RECAP".to_string();
        return result;
    }

    let lines: Vec<&str> = raw_text.lines().collect();
    struct PendingSeg {
        start_sec: f64,
        end_sec: Option<f64>,
        start: String,
        end: String,
        narration_parts: Vec<String>,
        source_line: usize,
        raw_line: String,
    }

    let mut pending: Vec<PendingSeg> = Vec::new();

    for (line_idx, raw_line) in lines.iter().enumerate() {
        let line_no = line_idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(caps) = RANGE_RE.captures(trimmed) {
            let s1_raw = caps.name("s1").map(|m| m.as_str()).unwrap_or("");
            let s2_raw = caps.name("s2").map(|m| m.as_str()).unwrap_or("");
            if let (Some(s_sec), Some(e_sec)) = (
                parse_timestamp_sec(s1_raw, allow_dot, allow_numeric, fps),
                parse_timestamp_sec(s2_raw, allow_dot, allow_numeric, fps),
            ) {
                let full_m = caps.get(0).unwrap();
                let before = PART_PREFIX_RE.replace(trimmed[..full_m.start()].trim(), "");
                let after = trimmed[full_m.end()..].trim();
                let mut rest = format!("{before} {after}").trim().to_string();
                rest = rest
                    .trim_start_matches(['|', ':', '-', '–', '—'])
                    .trim()
                    .to_string();

                let start = normalize_timestamp_str(s1_raw, allow_dot, allow_numeric)
                    .unwrap_or_else(|| format_timestamp_sec(s_sec));
                let end = normalize_timestamp_str(s2_raw, allow_dot, allow_numeric)
                    .unwrap_or_else(|| format_timestamp_sec(e_sec));

                let mut parts = Vec::new();
                if !rest.is_empty() {
                    parts.push(rest);
                }
                pending.push(PendingSeg {
                    start_sec: s_sec,
                    end_sec: Some(e_sec),
                    start,
                    end,
                    narration_parts: parts,
                    source_line: line_no,
                    raw_line: trimmed.to_string(),
                });
                continue;
            }
        }

        if let Some(caps) = SINGLE_TS_RE.captures(trimmed) {
            let ts_raw = caps.name("ts").map(|m| m.as_str()).unwrap_or("");
            // Pastikan single timestamp muncul dekat awal baris (agar angka waktu di tengah kalimat tak salah dianggap segmen baru)
            let m = caps.get(0).unwrap();
            let prefix = PART_PREFIX_RE.replace(trimmed[..m.start()].trim(), "");
            if prefix.trim().is_empty()
                && let Some(s_sec) = parse_timestamp_sec(ts_raw, allow_dot, allow_numeric, fps)
            {
                let rest = trimmed[m.end()..]
                    .trim()
                    .trim_start_matches(['|', ':', '-', '–', '—'])
                    .trim()
                    .to_string();
                let start = normalize_timestamp_str(ts_raw, allow_dot, allow_numeric)
                    .unwrap_or_else(|| format_timestamp_sec(s_sec));
                let mut parts = Vec::new();
                if !rest.is_empty() {
                    parts.push(rest);
                }
                pending.push(PendingSeg {
                    start_sec: s_sec,
                    end_sec: None,
                    start,
                    end: String::new(),
                    narration_parts: parts,
                    source_line: line_no,
                    raw_line: trimmed.to_string(),
                });
                continue;
            }
        }

        if let Some(last) = pending.last_mut() {
            // Hindari menggabungkan header section yang jelas-jelas bukan narasi jika sudah terlalu panjang? Tidak, ikuti alur skrip.
            let cleaned_piece = trimmed.trim_start_matches('|').trim();
            if !cleaned_piece.is_empty() {
                last.narration_parts.push(cleaned_piece.to_string());
            }
        } else {
            result.unmatched_lines.push(trimmed.to_string());
        }
    }

    // Lengkapi end_sec bagi single-timestamp dari segmen berikutnya
    let total = pending.len();
    for i in 0..total {
        if pending[i].end_sec.is_none() {
            let inferred_end = if i + 1 < total && pending[i + 1].start_sec > pending[i].start_sec {
                pending[i + 1].start_sec
            } else {
                pending[i].start_sec + 5.0
            };
            pending[i].end_sec = Some(inferred_end);
            pending[i].end = format_timestamp_sec(inferred_end);
        }
    }

    let mut part_counter = 0usize;
    for (idx, p) in pending.into_iter().enumerate() {
        let end_sec = p.end_sec.unwrap_or(p.start_sec + 5.0);
        let raw_nar = p.narration_parts.join(" ");
        let is_gap = looks_like_visual_gap(&raw_nar);
        let cleaned = if is_gap {
            String::new()
        } else {
            clean_narration_text(&raw_nar)
        };
        let kind = if is_gap || cleaned.trim().is_empty() {
            "visual_gap".to_string()
        } else {
            "narration".to_string()
        };
        part_counter += 1;
        let cut_mode = suggest_cut_mode(p.start_sec, end_sec, &cleaned, &kind);
        let editor_note = if kind == "visual_gap" {
            raw_nar.trim().to_string()
        } else {
            String::new()
        };
        result.segments.push(TimestampSegment {
            index: idx + 1,
            part_number: part_counter,
            start: p.start,
            end: p.end,
            start_sec: p.start_sec,
            end_sec,
            narration: cleaned,
            kind,
            cut_mode,
            editor_note,
            status: "active".to_string(),
            source_line: p.source_line,
            raw_line: p.raw_line,
        });
    }

    if result.segments.is_empty() {
        result.warnings.push(
            "Tidak ditemukan pola timestamp (mis. 00:00 - 00:15) pada naskah.".to_string(),
        );
    }

    result
}

pub fn renumber_segments(segments: &mut [TimestampSegment]) {
    let mut part_no = 0usize;
    for (idx, seg) in segments.iter_mut().enumerate() {
        seg.index = idx + 1;
        if seg.is_active() {
            if seg.kind == "visual_gap" {
                seg.part_number = part_no.max(1);
            } else {
                part_no += 1;
                seg.part_number = part_no;
            }
        }
    }
}

pub fn validate_segments(segments: &[TimestampSegment]) -> ValidationResult {
    let mut res = ValidationResult::default();
    let mut seen_stems = BTreeSet::new();
    let mut prev_end: Option<(String, f64)> = None;

    for seg in segments {
        if !seg.is_active() {
            continue;
        }
        res.total_active += 1;
        if seg.kind == "visual_gap" {
            res.total_visual_gaps += 1;
        } else {
            res.total_narration += 1;
        }

        let stem = seg.file_stem();
        if !seen_stems.insert(stem.clone()) {
            res.issues.push(ValidationIssue {
                severity: "error".to_string(),
                code: "DUPLICATE_PART".to_string(),
                segment_index: Some(seg.index),
                part_number: Some(seg.part_number),
                message: format!("Stem segmen {stem} duplikat."),
            });
        }

        if seg.end_sec <= seg.start_sec {
            res.issues.push(ValidationIssue {
                severity: "error".to_string(),
                code: "INVALID_RANGE".to_string(),
                segment_index: Some(seg.index),
                part_number: Some(seg.part_number),
                message: format!(
                    "PART {:02}: waktu selesai ({}) harus lebih besar dari mulai ({}).",
                    seg.part_number, seg.end, seg.start
                ),
            });
        } else if seg.duration_seconds() < 0.4 {
            res.issues.push(ValidationIssue {
                severity: "warning".to_string(),
                code: "VERY_SHORT_SEGMENT".to_string(),
                segment_index: Some(seg.index),
                part_number: Some(seg.part_number),
                message: format!(
                    "PART {:02}: durasi klip sangat pendek ({:.2} dtk).",
                    seg.part_number,
                    seg.duration_seconds()
                ),
            });
        }

        if seg.kind == "narration" && seg.narration.trim().is_empty() {
            res.issues.push(ValidationIssue {
                severity: "warning".to_string(),
                code: "EMPTY_NARRATION".to_string(),
                segment_index: Some(seg.index),
                part_number: Some(seg.part_number),
                message: format!(
                    "PART {:02}: narasi kosong, pertimbangkan ubah ke visual_gap atau nonaktifkan.",
                    seg.part_number
                ),
            });
        }

        if let Some((ref prev_stem, p_end)) = prev_end
            && seg.start_sec + 0.05 < p_end
        {
            res.issues.push(ValidationIssue {
                severity: "warning".to_string(),
                code: "OVERLAPPING_TIMESTAMP".to_string(),
                segment_index: Some(seg.index),
                part_number: Some(seg.part_number),
                message: format!(
                    "{} mulai ({}) sebelum {} selesai.",
                    seg.file_stem(),
                    seg.start,
                    prev_stem
                ),
            });
        }
        prev_end = Some((seg.file_stem(), seg.end_sec));
    }

    if res.total_active == 0 {
        res.issues.push(ValidationIssue {
            severity: "error".to_string(),
            code: "NO_ACTIVE_SEGMENTS".to_string(),
            segment_index: None,
            part_number: None,
            message: "Belum ada segmen aktif.".to_string(),
        });
    }

    res.errors = res.issues.iter().filter(|i| i.severity == "error").count();
    res.warnings = res.issues.iter().filter(|i| i.severity == "warning").count();
    res.ok = res.errors == 0;
    res
}

pub fn auto_fix_segments(segments: &[TimestampSegment]) -> (Vec<TimestampSegment>, Vec<String>) {
    let mut fixed = segments.to_vec();
    let mut log = Vec::new();

    // Urutkan berdasarkan start_sec
    let was_unsorted = fixed
        .windows(2)
        .any(|w| w[0].start_sec > w[1].start_sec + 0.001);
    if was_unsorted {
        fixed.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        log.push("Mengurutkan segmen secara kronologis.".to_string());
    }

    for seg in &mut fixed {
        if seg.end_sec < seg.start_sec {
            std::mem::swap(&mut seg.start_sec, &mut seg.end_sec);
            seg.start = format_timestamp_sec(seg.start_sec);
            seg.end = format_timestamp_sec(seg.end_sec);
            log.push(format!(
                "Menukar start/end terbalik pada segmen {}.",
                seg.index
            ));
        } else if (seg.end_sec - seg.start_sec).abs() < 0.05 {
            seg.end_sec = seg.start_sec + 2.0;
            seg.end = format_timestamp_sec(seg.end_sec);
            log.push(format!(
                "Memperpanjang segmen {} berdurasi nol menjadi 2 dtk.",
                seg.index
            ));
        }
        if seg.kind == "narration" && seg.narration.trim().is_empty() {
            seg.kind = "visual_gap".to_string();
            seg.cut_mode = "full".to_string();
            log.push(format!(
                "Mengubah segmen {} bernarasi kosong menjadi visual_gap.",
                seg.index
            ));
        }
    }

    renumber_segments(&mut fixed);
    (fixed, log)
}

pub fn format_manifest_txt(segments: &[TimestampSegment]) -> String {
    let mut out = String::new();
    for seg in segments {
        if !seg.is_active() {
            continue;
        }
        out.push_str(&format!("[{}]\n", seg.file_stem()));
        out.push_str(&format!("TIME: {} - {}\n", seg.start, seg.end));
        out.push_str(&format!("KIND: {}\n", seg.kind));
        out.push_str(&format!("CUT: {}\n", seg.cut_mode));
        if !seg.editor_note.trim().is_empty() {
            out.push_str(&format!("NOTE: {}\n", seg.editor_note.trim()));
        }
        out.push_str("TEXT:\n");
        if !seg.narration.trim().is_empty() {
            out.push_str(seg.narration.trim());
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

pub fn parse_manifest_txt(raw_text: &str) -> Vec<TimestampSegment> {
    let mut segments = Vec::new();
    let mut current: Option<BTreeMap<String, String>> = None;
    let mut text_lines: Vec<String> = Vec::new();
    let mut in_text = false;

    let flush = |cur_opt: Option<BTreeMap<String, String>>,
                 tlines: &mut Vec<String>,
                 segs: &mut Vec<TimestampSegment>| {
        let Some(map) = cur_opt else {
            tlines.clear();
            return;
        };
        let time_str = map.get("TIME").cloned().unwrap_or_default();
        let mut split = time_str.split(" - ");
        let start_raw = split.next().unwrap_or("00:00").trim();
        let end_raw = split.next().unwrap_or("00:05").trim();
        let start_sec = parse_timestamp_sec(start_raw, true, false, 30.0).unwrap_or(0.0);
        let end_sec = parse_timestamp_sec(end_raw, true, false, 30.0).unwrap_or(start_sec + 3.0);
        let kind = map
            .get("KIND")
            .cloned()
            .unwrap_or_else(|| "narration".to_string());
        let cut_mode = map
            .get("CUT")
            .cloned()
            .unwrap_or_else(|| "310".to_string());
        let editor_note = map.get("NOTE").cloned().unwrap_or_default();
        let narration = tlines.join("\n").trim().to_string();
        let idx = segs.len() + 1;
        segs.push(TimestampSegment {
            index: idx,
            part_number: idx,
            start: format_timestamp_sec(start_sec),
            end: format_timestamp_sec(end_sec),
            start_sec,
            end_sec,
            narration,
            kind,
            cut_mode,
            editor_note,
            status: "active".to_string(),
            source_line: idx,
            raw_line: time_str,
        });
        tlines.clear();
    };

    for line in raw_text.lines() {
        let t = line.trim();
        if t.to_ascii_uppercase().starts_with("[PART_") && t.ends_with(']') {
            flush(current.take(), &mut text_lines, &mut segments);
            let mut m = BTreeMap::new();
            m.insert("HEADER".to_string(), t.to_string());
            current = Some(m);
            in_text = false;
            continue;
        }
        if current.is_some() {
            if let Some(rest) = t.strip_prefix("TEXT:") {
                in_text = true;
                if !rest.trim().is_empty() {
                    text_lines.push(rest.trim().to_string());
                }
            } else if in_text {
                text_lines.push(line.trim_end().to_string());
            } else if let Some((k, v)) = t.split_once(':')
                && let Some(ref mut map) = current
            {
                map.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
            }
        }
    }
    flush(current, &mut text_lines, &mut segments);
    segments
}

pub fn save_manifest(path: &Path, segments: &[TimestampSegment]) -> Result<(), String> {
    write_text_atomic(path, &format_manifest_txt(segments))
}

pub fn load_manifest(path: &Path) -> Result<Vec<TimestampSegment>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Gagal membaca manifest {}: {e}", path.display()))?;
    Ok(parse_manifest_txt(&raw))
}

fn format_srt_tc(sec: f64) -> String {
    let total_ms = (sec.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

pub fn export_segments_srt(path: &Path, segments: &[TimestampSegment]) -> Result<(), String> {
    let mut lines = Vec::new();
    let mut seq = 1usize;
    for seg in segments {
        if !seg.is_active() || seg.narration.trim().is_empty() {
            continue;
        }
        lines.push(format!("{seq}"));
        lines.push(format!(
            "{} --> {}",
            format_srt_tc(seg.start_sec),
            format_srt_tc(seg.end_sec.max(seg.start_sec + 0.5))
        ));
        lines.push(seg.narration.trim().to_string());
        lines.push(String::new());
        seq += 1;
    }
    write_text_atomic(path, &lines.join("\n"))
}

pub fn export_segments_csv(path: &Path, segments: &[TimestampSegment]) -> Result<(), String> {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "Part",
        "Stem",
        "Start",
        "End",
        "DurationSec",
        "Kind",
        "CutMode",
        "Status",
        "Narration",
        "EditorNote",
    ])
    .map_err(|e| e.to_string())?;

    for seg in segments {
        wtr.write_record([
            &seg.part_number.to_string(),
            &seg.file_stem(),
            &seg.start,
            &seg.end,
            &format!("{:.2}", seg.duration_seconds()),
            &seg.kind,
            &seg.cut_mode,
            &seg.status,
            &seg.narration,
            &seg.editor_note,
        ])
        .map_err(|e| e.to_string())?;
    }

    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    let content = format!("\u{FEFF}{}", String::from_utf8_lossy(&bytes));
    write_text_atomic(path, &content)
}
