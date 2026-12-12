//! Wrapper untuk 5 modul Rust yang sudah lolos `rust-anything gate`.
//! Menghindari duplikasi logika sekaligus menjaga agar `jimat-studio.exe`
//! tidak menautkan `pyo3` maupun `python312.dll`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[allow(dead_code)]
pub mod pause_parser {
    #[path = "../../../../../../rust/jimat_pause_parser/src/port.rs"]
    mod port;
    pub use port::parse_pause_markers;
}

#[allow(dead_code)]
pub mod text_normalizer {
    #[path = "../../../../../../rust/jimat_text_normalizer/src/port.rs"]
    mod port;
    pub use port::{apply_glossary, normalize_indonesian_tts};
}

#[allow(dead_code)]
pub mod timestamp_engine {
    #[path = "../../../../../../rust/jimat_timestamp_engine/src/port.rs"]
    mod port;
    pub use port::{
        clean_narration, format_seconds, normalize_timestamp, parse_timestamp_to_seconds,
    };
}

#[allow(dead_code)]
pub mod video_cutter {
    #[path = "../../../../../../rust/jimat_video_cutter/src/port.rs"]
    mod port;
    pub use port::{build_hwaccel_decode_args, build_video_encode_args, classify_gpu_adapter};
}

#[allow(dead_code)]
pub mod document_reader {
    #[path = "../../../../../../rust/jimat_document_reader/src/port.rs"]
    mod port;
    pub use port::read_plain_bytes;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PauseChunk {
    pub text: String,
    pub pause_after_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuClassification {
    pub name: String,
    pub vendor: String,
    pub tier: u8,
    pub tier_label: String,
    pub encoder: String,
    pub hwaccel: String,
    pub label: String,
    pub vram_bytes: i64,
}

pub fn parse_pause_markers_typed(text: &str) -> Vec<PauseChunk> {
    let raw = match pause_parser::parse_pause_markers(Value::String(text.to_string())) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let Some(arr) = raw.as_array() else {
        return vec![];
    };
    let mut chunks: Vec<PauseChunk> = Vec::new();
    for item in arr {
        let tuple = item
            .get("$tuple")
            .and_then(|t| t.as_array())
            .or_else(|| item.as_array());
        if let Some(pair) = tuple
            && pair.len() >= 2
        {
            let tag = pair[0].as_str().unwrap_or("");
            match tag {
                "speech" => {
                    if let Some(s) = pair[1].as_str() {
                        chunks.push(PauseChunk {
                            text: s.to_string(),
                            pause_after_sec: 0.0,
                        });
                    }
                }
                "pause" => {
                    let secs = pair[1].as_f64().unwrap_or(0.0);
                    if let Some(last) = chunks.last_mut() {
                        last.pause_after_sec += secs;
                    } else {
                        chunks.push(PauseChunk {
                            text: String::new(),
                            pause_after_sec: secs,
                        });
                    }
                }
                _ => {}
            }
        } else if let (Some(txt), Some(p)) = (
            item.get("text").and_then(|v| v.as_str()),
            item.get("pause_after_sec").and_then(|v| v.as_f64()),
        ) {
            chunks.push(PauseChunk {
                text: txt.to_string(),
                pause_after_sec: p,
            });
        }
    }
    chunks
}

pub fn glossary_to_value(glossary: &BTreeMap<String, String>) -> Value {
    let mut map = Map::new();
    for (k, v) in glossary {
        map.insert(k.clone(), Value::String(v.clone()));
    }
    Value::Object(map)
}

pub fn normalize_tts_text(text: &str, glossary: Option<&BTreeMap<String, String>>) -> String {
    let g = glossary.map(glossary_to_value);
    text_normalizer::normalize_indonesian_tts(text.to_string(), g)
        .unwrap_or_else(|_| text.to_string())
}

pub fn apply_glossary_text(text: &str, glossary: &BTreeMap<String, String>) -> String {
    text_normalizer::apply_glossary(text.to_string(), Some(glossary_to_value(glossary)))
        .unwrap_or_else(|_| text.to_string())
}

pub fn clean_narration_text(text: &str) -> String {
    timestamp_engine::clean_narration(text.to_string()).unwrap_or_else(|_| text.to_string())
}

pub fn parse_timestamp_sec(
    ts: &str,
    allow_dot: bool,
    allow_numeric: bool,
    fps: f64,
) -> Option<f64> {
    timestamp_engine::parse_timestamp_to_seconds(
        Value::String(ts.to_string()),
        Some(allow_dot),
        Some(allow_numeric),
        Some(fps),
    )
    .ok()
    .flatten()
}

pub fn format_timestamp_sec(sec: f64) -> String {
    timestamp_engine::format_seconds(sec).unwrap_or_else(|_| "00:00".to_string())
}

pub fn normalize_timestamp_str(ts: &str, allow_dot: bool, allow_numeric: bool) -> Option<String> {
    timestamp_engine::normalize_timestamp(
        Value::String(ts.to_string()),
        Some(allow_dot),
        Some(allow_numeric),
    )
    .ok()
    .flatten()
}

pub fn classify_gpu(
    name: &str,
    compat: Option<&str>,
    vram_bytes: Option<i64>,
) -> Option<GpuClassification> {
    let val = video_cutter::classify_gpu_adapter(
        name.to_string(),
        compat.map(|s| s.to_string()),
        vram_bytes,
    )
    .ok()
    .flatten()?;
    let encoder = val
        .get("encoder")
        .and_then(|v| v.as_str())
        .unwrap_or("libx264")
        .to_string();
    let hwaccel = match encoder.as_str() {
        "h264_nvenc" => "cuda",
        "h264_amf" | "h264_qsv" => "d3d11va",
        _ => "",
    }
    .to_string();
    let resolved_name = val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(name)
        .to_string();
    let vendor = val
        .get("vendor")
        .and_then(|v| v.as_str())
        .unwrap_or("other")
        .to_string();
    let tier = val
        .get("tier")
        .and_then(|v| v.as_u64())
        .unwrap_or(3)
        .clamp(1, 3) as u8;
    let tier_label = val
        .get("tier_label")
        .and_then(|v| v.as_str())
        .unwrap_or("Lainnya")
        .to_string();
    let resolved_vram = val
        .get("vram_bytes")
        .and_then(|v| v.as_i64())
        .unwrap_or(vram_bytes.unwrap_or(0));
    Some(GpuClassification {
        name: resolved_name.clone(),
        vendor,
        tier,
        tier_label: tier_label.clone(),
        encoder,
        hwaccel,
        label: val
            .get("label")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{resolved_name} ({tier_label})")),
        vram_bytes: resolved_vram,
    })
}

pub fn video_encode_args(
    encoder: Option<&str>,
    crf: i64,
    preset: Option<&str>,
    threads_per_worker: Option<i64>,
) -> Vec<String> {
    video_cutter::build_video_encode_args(
        encoder.map(|s| s.to_string()),
        crf,
        preset.map(|s| s.to_string()),
        threads_per_worker,
    )
    .unwrap_or_default()
}

pub fn video_hwaccel_decode_args(encoder: Option<&str>, enabled: bool) -> Vec<String> {
    video_cutter::build_hwaccel_decode_args(encoder.map(|s| s.to_string()), Some(enabled))
        .unwrap_or_default()
}

pub fn decode_plain_bytes(raw: &[u8]) -> Result<String, String> {
    document_reader::read_plain_bytes(raw.to_vec())
}
