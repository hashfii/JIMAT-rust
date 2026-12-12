//! Mesin pemotong video FFmpeg (deteksi GPU, probe metadata LRU, auto-crop multi-titik,
//! mode 3-10, Auto-Fit binary search, parallel workers, stall watchdog, fallback CPU).

use crate::crash_guard::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, log_warn};
use crate::gated_ports::{classify_gpu, video_encode_args};
use crate::timestamp_engine::TimestampSegment;
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuAdapterInfo {
    pub name: String,
    pub vendor: String,
    pub tier: u8,
    pub tier_label: String,
    pub encoder: String,
    pub hwaccel: String,
    pub vram_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    pub duration: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutOptions {
    pub encoder: String,
    pub crf: i64,
    pub preset: String,
    pub hw_decode: bool,
    pub auto_crop: bool,
    pub crop_box: Option<String>,
    pub aspect_mode: String, // "original", "9:16", "16:9", "1:1", "4:5"
    pub blur_bg: bool,
    pub mirror: bool,
    pub speed: f64,
    pub pitch_keep: bool,
    pub take_sec: f64,
    pub skip_sec: f64,
    pub auto_fit: bool,
    pub auto_fit_tolerance: f64,
    pub use_310_globally: bool,
    pub keep_audio: bool,
    pub skip_existing: bool,
    pub workers: usize,
    pub max_performance: bool,
    pub hybrid_gpu_cpu: bool,
    pub vo_durations: HashMap<usize, f64>,
}

impl Default for CutOptions {
    fn default() -> Self {
        Self {
            encoder: "auto".to_string(),
            crf: 18,
            preset: "medium".to_string(),
            hw_decode: true,
            auto_crop: true,
            crop_box: None,
            aspect_mode: "original".to_string(),
            blur_bg: false,
            mirror: false,
            speed: 1.0,
            pitch_keep: true,
            take_sec: 3.0,
            skip_sec: 10.0,
            auto_fit: false,
            auto_fit_tolerance: 0.15,
            use_310_globally: false,
            keep_audio: false,
            skip_existing: true,
            workers: 0,
            max_performance: true,
            hybrid_gpu_cpu: true,
            vo_durations: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutSegmentPlan {
    pub part_number: usize,
    pub file_stem: String,
    pub kind: String,
    pub cut_mode: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub effective_take: f64,
    pub effective_skip: f64,
    pub chunks: Vec<(f64, f64)>,
    pub estimated_output_sec: f64,
    pub output_path: PathBuf,
    pub will_skip: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CutPartState {
    Queued,
    Running,
    Concatenating,
    Done,
    Skipped,
    Failed,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct CutProgress {
    pub file_stem: String,
    pub part_number: usize,
    pub state: CutPartState,
    pub part_pct: f32,
    pub chunk_done: usize,
    pub chunk_total: usize,
    pub completed: usize,
    pub total: usize,
    pub overall_pct: f32,
    pub active_workers: usize,
    pub active_encoder: String,
    pub elapsed_sec: f64,
    pub eta_sec: Option<f64>,
    pub current_file: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct CutBatchSummary {
    pub total_segments: usize,
    pub rendered: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
    pub output_files: Vec<PathBuf>,
    pub active_encoder: String,
    pub elapsed_sec: f64,
}

struct LruMap<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    cap: usize,
}

impl<V: Clone> LruMap<V> {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }
    fn get(&mut self, key: &str) -> Option<V> {
        self.map.get(key).cloned()
    }
    fn insert(&mut self, key: String, val: V) {
        if !self.map.contains_key(&key) {
            if self.order.len() >= self.cap
                && let Some(old) = self.order.pop_front()
            {
                self.map.remove(&old);
            }
            self.order.push_back(key.clone());
        }
        self.map.insert(key, val);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderProfile {
    pub selected: String,
    pub selected_gpu: String,
    pub selected_tier: String,
    pub selected_hwaccel: String,
    pub reason: String,
    pub available: Vec<String>,
    pub benchmarks: HashMap<String, f64>,
    pub gpus: Vec<GpuAdapterInfo>,
}

static GPU_CACHE: LazyLock<Mutex<Option<Vec<GpuAdapterInfo>>>> = LazyLock::new(|| Mutex::new(None));
static PROFILE_CACHE: LazyLock<Mutex<HashMap<String, EncoderProfile>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static HWDEC_CACHE: LazyLock<Mutex<LruMap<Option<String>>>> =
    LazyLock::new(|| Mutex::new(LruMap::new(128)));
static PROBE_CACHE: LazyLock<Mutex<LruMap<VideoInfo>>> =
    LazyLock::new(|| Mutex::new(LruMap::new(512)));
static CROP_CACHE: LazyLock<Mutex<LruMap<Option<String>>>> =
    LazyLock::new(|| Mutex::new(LruMap::new(256)));
static CROPDETECT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"crop=(\d+):(\d+):(\d+):(\d+)").expect("valid CROPDETECT_RE"));

pub fn clear_hardware_caches() {
    if let Ok(mut g) = GPU_CACHE.lock() {
        *g = None;
    }
    if let Ok(mut g) = PROFILE_CACHE.lock() {
        g.clear();
    }
    if let Ok(mut g) = HWDEC_CACHE.lock() {
        *g = LruMap::new(128);
    }
}

fn file_cache_key(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(format!(
        "{}|{}|{}",
        path.to_string_lossy().to_ascii_lowercase(),
        mtime,
        meta.len()
    ))
}

pub fn find_binary(name: &str, project_root: Option<&Path>) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    for env_key in ["JIMAT_FFMPEG", "FFMPEG_PATH", "IMAGEIO_FFMPEG_EXE"] {
        if name == "ffmpeg"
            && let Ok(val) = std::env::var(env_key)
        {
            let p = PathBuf::from(val);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    let mut local_candidates = Vec::new();
    let mut push_bundle_dirs = |base: &Path| {
        local_candidates.push(base.join("ffmpeg").join("bin").join(&exe_name));
        local_candidates.push(base.join("tools").join("ffmpeg").join("bin").join(&exe_name));
        local_candidates.push(base.join("ffmpeg").join(&exe_name));
        local_candidates.push(base.join("tools").join(&exe_name));
        local_candidates.push(base.join("bin").join(&exe_name));
        local_candidates.push(base.join(&exe_name));
    };
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        push_bundle_dirs(exe_dir);
    }
    if let Some(root) = project_root {
        push_bundle_dirs(root);
        // imageio-ffmpeg bundled binary di .venv
        for venv_dir in [
            root.join("app").join(".venv"),
            root.join(".venv"),
            root.parent()
                .map(|p| p.join("JIMAT").join("app").join(".venv"))
                .unwrap_or_default(),
        ] {
            let pkg_bin = venv_dir
                .join("Lib")
                .join("site-packages")
                .join("imageio_ffmpeg")
                .join("binaries");
            if pkg_bin.is_dir()
                && let Ok(entries) = fs::read_dir(&pkg_bin)
            {
                for ent in entries.filter_map(|e| e.ok()) {
                    let fname = ent.file_name().to_string_lossy().to_ascii_lowercase();
                    if fname.starts_with(name) && fname.ends_with(".exe") {
                        local_candidates.push(ent.path());
                    }
                }
            }
            local_candidates.push(venv_dir.join("Scripts").join(&exe_name));
        }
    }

    for cand in local_candidates {
        if cand.is_file() {
            return Some(cand);
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(&exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn find_ffmpeg(project_root: Option<&Path>) -> Option<PathBuf> {
    find_binary("ffmpeg", project_root)
}

pub fn find_ffprobe(project_root: Option<&Path>) -> Option<PathBuf> {
    find_binary("ffprobe", project_root).or_else(|| {
        find_ffmpeg(project_root)
            .and_then(|ff| ff.parent().map(|p| p.join(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" })))
            .filter(|p| p.is_file())
    })
}

fn vendor_priority(vendor: &str) -> u8 {
    match vendor {
        "nvidia" => 0,
        "amd" => 1,
        "intel" => 2,
        _ => 3,
    }
}

pub fn sort_gpu_adapters(adapters: &mut [GpuAdapterInfo]) {
    adapters.sort_by_key(|a| {
        (
            a.tier,
            vendor_priority(&a.vendor),
            std::cmp::Reverse(a.vram_bytes),
        )
    });
}

fn push_dedup_adapter(adapters: &mut Vec<GpuAdapterInfo>, info: GpuAdapterInfo) {
    let key_name = info.name.trim().to_ascii_lowercase();
    if let Some(existing) = adapters
        .iter_mut()
        .find(|a| a.name.trim().to_ascii_lowercase() == key_name && a.vendor == info.vendor)
    {
        if info.vram_bytes > existing.vram_bytes {
            *existing = info;
        }
        return;
    }
    adapters.push(info);
}

#[cfg(windows)]
fn detect_gpu_adapters_dxgi() -> Vec<GpuAdapterInfo> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };

    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };

    let mut idx: u32 = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(idx) } {
        idx += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
            continue;
        }
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end])
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let compat_hint = match desc.VendorId {
            0x10DE => "NVIDIA",
            0x1002 => "AMD",
            0x8086 => "Intel",
            _ => "",
        };
        let vram = desc.DedicatedVideoMemory.min(i64::MAX as usize) as i64;
        if let Some(cls) = classify_gpu(&name, Some(compat_hint), Some(vram)) {
            push_dedup_adapter(
                &mut out,
                GpuAdapterInfo {
                    name: cls.name,
                    vendor: cls.vendor,
                    tier: cls.tier,
                    tier_label: cls.tier_label,
                    encoder: cls.encoder,
                    hwaccel: cls.hwaccel,
                    vram_bytes: cls.vram_bytes,
                },
            );
        }
    }
    out
}

#[cfg(not(windows))]
fn detect_gpu_adapters_dxgi() -> Vec<GpuAdapterInfo> {
    Vec::new()
}

pub fn detect_gpu_adapters(force_refresh: bool) -> Vec<GpuAdapterInfo> {
    if !force_refresh
        && let Ok(guard) = GPU_CACHE.lock()
        && let Some(ref cached) = *guard
    {
        return cached.clone();
    }

    let mut adapters = detect_gpu_adapters_dxgi();

    #[cfg(windows)]
    if adapters.is_empty() {
        let ps = "$ErrorActionPreference='SilentlyContinue'; Get-CimInstance Win32_VideoController | Select-Object Name,AdapterCompatibility,AdapterRAM,PNPDeviceID,Status | ConvertTo-Json -Compress";
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps])
            .creation_flags(CREATE_NO_WINDOW);
        if let Ok(out) = cmd.output() {
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !raw.is_empty()
                && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            {
                let items: Vec<&Value> = if let Some(arr) = parsed.as_array() {
                    arr.iter().collect()
                } else {
                    vec![&parsed]
                };
                for item in items {
                    let status = item
                        .get("Status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("OK")
                        .trim()
                        .to_ascii_uppercase();
                    if !status.is_empty() && status != "OK" && status != "UNKNOWN" {
                        continue;
                    }
                    let name = item.get("Name").and_then(|v| v.as_str()).unwrap_or("");
                    let mut compat = item
                        .get("AdapterCompatibility")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if compat.trim().is_empty() {
                        let pnp = item
                            .get("PNPDeviceID")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_ascii_uppercase();
                        if pnp.contains("VEN_10DE") {
                            compat = "NVIDIA".to_string();
                        } else if pnp.contains("VEN_1002") {
                            compat = "AMD".to_string();
                        } else if pnp.contains("VEN_8086") {
                            compat = "Intel".to_string();
                        }
                    }
                    let vram = item
                        .get("AdapterRAM")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if let Some(cls) = classify_gpu(name, Some(&compat), Some(vram)) {
                        push_dedup_adapter(
                            &mut adapters,
                            GpuAdapterInfo {
                                name: cls.name,
                                vendor: cls.vendor,
                                tier: cls.tier,
                                tier_label: cls.tier_label,
                                encoder: cls.encoder,
                                hwaccel: cls.hwaccel,
                                vram_bytes: cls.vram_bytes,
                            },
                        );
                    }
                }
            }
        }
    }

    sort_gpu_adapters(&mut adapters);
    if let Ok(mut guard) = GPU_CACHE.lock() {
        *guard = Some(adapters.clone());
    }
    adapters
}

pub fn hwaccel_candidates_for_encoder(encoder: &str) -> &'static [&'static str] {
    if !cfg!(windows) {
        return &[];
    }
    match encoder.trim().to_ascii_lowercase().as_str() {
        "h264_nvenc" => &["cuda", "d3d11va", "dxva2"],
        "h264_amf" | "h264_qsv" => &["d3d11va", "dxva2"],
        _ => &[],
    }
}

pub fn probe_encoder_fps(ffmpeg: &Path, encoder: &str) -> Option<f64> {
    let mut args = vec![
        "-nostdin".to_string(),
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "testsrc2=size=1280x720:rate=30:duration=1.0".to_string(),
        "-frames:v".to_string(),
        "30".to_string(),
    ];
    args.extend(video_encode_args(Some(encoder), 23, Some("fast"), None));
    args.extend(["-f".to_string(), "null".to_string(), "-".to_string()]);

    let started = Instant::now();
    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().ok()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let elapsed = started.elapsed().as_secs_f64().max(0.01);
                return Some(((30.0 / elapsed) * 10.0).round() / 10.0);
            }
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(10) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn probe_hw_decoder_for_video(
    ffmpeg: &Path,
    video_path: &Path,
    encoder: &str,
    vf_chain: Option<&str>,
) -> Option<String> {
    let candidates = hwaccel_candidates_for_encoder(encoder);
    if candidates.is_empty() || !video_path.is_file() {
        return None;
    }
    let cache_key = file_cache_key(video_path).map(|fk| {
        format!(
            "{fk}|{}|{}",
            encoder.trim().to_ascii_lowercase(),
            vf_chain.unwrap_or("")
        )
    });
    if let Some(ref key) = cache_key
        && let Ok(mut guard) = HWDEC_CACHE.lock()
        && let Some(hit) = guard.get(key)
    {
        return hit;
    }

    let mut chosen: Option<String> = None;
    for &hw in candidates {
        let mut args = vec![
            "-nostdin".to_string(),
            "-y".to_string(),
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-hwaccel".to_string(),
            hw.to_string(),
            "-ss".to_string(),
            "0".to_string(),
            "-i".to_string(),
            video_path.to_string_lossy().to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
        ];
        if let Some(vf) = vf_chain {
            args.push("-vf".to_string());
            args.push(vf.to_string());
        }
        args.extend(["-f".to_string(), "null".to_string(), "-".to_string()]);

        let started = Instant::now();
        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        if let Ok(mut child) = cmd.spawn() {
            let ok = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break st.success(),
                    Ok(None) => {
                        if started.elapsed() > Duration::from_secs(8) {
                            let _ = child.kill();
                            let _ = child.wait();
                            break false;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                }
            };
            if ok {
                chosen = Some(hw.to_string());
                break;
            }
        }
    }

    if let Some(key) = cache_key
        && let Ok(mut guard) = HWDEC_CACHE.lock()
    {
        guard.insert(key, chosen.clone());
    }
    chosen
}

pub fn detect_encoder_profile(project_root: Option<&Path>, force_refresh: bool) -> EncoderProfile {
    if force_refresh {
        clear_hardware_caches();
    }

    let ffmpeg_opt = find_ffmpeg(project_root);
    let cache_key = ffmpeg_opt
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "__no_ffmpeg__".to_string());

    if !force_refresh
        && let Ok(guard) = PROFILE_CACHE.lock()
        && let Some(hit) = guard.get(&cache_key)
    {
        return hit.clone();
    }

    let adapters = detect_gpu_adapters(force_refresh);
    let Some(ffmpeg) = ffmpeg_opt else {
        return EncoderProfile {
            selected: "libx264".to_string(),
            selected_gpu: "CPU".to_string(),
            selected_tier: "CPU".to_string(),
            selected_hwaccel: String::new(),
            reason: "FFmpeg belum ditemukan; fallback ke CPU libx264".to_string(),
            available: vec!["libx264".to_string()],
            benchmarks: HashMap::new(),
            gpus: adapters,
        };
    };

    let mut enc_cmd = Command::new(&ffmpeg);
    enc_cmd.args(["-hide_banner", "-encoders"]);
    #[cfg(windows)]
    enc_cmd.creation_flags(CREATE_NO_WINDOW);
    let listed = enc_cmd
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    let mut best_by_enc: HashMap<String, GpuAdapterInfo> = HashMap::new();
    for ad in &adapters {
        if matches!(ad.encoder.as_str(), "h264_nvenc" | "h264_amf" | "h264_qsv") {
            let replace = best_by_enc
                .get(&ad.encoder)
                .is_none_or(|prev| ad.tier < prev.tier || (ad.tier == prev.tier && ad.vram_bytes > prev.vram_bytes));
            if replace {
                best_by_enc.insert(ad.encoder.clone(), ad.clone());
            }
        }
    }

    let mut tier1_order: Vec<String> = Vec::new();
    let mut tier2_order: Vec<String> = Vec::new();
    // Urutkan sesuai prioritas adapter terdeteksi terlebih dahulu (dGPU Tier 1 lalu iGPU Tier 2)
    for ad in &adapters {
        let enc = &ad.encoder;
        if matches!(enc.as_str(), "h264_nvenc" | "h264_amf" | "h264_qsv")
            && listed.contains(enc.as_str())
        {
            if ad.tier <= 1 {
                if !tier1_order.contains(enc) {
                    tier1_order.push(enc.clone());
                }
            } else if !tier1_order.contains(enc) && !tier2_order.contains(enc) {
                tier2_order.push(enc.clone());
            }
        }
    }
    if adapters.is_empty() {
        for hw in ["h264_nvenc", "h264_amf", "h264_qsv"] {
            if listed.contains(hw) {
                tier2_order.push(hw.to_string());
            }
        }
    }

    let probe_candidates: Vec<String> = tier1_order
        .iter()
        .chain(tier2_order.iter())
        .cloned()
        .collect();
    let probe_results: Vec<(String, Option<f64>)> = probe_candidates
        .par_iter()
        .map(|enc| (enc.clone(), probe_encoder_fps(&ffmpeg, enc)))
        .collect();

    let mut benchmarks: HashMap<String, f64> = HashMap::new();
    let mut available: Vec<String> = Vec::new();
    for (enc, fps_opt) in probe_results {
        if let Some(fps) = fps_opt {
            benchmarks.insert(enc.clone(), fps);
            available.push(enc);
        }
    }
    if !available.contains(&"libx264".to_string()) {
        available.push("libx264".to_string());
    }

    let mut selected = "libx264".to_string();
    let mut selected_gpu = "CPU".to_string();
    let mut selected_tier = "CPU".to_string();
    let mut reason = "Tidak ada GPU encoder lolos uji; memakai CPU (libx264)".to_string();

    if let Some(t1) = tier1_order.iter().find(|e| benchmarks.contains_key(*e)) {
        let fps = benchmarks[t1];
        selected = t1.clone();
        if let Some(ad) = best_by_enc.get(t1) {
            selected_gpu = ad.name.clone();
            selected_tier = ad.tier_label.clone();
        } else {
            selected_gpu = t1.to_ascii_uppercase();
            selected_tier = "GPU Dedikasi".to_string();
        }
        reason = format!("{selected_tier}: {selected_gpu} (~{fps:.0} fps)");
    } else {
        let igpu_ok: Vec<&String> = tier2_order
            .iter()
            .filter(|e| benchmarks.contains_key(*e))
            .collect();
        if let Some(&best_igpu) = igpu_ok.iter().max_by(|a, b| {
            benchmarks[**a]
                .partial_cmp(&benchmarks[**b])
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            let igpu_fps = benchmarks[best_igpu];
            let cpu_fps = probe_encoder_fps(&ffmpeg, "libx264");
            if let Some(cf) = cpu_fps {
                benchmarks.insert("libx264".to_string(), cf);
            }
            let ad_opt = best_by_enc.get(best_igpu);
            let gpu_name = ad_opt
                .map(|a| a.name.clone())
                .unwrap_or_else(|| best_igpu.to_ascii_uppercase());
            if igpu_fps >= 25.0 && cpu_fps.is_none_or(|cf| igpu_fps >= cf * 0.85) {
                selected = best_igpu.clone();
                selected_gpu = gpu_name.clone();
                selected_tier = ad_opt
                    .map(|a| a.tier_label.clone())
                    .unwrap_or_else(|| "iGPU".to_string());
                reason = format!("{selected_tier}: {gpu_name} (~{igpu_fps:.0} fps)");
            } else {
                let cpu_note = cpu_fps
                    .map(|cf| format!(" vs CPU ~{cf:.0} fps"))
                    .unwrap_or_default();
                reason = format!(
                    "iGPU {gpu_name} (~{igpu_fps:.0} fps{cpu_note}) lebih lambat; otomatis CPU libx264"
                );
            }
        }
    }

    let selected_hwaccel = hwaccel_candidates_for_encoder(&selected)
        .first()
        .copied()
        .unwrap_or("")
        .to_string();

    let profile = EncoderProfile {
        selected,
        selected_gpu,
        selected_tier,
        selected_hwaccel,
        reason,
        available,
        benchmarks,
        gpus: adapters,
    };
    if let Ok(mut guard) = PROFILE_CACHE.lock() {
        guard.insert(cache_key, profile.clone());
    }
    profile
}

pub fn resolve_encoder_from_profile(requested: &str, profile: &EncoderProfile) -> (String, Option<String>) {
    let req = requested.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("auto") {
        return (profile.selected.clone(), None);
    }
    let req_low = req.to_ascii_lowercase();
    if req_low == "libx264" {
        return ("libx264".to_string(), None);
    }
    if let Some(found) = profile
        .available
        .iter()
        .find(|e| e.eq_ignore_ascii_case(&req_low))
    {
        return (found.clone(), None);
    }
    (
        profile.selected.clone(),
        Some(format!(
            "Encoder '{req}' tidak tersedia di GPU saat ini; otomatis dialihkan ke '{}'.",
            profile.selected
        )),
    )
}

pub fn pick_best_encoder(requested: &str, project_root: Option<&Path>) -> String {
    let profile = detect_encoder_profile(project_root, false);
    let (enc, healed) = resolve_encoder_from_profile(requested, &profile);
    if let Some(msg) = healed {
        log_warn("VIDEO_CUTTER", &msg);
    }
    enc
}

pub fn get_recommended_workers(
    encoder: &str,
    requested: usize,
    max_performance: bool,
    hybrid_gpu_cpu: bool,
) -> usize {
    if requested > 0 {
        return requested.clamp(1, 16);
    }
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let is_gpu = encoder.contains("nvenc") || encoder.contains("amf") || encoder.contains("qsv");
    if is_gpu {
        if hybrid_gpu_cpu && max_performance {
            (cpus * 3 / 4).clamp(4, 12)
        } else if max_performance {
            6.min(cpus).max(2)
        } else {
            4.min(cpus).max(2)
        }
    } else if max_performance {
        (cpus * 2 / 3).clamp(4, 12)
    } else {
        (cpus / 3).clamp(2, 4)
    }
}

pub fn max_gpu_slots(encoder: &str) -> usize {
    if encoder.contains("nvenc") {
        5
    } else if encoder.contains("amf") || encoder.contains("qsv") {
        4
    } else {
        0
    }
}

pub fn max_gpu_slots_adaptive(encoder: &str, profile: &EncoderProfile) -> usize {
    let base = max_gpu_slots(encoder);
    if base == 0 {
        return 0;
    }
    if let Some(ad) = profile.gpus.iter().find(|g| g.encoder == encoder) {
        if ad.tier >= 2 {
            return 2;
        }
        if ad.vram_bytes > 0 && ad.vram_bytes < 4_500_000_000 {
            return if encoder.contains("nvenc") { 3 } else { 2 };
        }
    }
    base
}

pub fn probe_video_info(video_path: &Path, project_root: Option<&Path>) -> Option<VideoInfo> {
    let key = file_cache_key(video_path)?;
    if let Ok(mut guard) = PROBE_CACHE.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit);
    }

    let ffprobe = find_ffprobe(project_root)?;
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        &video_path.to_string_lossy(),
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let data: Value = serde_json::from_slice(&out.stdout).ok()?;
    let fmt = data.get("format")?;
    let streams = data.get("streams").and_then(|s| s.as_array())?;
    let v_stream = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some("video"))?;
    let a_stream = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some("audio"));

    let duration = fmt
        .get("duration")
        .or_else(|| v_stream.get("duration"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok());

    let fps_str = v_stream
        .get("r_frame_rate")
        .and_then(|v| v.as_str())
        .unwrap_or("30/1");
    let fps = if let Some((n, d)) = fps_str.split_once('/') {
        let nf: f64 = n.parse().unwrap_or(30.0);
        let df: f64 = d.parse().unwrap_or(1.0);
        if df > 0.0 { nf / df } else { 30.0 }
    } else {
        fps_str.parse().unwrap_or(30.0)
    };

    let info = VideoInfo {
        duration,
        width: v_stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        height: v_stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        fps: (fps * 1000.0).round() / 1000.0,
        codec: v_stream
            .get("codec_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        has_audio: a_stream.is_some(),
    };

    if let Ok(mut guard) = PROBE_CACHE.lock() {
        guard.insert(key, info.clone());
    }
    Some(info)
}

pub fn detect_crop_box(video_path: &Path, project_root: Option<&Path>) -> Option<String> {
    let key = file_cache_key(video_path)?;
    if let Ok(mut guard) = CROP_CACHE.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit;
    }

    let ffmpeg = find_ffmpeg(project_root)?;
    let info = probe_video_info(video_path, project_root);
    let dur = info.as_ref().and_then(|i| i.duration).unwrap_or(5.0);
    let full_w = info.as_ref().map(|i| i.width as i32).unwrap_or(0);
    let full_h = info.as_ref().map(|i| i.height as i32).unwrap_or(0);

    let sample_points: Vec<(f64, f64)> = if dur >= 10.0 {
        vec![(dur * 0.15, 0.8), (dur * 0.40, 0.8), (dur * 0.70, 0.8)]
    } else if dur >= 3.0 {
        vec![(dur * 0.20, 0.6), (dur * 0.60, 0.6)]
    } else if dur < 1.5 {
        vec![(0.0, dur.clamp(0.2, 0.5))]
    } else {
        vec![(0.5, 0.6)]
    };

    let boxes: Vec<(i32, i32, i32, i32)> = sample_points
        .par_iter()
        .flat_map_iter(|&(seek, probe_dur)| {
            let mut found = Vec::new();
            let mut cmd = Command::new(&ffmpeg);
            cmd.args([
                "-nostdin",
                "-hide_banner",
                "-ss",
                &format!("{seek:.3}"),
                "-i",
                &video_path.to_string_lossy(),
                "-t",
                &format!("{probe_dur:.3}"),
                "-vf",
                "cropdetect=24:16:0",
                "-f",
                "null",
                "-",
            ]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            if let Ok(out) = cmd.output() {
                let err = String::from_utf8_lossy(&out.stderr);
                for caps in CROPDETECT_RE.captures_iter(&err) {
                    if let (Ok(w), Ok(h), Ok(x), Ok(y)) = (
                        caps[1].parse::<i32>(),
                        caps[2].parse::<i32>(),
                        caps[3].parse::<i32>(),
                        caps[4].parse::<i32>(),
                    ) && w >= 64
                        && h >= 64
                    {
                        found.push((w, h, x, y));
                    }
                }
            }
            found
        })
        .collect();

    let result = if boxes.is_empty() {
        None
    } else {
        let min_x = boxes.iter().map(|b| b.2).min().unwrap_or(0);
        let min_y = boxes.iter().map(|b| b.3).min().unwrap_or(0);
        let max_r = boxes.iter().map(|b| b.2 + b.0).max().unwrap_or(full_w);
        let max_b = boxes.iter().map(|b| b.3 + b.1).max().unwrap_or(full_h);
        let cw = ((max_r - min_x) / 2) * 2;
        let ch = ((max_b - min_y) / 2) * 2;
        if cw < 64
            || ch < 64
            || (full_w > 0 && full_h > 0 && cw >= full_w - 8 && ch >= full_h - 8)
        {
            None
        } else {
            Some(format!("{cw}:{ch}:{min_x}:{min_y}"))
        }
    };

    if let Ok(mut guard) = CROP_CACHE.lock() {
        guard.insert(key, result.clone());
    }
    result
}

pub fn extract_preview_frame(
    video_path: &Path,
    seek_sec: f64,
    dest_png: &Path,
    project_root: Option<&Path>,
) -> Result<PathBuf, String> {
    let ffmpeg = find_ffmpeg(project_root)
        .ok_or_else(|| "FFmpeg tidak ditemukan untuk membuat preview frame.".to_string())?;
    if let Some(parent) = dest_png.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-ss",
        &format!("{:.3}", seek_sec.max(0.0)),
        "-i",
        &video_path.to_string_lossy(),
        "-frames:v",
        "1",
        "-vf",
        "scale=480:-2",
        &dest_png.to_string_lossy(),
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd
        .output()
        .map_err(|e| format!("Gagal menjalankan FFmpeg preview: {e}"))?;
    if !out.status.success() || !dest_png.is_file() {
        return Err(format!(
            "FFmpeg preview gagal: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(dest_png.to_path_buf())
}

pub fn compute_310_chunks(
    start_sec: f64,
    end_sec: f64,
    take_sec: f64,
    skip_sec: f64,
) -> Vec<(f64, f64)> {
    if !start_sec.is_finite()
        || !end_sec.is_finite()
        || !take_sec.is_finite()
        || !skip_sec.is_finite()
    {
        return Vec::new();
    }
    let s = start_sec.max(0.0);
    let e = end_sec.max(s);
    if e <= s {
        return Vec::new();
    }
    let take = take_sec.max(0.2);
    let skip = skip_sec.max(0.0);
    let step = take + skip;
    if step <= 0.0 || !step.is_finite() {
        return vec![(s, e)];
    }

    let mut chunks = Vec::new();
    let mut cursor = s;
    let mut guard = 0usize;
    while cursor < e - 0.05 && guard < 10_000 {
        let chunk_end = (cursor + take).min(e);
        if chunk_end - cursor >= 0.15 {
            chunks.push((cursor, chunk_end));
        }
        let next = cursor + step;
        if next <= cursor {
            break;
        }
        cursor = next;
        guard += 1;
    }
    if chunks.is_empty() {
        chunks.push((s, (s + take).min(e)));
    }
    chunks
}

pub fn compute_autofit_take_skip(
    seg_dur: f64,
    target_vo_dur: f64,
    base_take: f64,
    base_skip: f64,
    _tolerance: f64,
) -> (f64, f64) {
    if seg_dur <= 0.0 || target_vo_dur <= 0.0 {
        return (base_take, base_skip);
    }
    if seg_dur <= target_vo_dur * 1.15 {
        return (seg_dur, 0.0);
    }
    let take = base_take.clamp(1.2, 6.0);
    let mut low = 0.0_f64;
    let mut high = (seg_dur * 2.0).max(12.0);
    let mut best_skip = base_skip;
    let mut best_diff = f64::MAX;

    for _ in 0..24 {
        let mid = 0.5 * (low + high);
        let chunks = compute_310_chunks(0.0, seg_dur, take, mid);
        let out_dur: f64 = chunks.iter().map(|(a, b)| b - a).sum();
        let diff = (out_dur - target_vo_dur).abs();
        if diff < best_diff {
            best_diff = diff;
            best_skip = mid;
        }
        if out_dur > target_vo_dur {
            low = mid;
        } else {
            high = mid;
        }
    }
    (take, (best_skip * 10.0).round() / 10.0)
}

pub fn sanitize_crop_box(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 4 {
        return None;
    }
    let nums: Vec<u32> = parts
        .iter()
        .map(|p| {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(());
            }
            p.parse::<u32>().map_err(|_| ())
        })
        .collect::<Result<Vec<u32>, ()>>()
        .ok()?;
    if nums[0] < 16 || nums[1] < 16 {
        return None;
    }
    Some(format!("{}:{}:{}:{}", nums[0], nums[1], nums[2], nums[3]))
}

pub fn build_visual_filter_chain(
    crop_box: Option<&str>,
    aspect_mode: &str,
    blur_bg: bool,
    mirror: bool,
    speed: f64,
) -> Option<String> {
    let mut filters = Vec::new();
    if let Some(c) = crop_box
        && let Some(safe_crop) = sanitize_crop_box(c)
    {
        filters.push(format!("crop={safe_crop}"));
    }
    if mirror {
        filters.push("hflip".to_string());
    }

    let target_dims = match aspect_mode {
        "9:16" => Some((1080, 1920)),
        "16:9" => Some((1920, 1080)),
        "1:1" => Some((1080, 1080)),
        "4:5" => Some((1080, 1350)),
        _ => None,
    };

    if let Some((tw, th)) = target_dims {
        if blur_bg {
            let fg_prefix = if filters.is_empty() {
                String::new()
            } else {
                format!("{},", filters.join(","))
            };
            filters.clear();
            let mut chain = format!(
                "{fg_prefix}split=2[fg_src][bg_src];\
                [bg_src]scale={tw}:{th}:force_original_aspect_ratio=increase,crop={tw}:{th},boxblur=20:5[bg];\
                [fg_src]scale={tw}:{th}:force_original_aspect_ratio=decrease[fg];\
                [bg][fg]overlay=(W-w)/2:(H-h)/2,setsar=1"
            );
            if (speed - 1.0).abs() > 0.01 {
                let pts = 1.0 / speed.clamp(0.5, 2.5);
                chain.push_str(&format!(",setpts={pts:.4}*PTS"));
            }
            return Some(chain);
        } else {
            filters.push(format!(
                "scale={tw}:{th}:force_original_aspect_ratio=decrease,pad={tw}:{th}:(ow-iw)/2:(oh-ih)/2:black,setsar=1"
            ));
        }
    }

    if (speed - 1.0).abs() > 0.01 {
        let pts = 1.0 / speed.clamp(0.5, 2.5);
        filters.push(format!("setpts={pts:.4}*PTS"));
    }

    if filters.is_empty() {
        None
    } else {
        Some(filters.join(","))
    }
}

pub fn build_cut_plan(
    segments: &[TimestampSegment],
    output_dir: &Path,
    video_duration: Option<f64>,
    opts: &CutOptions,
) -> Vec<CutSegmentPlan> {
    let mut plan = Vec::new();
    for seg in segments {
        if !seg.is_active() {
            continue;
        }
        let s = seg.start_sec.max(0.0);
        let mut e = seg.end_sec.max(s + 0.2);
        if let Some(vdur) = video_duration {
            e = e.min(vdur);
        }
        let seg_dur = (e - s).max(0.0);
        let use_310 = (opts.use_310_globally || seg.cut_mode == "310") && seg.kind != "visual_gap";

        let (eff_take, eff_skip) = if use_310 {
            if opts.auto_fit
                && let Some(&vo_dur) = opts.vo_durations.get(&seg.part_number)
                && vo_dur > 0.5
            {
                compute_autofit_take_skip(
                    seg_dur,
                    vo_dur,
                    opts.take_sec,
                    opts.skip_sec,
                    opts.auto_fit_tolerance,
                )
            } else {
                (opts.take_sec, opts.skip_sec)
            }
        } else {
            (seg_dur, 0.0)
        };

        let chunks = if use_310 {
            compute_310_chunks(s, e, eff_take, eff_skip)
        } else {
            vec![(s, e)]
        };

        let est_out = chunks.iter().map(|(a, b)| (b - a) / opts.speed.clamp(0.5, 2.5)).sum();
        let out_path = output_dir.join(format!("{}.mp4", seg.file_stem()));
        let will_skip = opts.skip_existing && out_path.is_file();

        plan.push(CutSegmentPlan {
            part_number: seg.part_number,
            file_stem: seg.file_stem(),
            kind: seg.kind.clone(),
            cut_mode: if use_310 { "310".to_string() } else { "full".to_string() },
            start_sec: s,
            end_sec: e,
            effective_take: eff_take,
            effective_skip: eff_skip,
            chunks,
            estimated_output_sec: est_out,
            output_path: out_path,
            will_skip,
        });
    }
    plan
}

pub fn parse_ffmpeg_progress_line(line: &str) -> Option<f64> {
    let trimmed = line.trim();
    if let Some(val) = trimmed.strip_prefix("out_time_us=") {
        if val == "N/A" {
            return None;
        }
        return val
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|us| us / 1_000_000.0);
    }
    if let Some(val) = trimmed.strip_prefix("out_time_ms=") {
        if val == "N/A" {
            return None;
        }
        // FFmpeg historical quirk: out_time_ms is microseconds on most builds, wait:
        // we parse out_time_us first above; if only out_time_ms exists without out_time_us,
        // treat >= 1000 as microseconds in modern ffmpeg builds or seconds otherwise.
        return val
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|us| us / 1_000_000.0);
    }
    if let Some(val) = trimmed.strip_prefix("out_time=") {
        if val == "N/A" {
            return None;
        }
        let mut parts = val.split(':');
        let h: f64 = parts.next()?.parse().ok()?;
        let m: f64 = parts.next()?.parse().ok()?;
        let s: f64 = parts.next()?.parse().ok()?;
        if h.is_finite() && m.is_finite() && s.is_finite() {
            return Some((h * 3600.0 + m * 60.0 + s).max(0.0));
        }
    }
    None
}

pub fn run_ffmpeg_with_watchdog(
    ffmpeg_bin: &Path,
    args: &[String],
    stop_flag: &AtomicBool,
    stall_timeout_sec: u64,
) -> Result<(), String> {
    run_ffmpeg_with_progress(
        ffmpeg_bin,
        args,
        0.0,
        true,
        stop_flag,
        stall_timeout_sec,
        |_| {},
    )
}

pub fn run_ffmpeg_with_progress<F>(
    ffmpeg_bin: &Path,
    args: &[String],
    expected_dur_sec: f64,
    max_performance: bool,
    stop_flag: &AtomicBool,
    stall_timeout_sec: u64,
    on_frac: F,
) -> Result<(), String>
where
    F: Fn(f32) + Send + Sync,
{
    if stop_flag.load(Ordering::Relaxed) {
        return Err("Dibatalkan oleh pengguna.".to_string());
    }

    let mut full_args = vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
    ];
    full_args.extend(args.iter().cloned());

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(&full_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        let flags = if max_performance {
            CREATE_NO_WINDOW
        } else {
            CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        };
        cmd.creation_flags(flags);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Gagal menjalankan FFmpeg: {e}"))?;

    let last_activity_ms = AtomicU64::new(0);
    let start = Instant::now();
    let stall_ms = stall_timeout_sec.max(15) * 1000;

    std::thread::scope(|scope| {
        let stdout_opt = child.stdout.take();
        let stderr_opt = child.stderr.take();

        let stdout_handle = stdout_opt.map(|out| {
            let act_ref = &last_activity_ms;
            let cb_ref = &on_frac;
            scope.spawn(move || {
                let reader = BufReader::new(out);
                let mut last_emit_frac = -1.0_f32;
                let mut last_emit_at = Instant::now() - Duration::from_secs(1);
                let mut cur_sec = 0.0_f64;

                for line in reader.lines().map_while(Result::ok) {
                    let elapsed = start.elapsed().as_millis() as u64;
                    act_ref.store(elapsed, Ordering::Relaxed);

                    if let Some(sec) = parse_ffmpeg_progress_line(&line) {
                        cur_sec = cur_sec.max(sec);
                        if expected_dur_sec > 0.05 {
                            let frac = ((cur_sec / expected_dur_sec) as f32).clamp(0.0, 0.99);
                            if (frac - last_emit_frac >= 0.02)
                                || last_emit_at.elapsed() >= Duration::from_millis(120)
                            {
                                last_emit_frac = frac;
                                last_emit_at = Instant::now();
                                cb_ref(frac);
                            }
                        }
                    } else if line.trim() == "progress=end" {
                        cb_ref(1.0);
                    }
                }
            })
        });

        let stderr_handle = stderr_opt.map(|err| {
            scope.spawn(move || {
                let mut buf = String::new();
                let mut rdr = BufReader::new(err);
                let _ = std::io::Read::read_to_string(&mut rdr, &mut buf);
                buf
            })
        });

        loop {
            if stop_flag.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Proses FFmpeg dihentikan.".to_string());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    let err_txt = stderr_handle
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    if status.success() {
                        return Ok(());
                    }
                    return Err(format!(
                        "FFmpeg keluar dengan kode {:?}: {}",
                        status.code(),
                        err_txt.trim()
                    ));
                }
                Ok(None) => {
                    let now_ms = start.elapsed().as_millis() as u64;
                    let last_ms = last_activity_ms.load(Ordering::Relaxed);
                    if now_ms.saturating_sub(last_ms) > stall_ms {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "FFmpeg stall (tidak ada progres selama {stall_timeout_sec} detik)."
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("Gagal menunggu proses FFmpeg: {e}"));
                }
            }
        }
    })
}

struct GpuSlotGuard {
    in_use: Option<Arc<AtomicUsize>>,
}

impl GpuSlotGuard {
    fn try_acquire(in_use: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        if limit == 0 {
            return None;
        }
        loop {
            let cur = in_use.load(Ordering::Acquire);
            if cur >= limit {
                return None;
            }
            if in_use
                .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(Self {
                    in_use: Some(Arc::clone(in_use)),
                });
            }
        }
    }

    fn acquire_blocking_dyn(
        in_use: &Arc<AtomicUsize>,
        limit: &AtomicUsize,
        stop_flag: &AtomicBool,
    ) -> Option<Self> {
        loop {
            if stop_flag.load(Ordering::Relaxed) {
                return None;
            }
            let cur_limit = limit.load(Ordering::Acquire);
            if cur_limit == 0 {
                return None;
            }
            if let Some(g) = Self::try_acquire(in_use, cur_limit) {
                return Some(g);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

impl Drop for GpuSlotGuard {
    fn drop(&mut self) {
        if let Some(ref counter) = self.in_use {
            counter.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

struct ActiveWorkerGuard<'a>(&'a AtomicUsize);
impl<'a> ActiveWorkerGuard<'a> {
    fn new(c: &'a AtomicUsize) -> Self {
        c.fetch_add(1, Ordering::AcqRel);
        Self(c)
    }
}
impl Drop for ActiveWorkerGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_single_clip<F>(
    ffmpeg: &Path,
    video_path: &Path,
    start_sec: f64,
    end_sec: f64,
    out_file: &Path,
    encoder: &str,
    hwaccel: Option<&str>,
    opts: &CutOptions,
    vf_chain: Option<&str>,
    threads_per_worker: usize,
    fast_copy: bool,
    stop_flag: &AtomicBool,
    on_frac: F,
) -> Result<(), String>
where
    F: Fn(f32) + Send + Sync,
{
    let dur = (end_sec - start_sec).max(0.15);
    if fast_copy && vf_chain.is_none() && (opts.speed - 1.0).abs() <= 0.01 {
        let mut args = vec![
            "-y".to_string(),
            "-ss".to_string(),
            format!("{start_sec:.3}"),
            "-i".to_string(),
            video_path.to_string_lossy().to_string(),
            "-t".to_string(),
            format!("{dur:.3}"),
            "-c:v".to_string(),
            "copy".to_string(),
        ];
        if opts.keep_audio {
            args.extend(["-c:a".to_string(), "copy".to_string()]);
        } else {
            args.push("-an".to_string());
        }
        args.extend([
            "-movflags".to_string(),
            "+faststart".to_string(),
            out_file.to_string_lossy().to_string(),
        ]);
        return run_ffmpeg_with_progress(
            ffmpeg,
            &args,
            dur,
            opts.max_performance,
            stop_flag,
            120,
            on_frac,
        );
    }

    let mut args = vec!["-y".to_string()];
    if opts.hw_decode
        && let Some(hw) = hwaccel
        && !hw.is_empty()
    {
        args.extend(["-hwaccel".to_string(), hw.to_string()]);
    }
    let expected_out = dur / opts.speed.clamp(0.5, 2.5);
    args.extend([
        "-ss".to_string(),
        format!("{start_sec:.3}"),
        "-i".to_string(),
        video_path.to_string_lossy().to_string(),
        "-t".to_string(),
        format!("{dur:.3}"),
    ]);

    if let Some(vf) = vf_chain {
        args.push("-vf".to_string());
        args.push(vf.to_string());
    }

    if opts.keep_audio {
        if (opts.speed - 1.0).abs() > 0.01 && opts.pitch_keep {
            args.extend([
                "-af".to_string(),
                format!("atempo={:.4}", opts.speed.clamp(0.5, 2.0)),
            ]);
        }
        args.extend([
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "160k".to_string(),
        ]);
    } else {
        args.push("-an".to_string());
    }

    args.extend(video_encode_args(
        Some(encoder),
        opts.crf,
        Some(&opts.preset),
        Some(threads_per_worker as i64),
    ));
    args.extend(["-movflags".to_string(), "+faststart".to_string()]);
    args.push(out_file.to_string_lossy().to_string());

    run_ffmpeg_with_progress(
        ffmpeg,
        &args,
        expected_out,
        opts.max_performance,
        stop_flag,
        120,
        on_frac,
    )
}

pub fn escape_concat_path(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy();
    if s.contains('\n') || s.contains('\r') {
        return Err(format!(
            "Path concat tidak boleh mengandung karakter baris baru: {}",
            p.display()
        ));
    }
    let forward = s.replace('\\', "/");
    Ok(forward.replace('\'', "'\\''"))
}

fn is_gpu_session_limit_err(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("out of memory")
        || low.contains("maximum number")
        || low.contains("openencodesession")
        || low.contains("too many")
        || low.contains("busy")
}

fn is_gpu_fatal_init_err(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("cannot load")
        || low.contains("failed to create")
        || low.contains("no device")
        || low.contains("not supported")
        || low.contains("mfx session")
}

pub fn cut_all_segments<F>(
    video_path: &Path,
    segments: &[TimestampSegment],
    output_dir: &Path,
    opts: &CutOptions,
    project_root: Option<&Path>,
    stop_flag: Arc<AtomicBool>,
    progress_cb: F,
) -> Result<CutBatchSummary, String>
where
    F: Fn(CutProgress) + Send + Sync,
{
    let started = Instant::now();
    let ffmpeg = find_ffmpeg(project_root)
        .ok_or_else(|| "FFmpeg tidak ditemukan. Pastikan FFmpeg terpasang.".to_string())?;
    if !video_path.is_file() {
        return Err(format!(
            "Video sumber tidak ditemukan: {}",
            video_path.display()
        ));
    }
    fs::create_dir_all(output_dir)
        .map_err(|e| format!("Gagal membuat folder output {}: {e}", output_dir.display()))?;

    let info = probe_video_info(video_path, project_root);
    let vdur = info.as_ref().and_then(|i| i.duration);

    let crop_box = if let Some(ref c) = opts.crop_box {
        sanitize_crop_box(c)
    } else if opts.auto_crop {
        detect_crop_box(video_path, project_root).and_then(|c| sanitize_crop_box(&c))
    } else {
        None
    };

    let vf_chain = build_visual_filter_chain(
        crop_box.as_deref(),
        &opts.aspect_mode,
        opts.blur_bg,
        opts.mirror,
        opts.speed,
    );

    let plan = build_cut_plan(segments, output_dir, vdur, opts);
    let total = plan.len();
    if total == 0 {
        return Err("Tidak ada segmen aktif untuk dipotong.".to_string());
    }

    let profile = detect_encoder_profile(project_root, false);
    let (primary_enc, healed_note) = resolve_encoder_from_profile(&opts.encoder, &profile);
    if let Some(msg) = healed_note {
        log_warn("VIDEO_CUTTER", &msg);
    }
    let fallback_gpu_enc = profile
        .available
        .iter()
        .find(|e| *e != "libx264" && *e != &primary_enc)
        .cloned();
    let chosen_enc = Mutex::new(primary_enc.clone());
    let initial_gpu_slots = max_gpu_slots_adaptive(&primary_enc, &profile);
    let dynamic_gpu_slots = Arc::new(AtomicUsize::new(initial_gpu_slots));
    let active_gpu_segments = Arc::new(AtomicUsize::new(0));
    let gpu_in_use = Arc::new(AtomicUsize::new(0));

    let probed_hwaccel = if opts.hw_decode && primary_enc != "libx264" {
        probe_hw_decoder_for_video(&ffmpeg, video_path, &primary_enc, vf_chain.as_deref())
    } else {
        None
    };
    let hw_decode_healthy = Arc::new(AtomicBool::new(probed_hwaccel.is_some()));
    let consecutive_gpu_failures = Arc::new(AtomicUsize::new(0));
    let n_workers = get_recommended_workers(
        &primary_enc,
        opts.workers,
        opts.max_performance,
        opts.hybrid_gpu_cpu,
    );
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let tmp_root = output_dir.join(".tmp_jimat_cuts");
    let _ = fs::remove_dir_all(&tmp_root);
    let _ = fs::create_dir_all(&tmp_root);

    let done_counter = Arc::new(AtomicUsize::new(0));
    let rendered_counter = Arc::new(AtomicUsize::new(0));
    let skipped_counter = Arc::new(AtomicUsize::new(0));
    let active_workers = Arc::new(AtomicUsize::new(0));
    let failed_list = Mutex::new(Vec::<String>::new());
    let outputs_list = Mutex::new(Vec::<PathBuf>::new());
    let part_pcts: Mutex<HashMap<String, f32>> = Mutex::new(
        plan.iter()
            .map(|item| (item.file_stem.clone(), 0.0_f32))
            .collect(),
    );

    let emit_progress = |stem: &str,
                         part_number: usize,
                         state: CutPartState,
                         part_pct: f32,
                         chunk_done: usize,
                         chunk_total: usize,
                         enc_label: &str,
                         msg: String| {
        let clamped_pct = part_pct.clamp(0.0, 100.0);
        let overall = if let Ok(mut map) = part_pcts.lock() {
            map.insert(stem.to_string(), clamped_pct);
            let sum: f32 = map.values().sum();
            (sum / total.max(1) as f32).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let elapsed = started.elapsed().as_secs_f64();
        let eta = if overall >= 2.0 && elapsed >= 1.5 && overall < 99.9 {
            Some(elapsed * ((100.0 - overall as f64) / overall as f64))
        } else {
            None
        };
        progress_cb(CutProgress {
            file_stem: stem.to_string(),
            part_number,
            state,
            part_pct: clamped_pct,
            chunk_done,
            chunk_total,
            completed: done_counter.load(Ordering::Relaxed),
            total,
            overall_pct: overall,
            active_workers: active_workers.load(Ordering::Relaxed),
            active_encoder: enc_label.to_string(),
            elapsed_sec: elapsed,
            eta_sec: eta,
            current_file: stem.to_string(),
            message: msg,
        });
    };

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n_workers)
        .build()
        .map_err(|e| format!("Gagal membuat thread pool: {e}"))?;
    let gpu_chunk_pool = rayon::ThreadPoolBuilder::new()
        .num_threads(initial_gpu_slots.clamp(1, 8))
        .build()
        .map_err(|e| format!("Gagal membuat GPU chunk pool: {e}"))?;
    let cpu_chunk_pool = rayon::ThreadPoolBuilder::new()
        .num_threads(cpus.clamp(2, 16))
        .build()
        .map_err(|e| format!("Gagal membuat CPU chunk pool: {e}"))?;

    pool.install(|| {
        plan.par_iter().for_each(|item| {
            if stop_flag.load(Ordering::Relaxed) {
                emit_progress(
                    &item.file_stem,
                    item.part_number,
                    CutPartState::Stopped,
                    0.0,
                    0,
                    item.chunks.len(),
                    &primary_enc,
                    "Dihentikan".to_string(),
                );
                return;
            }
            if item.will_skip {
                skipped_counter.fetch_add(1, Ordering::Relaxed);
                done_counter.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut outs) = outputs_list.lock() {
                    outs.push(item.output_path.clone());
                }
                emit_progress(
                    &item.file_stem,
                    item.part_number,
                    CutPartState::Skipped,
                    100.0,
                    item.chunks.len(),
                    item.chunks.len(),
                    &primary_enc,
                    "Skip (sudah ada)".to_string(),
                );
                return;
            }

            let _worker_guard = ActiveWorkerGuard::new(&active_workers);
            let seg_tmp = item.output_path.with_extension("tmp.mp4");
            let current_global_enc = chosen_enc
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| "libx264".to_string());

            // Routing aman tanpa menahan semaphore encoder sepanjang chunk pool (bebas deadlock):
            // jika hybrid aktif dan active_gpu_segments penuh, alihkan segmen ke CPU libx264.
            let mut _seg_route_guard: Option<GpuSlotGuard> = None;
            let can_fast_copy = item.chunks.len() <= 1
                && item.cut_mode != "310"
                && vf_chain.is_none()
                && (opts.speed - 1.0).abs() <= 0.01;
            let cur_gpu_limit = dynamic_gpu_slots.load(Ordering::Acquire);
            let seg_enc = if can_fast_copy {
                "copy".to_string()
            } else if current_global_enc != "libx264" && cur_gpu_limit > 0 {
                if opts.hybrid_gpu_cpu {
                    if let Some(g) = GpuSlotGuard::try_acquire(&active_gpu_segments, cur_gpu_limit) {
                        _seg_route_guard = Some(g);
                        current_global_enc.clone()
                    } else {
                        "libx264".to_string()
                    }
                } else {
                    _seg_route_guard = GpuSlotGuard::acquire_blocking_dyn(
                        &active_gpu_segments,
                        &dynamic_gpu_slots,
                        &stop_flag,
                    );
                    current_global_enc.clone()
                }
            } else {
                "libx264".to_string()
            };

            let active_hwaccel: Option<String> = if seg_enc == primary_enc
                && opts.hw_decode
                && hw_decode_healthy.load(Ordering::Relaxed)
            {
                probed_hwaccel.clone()
            } else {
                None
            };

            let chunk_total = item.chunks.len().max(1);
            emit_progress(
                &item.file_stem,
                item.part_number,
                CutPartState::Running,
                0.0,
                0,
                chunk_total,
                &seg_enc,
                if can_fast_copy {
                    "Copy Utuh [copy]".to_string()
                } else if chunk_total > 1 {
                    format!("0/{chunk_total} chunk [{seg_enc}]")
                } else {
                    format!("Render UTUH [{seg_enc}]")
                },
            );

            let run_seg_with_enc = |enc: &str, hwaccel_opt: Option<&str>| -> Result<(), String> {
                let fast_copy = enc == "copy";
                let enc_is_gpu =
                    !fast_copy && enc != "libx264" && dynamic_gpu_slots.load(Ordering::Acquire) > 0;
                let threads_per_worker = if enc == "libx264" {
                    let busy = active_workers.load(Ordering::Relaxed).max(1);
                    if opts.max_performance {
                        (cpus / busy).max(2).min(cpus)
                    } else {
                        (cpus / busy.max(2)).max(1)
                    }
                } else {
                    (cpus / n_workers.max(1)).max(1)
                };

                if item.chunks.len() <= 1 {
                    let (s, e) = item.chunks[0];
                    let stem = item.file_stem.clone();
                    let pn = item.part_number;
                    let enc_s = enc.to_string();
                    let _gpu_guard = if enc_is_gpu {
                        GpuSlotGuard::acquire_blocking_dyn(&gpu_in_use, &dynamic_gpu_slots, &stop_flag)
                    } else {
                        None
                    };
                    render_single_clip(
                        &ffmpeg,
                        video_path,
                        s,
                        e,
                        &seg_tmp,
                        enc,
                        hwaccel_opt,
                        opts,
                        vf_chain.as_deref(),
                        threads_per_worker,
                        fast_copy,
                        &stop_flag,
                        move |frac| {
                            let pct = (frac * 98.0).clamp(0.0, 98.0);
                            emit_progress(
                                &stem,
                                pn,
                                CutPartState::Running,
                                pct,
                                if frac >= 0.99 { 1 } else { 0 },
                                1,
                                &enc_s,
                                format!("{pct:.0}% [{enc_s}]"),
                            );
                        },
                    )
                } else {
                    let seg_dir = tmp_root.join(&item.file_stem);
                    let _ = fs::create_dir_all(&seg_dir);
                    let chunk_permille: Vec<AtomicU32> =
                        (0..chunk_total).map(|_| AtomicU32::new(0)).collect();
                    let chunks_finished = AtomicUsize::new(0);
                    let last_emit_ms = AtomicU64::new(0);

                    let emit_chunk_state = || {
                        let sum_permille: u64 = chunk_permille
                            .iter()
                            .map(|a| a.load(Ordering::Relaxed) as u64)
                            .sum();
                        let pct = ((sum_permille as f64 / (chunk_total as f64 * 1000.0)) * 95.0)
                            as f32;
                        let cdone = chunks_finished.load(Ordering::Relaxed);
                        emit_progress(
                            &item.file_stem,
                            item.part_number,
                            CutPartState::Running,
                            pct.clamp(0.0, 95.0),
                            cdone,
                            chunk_total,
                            enc,
                            format!("Chunk {cdone}/{chunk_total} ({pct:.0}%) [{enc}]"),
                        );
                    };

                    // Gunakan pool terpisah untuk GPU vs CPU agar tidak pernah saling memblokir
                    let target_chunk_pool = if enc_is_gpu {
                        &gpu_chunk_pool
                    } else {
                        &cpu_chunk_pool
                    };
                    let chunk_results: Vec<Result<PathBuf, String>> = target_chunk_pool.install(|| {
                        item.chunks
                            .par_iter()
                            .enumerate()
                            .map(|(ci, &(cs, ce))| {
                                if stop_flag.load(Ordering::Relaxed) {
                                    return Err("Dihentikan.".to_string());
                                }
                                let cf = seg_dir.join(format!("c_{ci:03}.mp4"));
                                let _gpu_guard = if enc_is_gpu {
                                    GpuSlotGuard::acquire_blocking_dyn(
                                        &gpu_in_use,
                                        &dynamic_gpu_slots,
                                        &stop_flag,
                                    )
                                } else {
                                    None
                                };
                                let res = render_single_clip(
                                    &ffmpeg,
                                    video_path,
                                    cs,
                                    ce,
                                    &cf,
                                    enc,
                                    hwaccel_opt,
                                    opts,
                                    vf_chain.as_deref(),
                                    threads_per_worker,
                                    false,
                                    &stop_flag,
                                    |frac| {
                                        let pm = ((frac.clamp(0.0, 0.99)) * 1000.0) as u32;
                                        chunk_permille[ci].store(pm, Ordering::Relaxed);
                                        let now_ms = started.elapsed().as_millis() as u64;
                                        let prev = last_emit_ms.load(Ordering::Relaxed);
                                        if now_ms.saturating_sub(prev) >= 120
                                            && last_emit_ms
                                                .compare_exchange(
                                                    prev,
                                                    now_ms,
                                                    Ordering::AcqRel,
                                                    Ordering::Relaxed,
                                                )
                                                .is_ok()
                                        {
                                            emit_chunk_state();
                                        }
                                    },
                                );
                                match res {
                                    Ok(()) => {
                                        chunk_permille[ci].store(1000, Ordering::Relaxed);
                                        chunks_finished.fetch_add(1, Ordering::Relaxed);
                                        emit_chunk_state();
                                        Ok(cf)
                                    }
                                    Err(e) => Err(e),
                                }
                            })
                            .collect()
                    });

                    let mut chunk_files = Vec::with_capacity(chunk_total);
                    for r in chunk_results {
                        match r {
                            Ok(cf) => chunk_files.push(cf),
                            Err(e) => {
                                let _ = fs::remove_dir_all(&seg_dir);
                                return Err(e);
                            }
                        }
                    }

                    emit_progress(
                        &item.file_stem,
                        item.part_number,
                        CutPartState::Concatenating,
                        96.0,
                        chunk_total,
                        chunk_total,
                        enc,
                        format!("Gabung {chunk_total} chunk..."),
                    );

                    let list_txt = seg_dir.join("concat.txt");
                    let mut body = Vec::with_capacity(chunk_files.len());
                    for p in &chunk_files {
                        body.push(format!("file '{}'", escape_concat_path(p)?));
                    }
                    fs::write(&list_txt, body.join("\n")).map_err(|e| e.to_string())?;
                    let concat_args = vec![
                        "-y".to_string(),
                        "-f".to_string(),
                        "concat".to_string(),
                        "-safe".to_string(),
                        "0".to_string(),
                        "-i".to_string(),
                        list_txt.to_string_lossy().to_string(),
                        "-c".to_string(),
                        "copy".to_string(),
                        "-movflags".to_string(),
                        "+faststart".to_string(),
                        seg_tmp.to_string_lossy().to_string(),
                    ];
                    let r = run_ffmpeg_with_progress(
                        &ffmpeg,
                        &concat_args,
                        0.0,
                        opts.max_performance,
                        &stop_flag,
                        90,
                        |_| {},
                    );
                    let _ = fs::remove_dir_all(&seg_dir);
                    r
                }
            };

            // 3-Stage Fallback:
            // Stage 1: (seg_enc, active_hwaccel)
            // Stage 2: jika HW decode gagal -> coba ulang (seg_enc, None) = CPU decode + tetap GPU encode
            // Stage 3: jika GPU encode tetap gagal -> adaptasi slot (bila limit sesi) atau fallback dual-GPU / CPU libx264
            let res = match run_seg_with_enc(&seg_enc, active_hwaccel.as_deref()) {
                Ok(()) => {
                    if seg_enc != "libx264" && seg_enc != "copy" {
                        consecutive_gpu_failures.store(0, Ordering::Relaxed);
                    }
                    Ok(seg_enc.clone())
                }
                Err(first_err) if seg_enc == "copy" && !stop_flag.load(Ordering::Relaxed) => {
                    log_warn(
                        "VIDEO_CUTTER",
                        &format!("Fast copy gagal pada {} ({first_err}), fallback re-encode", item.file_stem),
                    );
                    run_seg_with_enc("libx264", None).map(|_| "libx264".to_string())
                }
                Err(first_err)
                    if seg_enc != "libx264"
                        && seg_enc != "copy"
                        && !stop_flag.load(Ordering::Relaxed) =>
                {
                    let stage2_res: Result<String, String> = if active_hwaccel.is_some() {
                        log_warn(
                            "VIDEO_CUTTER",
                            &format!(
                                "HW decode {:?} gagal pada {} ({}), coba CPU decode + {}",
                                active_hwaccel, item.file_stem, first_err, seg_enc
                            ),
                        );
                        match run_seg_with_enc(&seg_enc, None) {
                            Ok(()) => {
                                hw_decode_healthy.store(false, Ordering::Relaxed);
                                consecutive_gpu_failures.store(0, Ordering::Relaxed);
                                Ok(seg_enc.clone())
                            }
                            Err(s2_err) => Err(s2_err),
                        }
                    } else {
                        Err(first_err)
                    };

                    match stage2_res {
                        Ok(enc_used) => Ok(enc_used),
                        Err(err_txt) => {
                            drop(_seg_route_guard.take());
                            if is_gpu_session_limit_err(&err_txt) {
                                let cur = dynamic_gpu_slots.load(Ordering::Acquire);
                                if cur > 1 {
                                    let _ = dynamic_gpu_slots.compare_exchange(
                                        cur,
                                        cur - 1,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                }
                                log_warn(
                                    "VIDEO_CUTTER",
                                    &format!(
                                        "Batas sesi GPU {} tercapai pada {}; turunkan slot & alihkan part ke libx264 ({})",
                                        seg_enc, item.file_stem, err_txt
                                    ),
                                );
                                run_seg_with_enc("libx264", None).map(|_| "libx264".to_string())
                            } else {
                                let fails = consecutive_gpu_failures.fetch_add(1, Ordering::AcqRel) + 1;
                                let promote_fallback = fails >= 2 || is_gpu_fatal_init_err(&err_txt);
                                let next_enc = fallback_gpu_enc
                                    .clone()
                                    .filter(|alt| alt != &seg_enc)
                                    .unwrap_or_else(|| "libx264".to_string());
                                if promote_fallback
                                    && let Ok(mut g) = chosen_enc.lock()
                                    && *g == seg_enc
                                {
                                    *g = next_enc.clone();
                                    if next_enc == "libx264" {
                                        dynamic_gpu_slots.store(0, Ordering::Release);
                                    }
                                }
                                log_warn(
                                    "VIDEO_CUTTER",
                                    &format!(
                                        "Encoder {} gagal pada {} ({}), fallback ke {}",
                                        seg_enc, item.file_stem, err_txt, next_enc
                                    ),
                                );
                                match run_seg_with_enc(&next_enc, None) {
                                    Ok(()) => Ok(next_enc),
                                    Err(_) if next_enc != "libx264" && !stop_flag.load(Ordering::Relaxed) => {
                                        if let Ok(mut g) = chosen_enc.lock() {
                                            *g = "libx264".to_string();
                                        }
                                        dynamic_gpu_slots.store(0, Ordering::Release);
                                        run_seg_with_enc("libx264", None).map(|_| "libx264".to_string())
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            };

            match res {
                Ok(used_enc) => {
                    if item.output_path.exists() {
                        let _ = fs::remove_file(&item.output_path);
                    }
                    if let Err(e) = fs::rename(&seg_tmp, &item.output_path) {
                        if let Ok(mut f) = failed_list.lock() {
                            f.push(format!("{}: gagal simpan file ({e})", item.file_stem));
                        }
                        done_counter.fetch_add(1, Ordering::Relaxed);
                        emit_progress(
                            &item.file_stem,
                            item.part_number,
                            CutPartState::Failed,
                            0.0,
                            0,
                            chunk_total,
                            &used_enc,
                            format!("Gagal simpan ({e})"),
                        );
                    } else {
                        rendered_counter.fetch_add(1, Ordering::Relaxed);
                        done_counter.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut outs) = outputs_list.lock() {
                            outs.push(item.output_path.clone());
                        }
                        emit_progress(
                            &item.file_stem,
                            item.part_number,
                            CutPartState::Done,
                            100.0,
                            chunk_total,
                            chunk_total,
                            &used_enc,
                            format!("Selesai [{used_enc}]"),
                        );
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&seg_tmp);
                    if stop_flag.load(Ordering::Relaxed) {
                        emit_progress(
                            &item.file_stem,
                            item.part_number,
                            CutPartState::Stopped,
                            0.0,
                            0,
                            chunk_total,
                            &seg_enc,
                            "Dihentikan".to_string(),
                        );
                    } else {
                        if let Ok(mut f) = failed_list.lock() {
                            f.push(format!("{}: {e}", item.file_stem));
                        }
                        done_counter.fetch_add(1, Ordering::Relaxed);
                        emit_progress(
                            &item.file_stem,
                            item.part_number,
                            CutPartState::Failed,
                            0.0,
                            0,
                            chunk_total,
                            &seg_enc,
                            format!("Gagal: {}", e.chars().take(48).collect::<String>()),
                        );
                    }
                }
            }
        });
    });

    let _ = fs::remove_dir_all(&tmp_root);

    let enc_final = chosen_enc
        .into_inner()
        .unwrap_or_else(|_| "libx264".to_string());
    Ok(CutBatchSummary {
        total_segments: total,
        rendered: rendered_counter.load(Ordering::Relaxed),
        skipped: skipped_counter.load(Ordering::Relaxed),
        failed: failed_list.into_inner().unwrap_or_default(),
        output_files: outputs_list.into_inner().unwrap_or_default(),
        active_encoder: enc_final,
        elapsed_sec: started.elapsed().as_secs_f64(),
    })
}
