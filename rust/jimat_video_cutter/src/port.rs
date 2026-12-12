//! The Rust port of `app/core/video_cutter.py`.

#![forbid(unsafe_code)]

use fancy_regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

const WB_L: &str = r"(?<![\p{L}\p{N}_])";
const WB_R: &str = r"(?![\p{L}\p{N}_])";
const PY_WS: &str = r"[ \t\n\r\x0b\x0c\x1c\x1d\x1e\x1f\p{White_Space}]";

fn compile(pat: &str) -> Option<Regex> {
    Regex::new(pat).ok()
}

static VIRTUAL_GPU_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i)microsoft{PY_WS}+basic|parsec|virtual|rdp|citrix|vmware|virtualbox|indirect{PY_WS}+display|spacedesk|mirror"
    ))
});
static AMD_DEDICATED_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}RX{PY_WS}*\d|Radeon{PY_WS}+Pro|FirePro|{WB_L}R[79]{PY_WS}*\d|{WB_L}HD{PY_WS}*7[789]\d|{WB_L}HD{PY_WS}*8\d{{3}}|Vega{PY_WS}*(?:56|64|Frontier)|{WB_L}W\d{{4}}"
    ))
});
static AMD_IGPU_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i)Radeon\(TM\){PY_WS}+Graphics|{WB_L}Radeon{PY_WS}+Graphics{WB_R}|Vega{PY_WS}*(?:3|6|7|8|9|10|11){WB_R}|Radeon{PY_WS}+(?:610|660|680|740|760|780|840|860|880|890)M{WB_R}|780M|760M|680M|890M"
    ))
});
static INTEL_DEDICATED_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(&format!(
        r"(?i){WB_L}Arc{PY_WS}+[AB]\d{{3}}|{WB_L}Arc{PY_WS}+Pro|{WB_L}DG[12]{WB_R}|{WB_L}Spark"
    ))
});

fn trim_py(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
}

fn is_match(re: &Option<Regex>, text: &str) -> bool {
    re.as_ref()
        .is_some_and(|r| r.is_match(text).unwrap_or(false))
}

/// Port of `classify_gpu_adapter` (`app/core/video_cutter.py:100`).
pub fn classify_gpu_adapter(
    name: String,
    compat: Option<String>,
    vram_bytes: Option<i64>,
) -> Result<Option<Value>, String> {
    let raw_name = trim_py(&name);
    if raw_name.is_empty() || is_match(&VIRTUAL_GPU_RE, raw_name) {
        return Ok(None);
    }
    let compat_s = compat.unwrap_or_default();
    let raw_compat = trim_py(&compat_s);
    let vram = vram_bytes.unwrap_or(0);
    let low = format!("{raw_name} {raw_compat}").to_lowercase();

    if ["nvidia", "geforce", "rtx", "gtx", "quadro", "tesla"]
        .iter()
        .any(|t| low.contains(t))
    {
        return Ok(Some(json!({
            "name": raw_name,
            "vendor": "nvidia",
            "tier": 1,
            "tier_label": "GPU Dedikasi",
            "encoder": "h264_nvenc",
            "vram_bytes": vram,
        })));
    }
    if ["amd", "radeon", "advanced micro devices", "ati "]
        .iter()
        .any(|t| low.contains(t))
    {
        let is_igpu_name = is_match(&AMD_IGPU_RE, raw_name);
        let is_dgpu =
            is_match(&AMD_DEDICATED_RE, raw_name) || (vram >= 2_000_000_000 && !is_igpu_name);
        return Ok(Some(json!({
            "name": raw_name,
            "vendor": "amd",
            "tier": if is_dgpu { 1 } else { 2 },
            "tier_label": if is_dgpu { "GPU Dedikasi" } else { "iGPU" },
            "encoder": "h264_amf",
            "vram_bytes": vram,
        })));
    }
    if ["intel", "iris", "uhd graphics", "hd graphics", "arc"]
        .iter()
        .any(|t| low.contains(t))
    {
        let is_dgpu = is_match(&INTEL_DEDICATED_RE, raw_name);
        return Ok(Some(json!({
            "name": raw_name,
            "vendor": "intel",
            "tier": if is_dgpu { 1 } else { 2 },
            "tier_label": if is_dgpu { "GPU Dedikasi" } else { "iGPU" },
            "encoder": "h264_qsv",
            "vram_bytes": vram,
        })));
    }
    Ok(Some(json!({
        "name": raw_name,
        "vendor": "other",
        "tier": 3,
        "tier_label": "Lainnya",
        "encoder": "libx264",
        "vram_bytes": vram,
    })))
}

/// Port of `build_video_encode_args` (`app/core/video_cutter.py:620`).
pub fn build_video_encode_args(
    encoder: Option<String>,
    crf: i64,
    preset: Option<String>,
    threads_per_worker: Option<i64>,
) -> Result<Vec<String>, String> {
    let enc_raw = encoder.unwrap_or_default();
    let enc = if enc_raw.is_empty() {
        "libx264".to_string()
    } else {
        enc_raw.to_lowercase()
    };
    let p_raw = preset.unwrap_or_default();
    let p = if p_raw.is_empty() {
        "fast".to_string()
    } else {
        p_raw.to_lowercase()
    };
    let q = crf.to_string();
    let threads = threads_per_worker.unwrap_or(0);

    let out: Vec<String> = match enc.as_str() {
        "h264_nvenc" => {
            let nv_preset = if p == "ultrafast" || p == "veryfast" {
                "p2"
            } else {
                "p4"
            };
            vec![
                "-c:v".into(),
                "h264_nvenc".into(),
                "-preset".into(),
                nv_preset.into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                q,
                "-b:v".into(),
                "0".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]
        }
        "h264_amf" => {
            let amf_q = if p == "ultrafast" || p == "veryfast" {
                "speed"
            } else {
                "balanced"
            };
            vec![
                "-c:v".into(),
                "h264_amf".into(),
                "-usage".into(),
                "transcoding".into(),
                "-quality".into(),
                amf_q.into(),
                "-rc".into(),
                "cqp".into(),
                "-qp_i".into(),
                q.clone(),
                "-qp_p".into(),
                q,
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]
        }
        "h264_qsv" => {
            let qsv_p = if p == "ultrafast" || p == "veryfast" {
                "veryfast"
            } else if p == "fast" {
                "faster"
            } else {
                "medium"
            };
            vec![
                "-c:v".into(),
                "h264_qsv".into(),
                "-preset".into(),
                qsv_p.into(),
                "-global_quality".into(),
                q,
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]
        }
        _ => {
            let mut args = vec![
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                p,
                "-crf".into(),
                q,
                "-pix_fmt".into(),
                "yuv420p".into(),
            ];
            if threads > 0 {
                args.push("-threads".into());
                args.push(threads.to_string());
            }
            args
        }
    };
    Ok(out)
}

/// Port of `build_hwaccel_decode_args` (`app/core/video_cutter.py:655`).
pub fn build_hwaccel_decode_args(
    encoder: Option<String>,
    enabled: Option<bool>,
) -> Result<Vec<String>, String> {
    if !enabled.unwrap_or(true) || !cfg!(windows) {
        return Ok(Vec::new());
    }
    let enc = trim_py(&encoder.unwrap_or_default()).to_lowercase();
    let out = match enc.as_str() {
        "h264_nvenc" => vec!["-hwaccel".into(), "cuda".into()],
        "h264_amf" | "h264_qsv" => vec!["-hwaccel".into(), "d3d11va".into()],
        _ => Vec::new(),
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_and_builds_args() {
        let nv = classify_gpu_adapter("NVIDIA GeForce RTX 4060".into(), None, None)
            .expect("ok")
            .expect("some");
        assert_eq!(nv["encoder"], "h264_nvenc");
        let args = build_video_encode_args(None, 23, None, Some(2)).expect("ok");
        assert!(args.contains(&"-threads".to_string()));
    }
}
