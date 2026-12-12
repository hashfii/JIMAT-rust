//! Auto-scan aset input (`01_INPUT/`) dan persiapan audio referensi bersih.

use crate::crash_guard::CREATE_NO_WINDOW;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const SCRIPT_EXTENSIONS: &[&str] = &[
    "docx", "odt", "pdf", "txt", "md", "rtf", "html", "htm", "xml", "xlsx", "xlsm", "ods",
    "csv", "tsv", "doc",
];

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "avi", "webm", "m4v", "ts", "flv", "wmv",
];

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "m4a", "flac", "ogg", "aac", "opus", "wma",
];

pub fn get_input_root(project_root: &Path) -> PathBuf {
    let local = project_root.join("01_INPUT");
    if local.is_dir() {
        return local;
    }
    if let Some(parent) = project_root.parent() {
        let sibling = parent.join("JIMAT").join("01_INPUT");
        if sibling.is_dir() {
            return sibling;
        }
    }
    local
}

pub fn get_default_output_root(project_root: &Path) -> PathBuf {
    project_root.join("02_OUTPUT_CAPCUT")
}

fn collect_files_in(dirs: &[PathBuf], exts: &[&str]) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut batch = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
                continue;
            };
            let ext_lower = ext.to_ascii_lowercase();
            if exts.contains(&ext_lower.as_str()) {
                let canon = path.to_string_lossy().to_ascii_lowercase();
                if seen.insert(canon) {
                    batch.push(path);
                }
            }
        }
        batch.sort_by(|a, b| {
            let ea = a
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let eb = b
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let pa = exts.iter().position(|x| *x == ea).unwrap_or(99);
            let pb = exts.iter().position(|x| *x == eb).unwrap_or(99);
            pa.cmp(&pb).then_with(|| a.file_name().cmp(&b.file_name()))
        });
        out.extend(batch);
    }
    out
}

pub fn list_script_files(project_root: &Path) -> Vec<PathBuf> {
    let input = get_input_root(project_root);
    let mut dirs = vec![
        input.join("skrip"),
        input.join("script"),
        input.clone(),
    ];
    if let Some(parent) = project_root.parent() {
        let sib = parent.join("JIMAT").join("01_INPUT");
        if sib != input && sib.is_dir() {
            dirs.push(sib.join("skrip"));
            dirs.push(sib.join("script"));
            dirs.push(sib);
        }
    }
    collect_files_in(&dirs, SCRIPT_EXTENSIONS)
}

pub fn list_video_files(project_root: &Path) -> Vec<PathBuf> {
    let input = get_input_root(project_root);
    let mut dirs = vec![input.join("video"), input.clone()];
    if let Some(parent) = project_root.parent() {
        let sib = parent.join("JIMAT").join("01_INPUT");
        if sib != input && sib.is_dir() {
            dirs.push(sib.join("video"));
            dirs.push(sib);
        }
    }
    collect_files_in(&dirs, VIDEO_EXTENSIONS)
}

pub fn list_audio_reference_files(project_root: &Path) -> Vec<PathBuf> {
    let input = get_input_root(project_root);
    let mut dirs = vec![
        input.join("suara_referensi"),
        input.join("voice"),
        input.join("audio"),
        input.clone(),
    ];
    if let Some(parent) = project_root.parent() {
        let sib = parent.join("JIMAT").join("01_INPUT");
        if sib != input && sib.is_dir() {
            dirs.push(sib.join("suara_referensi"));
            dirs.push(sib.join("voice"));
            dirs.push(sib.join("audio"));
            dirs.push(sib);
        }
    }
    collect_files_in(&dirs, AUDIO_EXTENSIONS)
}

pub fn prepare_clean_voice_reference(
    source_path: &Path,
    dest_dir: &Path,
    ffmpeg_bin: &Path,
    max_seconds: f64,
) -> Result<PathBuf, String> {
    if !source_path.is_file() {
        return Err(format!(
            "Audio referensi tidak ditemukan: {}",
            source_path.display()
        ));
    }
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Gagal membuat folder {}: {e}", dest_dir.display()))?;
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("ref_voice");
    let out_wav = dest_dir.join(format!("{stem}_clean_ref.wav"));
    let max_s = max_seconds.clamp(3.0, 20.0);

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        &source_path.to_string_lossy(),
        "-vn",
        "-t",
        &format!("{max_s:.2}"),
        "-af",
        "highpass=f=70,afftdn=nf=-25,loudnorm=I=-16:TP=-1.5:LRA=11",
        "-ac",
        "1",
        "-ar",
        "24000",
        "-c:a",
        "pcm_s16le",
        &out_wav.to_string_lossy(),
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd
        .output()
        .map_err(|e| format!("Gagal menjalankan FFmpeg untuk audio referensi: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("FFmpeg gagal membersihkan audio referensi: {stderr}"));
    }
    Ok(out_wav)
}
