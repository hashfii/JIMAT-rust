//! Manajemen pengaturan `.jimat_settings.json`, kamus `.jimat_glossary.json`,
//! deteksi root proyek, dan simpan/muat proyek schema v4.

use crate::crash_guard::{log_warn, write_json_atomic};
use crate::timestamp_engine::TimestampSegment;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const SETTINGS_FILE: &str = ".jimat_settings.json";
pub const GLOSSARY_FILE: &str = ".jimat_glossary.json";
pub const DEFAULT_PROJECT_FILE: &str = ".jimat_project.json";
pub const PROJECT_SCHEMA_VERSION: u32 = 4;

fn default_true() -> bool {
    true
}
fn default_crf() -> i64 {
    18
}
fn default_preset() -> String {
    "medium".to_string()
}
fn default_quality_preset() -> String {
    "High (CRF 18)".to_string()
}
fn default_encoder() -> String {
    "auto".to_string()
}
fn default_aspect() -> String {
    "original".to_string()
}
fn default_one_f64() -> f64 {
    1.0
}
fn default_tolerance() -> f64 {
    0.15
}
fn default_voice_engine() -> String {
    "voxcpm2".to_string()
}
fn default_cfg() -> f64 {
    2.0
}
fn default_steps() -> u32 {
    10
}
fn default_draft_voice() -> String {
    "id-ID-GadisNeural".to_string()
}
fn default_zero_pct() -> String {
    "+0%".to_string()
}
fn default_zero_hz() -> String {
    "+0Hz".to_string()
}
fn default_pause_ms() -> u32 {
    250
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub last_script_path: String,
    pub last_video_path: String,
    pub last_ref_audio_path: String,
    pub last_output_dir: String,
    pub script_paste_text: String,

    // Video settings
    #[serde(default = "default_quality_preset")]
    pub video_quality_preset: String,
    #[serde(default = "default_crf")]
    pub video_crf: i64,
    #[serde(default = "default_preset")]
    pub video_preset: String,
    #[serde(default = "default_encoder")]
    pub video_encoder: String,
    #[serde(default = "default_true")]
    pub video_hw_decode: bool,
    #[serde(default = "default_true")]
    pub video_auto_crop: bool,
    pub video_crop_box: Option<String>,
    #[serde(default = "default_aspect")]
    pub video_aspect_mode: String,
    pub video_blur_bg: bool,
    pub video_mirror: bool,
    #[serde(default = "default_one_f64")]
    pub video_speed: f64,
    #[serde(default = "default_true")]
    pub video_pitch_keep: bool,
    pub video_auto_fit: bool,
    #[serde(default = "default_tolerance")]
    pub video_auto_fit_tolerance: f64,
    pub video_310_mode: bool,
    pub video_chunk_mode: bool,
    pub video_workers: usize,
    #[serde(default = "default_true")]
    pub video_max_performance: bool,
    #[serde(default = "default_true")]
    pub video_hybrid_gpu_cpu: bool,

    // Voice settings
    #[serde(default = "default_voice_engine")]
    pub voice_engine: String,
    #[serde(default = "default_true")]
    pub voice_clone_mode: bool,
    pub voice_ref_text: String,
    #[serde(default = "default_cfg")]
    pub voice_cfg_value: f64,
    #[serde(default = "default_steps")]
    pub voice_steps: u32,
    #[serde(default = "default_one_f64")]
    pub voice_speed: f64,
    #[serde(default = "default_true")]
    pub voice_normalize: bool,
    #[serde(default = "default_draft_voice")]
    pub voice_draft_name: String,
    #[serde(default = "default_zero_pct")]
    pub voice_draft_rate: String,
    #[serde(default = "default_zero_hz")]
    pub voice_draft_pitch: String,
    #[serde(default = "default_true")]
    pub voice_skip_existing: bool,
    #[serde(default = "default_true")]
    pub voice_merge_all: bool,
    #[serde(default = "default_pause_ms")]
    pub voice_pause_ms: u32,
    #[serde(default)]
    pub voice_workers: usize,

    // CapCut settings
    #[serde(default = "default_true")]
    pub capcut_include_srt: bool,
    #[serde(default = "default_true")]
    pub capcut_include_csv: bool,
    #[serde(default = "default_true")]
    pub capcut_include_md: bool,
    pub capcut_render_rough_cut: bool,
    #[serde(default = "default_true")]
    pub capcut_normalize_audio: bool,

    // Preserve extra keys from Python v4.7 settings file
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            last_script_path: String::new(),
            last_video_path: String::new(),
            last_ref_audio_path: String::new(),
            last_output_dir: String::new(),
            script_paste_text: String::new(),
            video_quality_preset: default_quality_preset(),
            video_crf: default_crf(),
            video_preset: default_preset(),
            video_encoder: default_encoder(),
            video_hw_decode: true,
            video_auto_crop: true,
            video_crop_box: None,
            video_aspect_mode: default_aspect(),
            video_blur_bg: false,
            video_mirror: false,
            video_speed: 1.0,
            video_pitch_keep: true,
            video_auto_fit: false,
            video_auto_fit_tolerance: 0.15,
            video_310_mode: false,
            video_chunk_mode: false,
            video_workers: 0,
            video_max_performance: true,
            video_hybrid_gpu_cpu: true,
            voice_engine: default_voice_engine(),
            voice_clone_mode: true,
            voice_ref_text: String::new(),
            voice_cfg_value: 2.0,
            voice_steps: 10,
            voice_speed: 1.0,
            voice_normalize: true,
            voice_draft_name: default_draft_voice(),
            voice_draft_rate: default_zero_pct(),
            voice_draft_pitch: default_zero_hz(),
            voice_skip_existing: true,
            voice_merge_all: true,
            voice_pause_ms: 250,
            voice_workers: 0,
            capcut_include_srt: true,
            capcut_include_csv: true,
            capcut_include_md: true,
            capcut_render_rough_cut: false,
            capcut_normalize_audio: true,
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectData {
    pub schema_version: u32,
    pub name: String,
    pub saved_at: String,
    pub script_path: String,
    pub video_path: String,
    pub ref_audio_path: String,
    pub output_dir: String,
    pub raw_script_text: String,
    pub segments: Vec<TimestampSegment>,
    pub glossary: BTreeMap<String, String>,
    pub settings_snapshot: Option<Value>,
}

impl Default for ProjectData {
    fn default() -> Self {
        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            name: "JIMAT Project".to_string(),
            saved_at: Local::now().to_rfc3339(),
            script_path: String::new(),
            video_path: String::new(),
            ref_audio_path: String::new(),
            output_dir: String::new(),
            raw_script_text: String::new(),
            segments: Vec::new(),
            glossary: BTreeMap::new(),
            settings_snapshot: None,
        }
    }
}

/// Menentukan root proyek (`JIMAT-rust`) baik saat dijalankan via `cargo run`
/// dari dalam `studio/` maupun dari binary `jimat-studio.exe` di root repo.
pub fn detect_project_root() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1) {
            candidates.push(anc.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            candidates.push(anc.to_path_buf());
        }
    }

    for dir in &candidates {
        if dir.join("01_INPUT").is_dir() && dir.join("app").is_dir() {
            return dir.clone();
        }
    }
    for dir in &candidates {
        if dir.join("01_INPUT").is_dir() || dir.join("app").is_dir() {
            return dir.clone();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn load_settings(project_root: &Path) -> AppSettings {
    let path = project_root.join(SETTINGS_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppSettings::default();
    };
    match serde_json::from_str::<AppSettings>(&raw) {
        Ok(s) => s,
        Err(e) => {
            log_warn("SETTINGS", &format!("Gagal baca {}: {e}", path.display()));
            AppSettings::default()
        }
    }
}

pub fn save_settings(project_root: &Path, settings: &AppSettings) -> Result<(), String> {
    write_json_atomic(&project_root.join(SETTINGS_FILE), settings)
}

pub fn load_glossary(project_root: &Path) -> BTreeMap<String, String> {
    let path = project_root.join(GLOSSARY_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return BTreeMap::new();
    };
    match serde_json::from_str::<BTreeMap<String, String>>(&raw) {
        Ok(g) => g,
        Err(e) => {
            log_warn("GLOSSARY", &format!("Gagal baca {}: {e}", path.display()));
            BTreeMap::new()
        }
    }
}

pub fn save_glossary(project_root: &Path, glossary: &BTreeMap<String, String>) -> Result<(), String> {
    write_json_atomic(&project_root.join(GLOSSARY_FILE), glossary)
}

pub fn save_project(path: &Path, mut project: ProjectData) -> Result<(), String> {
    project.schema_version = PROJECT_SCHEMA_VERSION;
    project.saved_at = Local::now().to_rfc3339();
    write_json_atomic(path, &project)
}

pub fn load_project(path: &Path) -> Result<ProjectData, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Gagal membaca proyek {}: {e}", path.display()))?;
    serde_json::from_str::<ProjectData>(&raw)
        .map_err(|e| format!("Format proyek tidak valid {}: {e}", path.display()))
}
