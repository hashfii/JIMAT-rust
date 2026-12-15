//! Sidecar bridge pool ke `app/engine/tts_worker.py` untuk AI TTS (VoxCPM2 & Draft TTS Edge).
//! Mendukung banyak worker paralel (multithreaded), pemrosesan `[PAUSE:...]` & normalisasi Bahasa
//! Indonesia di Rust, serta pelaporan progress persentase realtime per part.

use crate::crash_guard::{CREATE_NO_WINDOW, log_warn};
use crate::gated_ports::{normalize_tts_text, parse_pause_markers_typed};
use crate::timestamp_engine::TimestampSegment;
use crate::video_cutter::find_ffmpeg;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TTS_STALL_TIMEOUT_SECS: u64 = 300;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const MAX_WORKER_SLOTS: usize = 8;
static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsVoxParams {
    pub reference_audio: Option<String>,
    pub reference_text: Option<String>,
    pub cfg_value: f64,
    pub inference_timesteps: u32,
    pub speed: f64,
    pub normalize: bool,
}

impl Default for TtsVoxParams {
    fn default() -> Self {
        Self {
            reference_audio: None,
            reference_text: None,
            cfg_value: 2.0,
            inference_timesteps: 10,
            speed: 1.0,
            normalize: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsDraftParams {
    pub voice: String,
    pub rate: String,
    pub pitch: String,
}

impl Default for TtsDraftParams {
    fn default() -> Self {
        Self {
            voice: "id-ID-GadisNeural".to_string(),
            rate: "+0%".to_string(),
            pitch: "+0Hz".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum VoiceBatchEvent {
    PartProgress {
        part_number: usize,
        pct: f32,
        message: String,
    },
    PartDone {
        part_number: usize,
        result: Result<PathBuf, String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct VoiceBatchSummary {
    pub generated: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
    pub stopped: bool,
}

struct WorkerProc {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    torch_threads: usize,
}

pub struct TtsBridge {
    project_root: PathBuf,
    workers: Vec<Mutex<Option<WorkerProc>>>,
}

pub fn recommended_voice_workers(engine: &str, requested: usize, max_performance: bool) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if engine == "draft" {
        if requested > 0 {
            return requested.clamp(1, MAX_WORKER_SLOTS);
        }
        if max_performance {
            (cpus / 2).clamp(4, MAX_WORKER_SLOTS)
        } else {
            3
        }
    } else {
        if requested > 0 {
            return requested.clamp(1, 4);
        }
        if max_performance && cpus >= 8 {
            2
        } else {
            1
        }
    }
}

fn collect_search_roots(project_root: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !roots.iter().any(|r| r == &p) {
            roots.push(p);
        }
    };

    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        push_unique(exe_dir.to_path_buf());
        for anc in exe_dir.ancestors().skip(1).take(2) {
            push_unique(anc.to_path_buf());
        }
    }

    push_unique(project_root.to_path_buf());
    for anc in project_root.ancestors().skip(1).take(2) {
        push_unique(anc.to_path_buf());
    }
    roots
}

pub fn find_python_exe(project_root: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for root in collect_search_roots(project_root) {
        candidates.push(root.join("app").join(".venv").join("Scripts").join("python.exe"));
        candidates.push(root.join(".venv").join("Scripts").join("python.exe"));
        candidates.push(
            root.join("JIMAT")
                .join("app")
                .join(".venv")
                .join("Scripts")
                .join("python.exe"),
        );
        candidates.push(root.join("JIMAT").join(".venv").join("Scripts").join("python.exe"));
    }
    candidates.into_iter().find(|cand| cand.is_file())
}

pub fn find_worker_script(project_root: &Path) -> Option<PathBuf> {
    for root in collect_search_roots(project_root) {
        let local = root.join("app").join("engine").join("tts_worker.py");
        if local.is_file() {
            return Some(local);
        }
        let sib = root.join("JIMAT").join("app").join("engine").join("tts_worker.py");
        if sib.is_file() {
            return Some(sib);
        }
    }
    None
}

pub fn find_setup_script(project_root: &Path) -> Option<PathBuf> {
    for root in collect_search_roots(project_root).into_iter().take(4) {
        for name in ["Setup_Voice_AI.bat", "Setup.bat"] {
            let cand = root.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

impl TtsBridge {
    pub fn new(project_root: PathBuf) -> Self {
        let workers = (0..MAX_WORKER_SLOTS).map(|_| Mutex::new(None)).collect();
        Self {
            project_root,
            workers,
        }
    }

    pub fn is_available(&self) -> (bool, String) {
        let py = find_python_exe(&self.project_root);
        let wk = find_worker_script(&self.project_root);
        match (py, wk) {
            (Some(p), Some(_)) => (true, p.to_string_lossy().to_string()),
            (None, _) => (
                false,
                "Python .venv tidak ditemukan — jalankan Setup_Voice_AI.bat di folder aplikasi".to_string(),
            ),
            (_, None) => (
                false,
                "app/engine/tts_worker.py tidak ditemukan".to_string(),
            ),
        }
    }

    fn send_request_on_slot<F>(
        &self,
        slot: usize,
        torch_threads: usize,
        payload: Value,
        stop_flag: &AtomicBool,
        progress_cb: &F,
    ) -> Result<Value, String>
    where
        F: Fn(Option<u8>, &str),
    {
        if stop_flag.load(Ordering::Relaxed) {
            return Err("Dibatalkan oleh pengguna.".to_string());
        }

        let slot_idx = slot % self.workers.len();
        let mut guard = self.workers[slot_idx]
            .lock()
            .map_err(|_| "Worker mutex poisoned")?;

        if let Some(ref mut proc) = *guard {
            let alive = proc
                .child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok().flatten())
                .is_none();
            if !alive || proc.torch_threads != torch_threads {
                let _ = writeln!(proc.stdin, "{{\"id\":0,\"cmd\":\"shutdown\"}}");
                let _ = proc.stdin.flush();
                if let Ok(mut ch) = proc.child.lock() {
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
                *guard = None;
            }
        }

        if guard.is_none() {
            let py = find_python_exe(&self.project_root).ok_or_else(|| {
                "Environment Python TTS (.venv) tidak ditemukan. Jalankan Setup_Voice_AI.bat (atau tombol Install Voice AI di Tab 3)."
                    .to_string()
            })?;
            let script = find_worker_script(&self.project_root)
                .ok_or_else(|| "Script app/engine/tts_worker.py tidak ditemukan.".to_string())?;

            let threads_str = torch_threads.max(1).to_string();
            let mut cmd = Command::new(&py);
            cmd.arg("-u")
                .arg(&script)
                .current_dir(&self.project_root)
                .env("PYTHONUTF8", "1")
                .env("JIMAT_TORCH_THREADS", &threads_str)
                .env("OMP_NUM_THREADS", &threads_str)
                .env("MKL_NUM_THREADS", &threads_str)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if let Some(ffmpeg_bin) = find_ffmpeg(Some(&self.project_root))
                && let Some(ff_dir) = ffmpeg_bin.parent()
            {
                let mut paths = vec![ff_dir.to_path_buf()];
                if let Some(existing) = std::env::var_os("PATH") {
                    paths.extend(std::env::split_paths(&existing));
                }
                if let Ok(joined) = std::env::join_paths(paths) {
                    cmd.env("PATH", joined);
                }
            }
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Gagal memulai worker Python TTS: {e}"))?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| "Gagal membuka stdin worker TTS".to_string())?;
            let stdout_raw = child
                .stdout
                .take()
                .ok_or_else(|| "Gagal membuka stdout worker TTS".to_string())?;
            let mut stdout = BufReader::new(stdout_raw);
            let child_arc = Arc::new(Mutex::new(child));

            let mut ready_line = String::new();
            let hs_done = AtomicBool::new(false);
            let hs_timed_out = AtomicBool::new(false);
            let hs_res = std::thread::scope(|scope| {
                let child_watch = Arc::clone(&child_arc);
                let done_ref = &hs_done;
                let to_ref = &hs_timed_out;
                scope.spawn(move || {
                    let started = Instant::now();
                    while !done_ref.load(Ordering::Relaxed) {
                        if stop_flag.load(Ordering::Relaxed) {
                            if let Ok(mut ch) = child_watch.lock() {
                                let _ = ch.kill();
                            }
                            break;
                        }
                        if started.elapsed() > Duration::from_secs(TTS_STALL_TIMEOUT_SECS) {
                            to_ref.store(true, Ordering::Relaxed);
                            if let Ok(mut ch) = child_watch.lock() {
                                let _ = ch.kill();
                            }
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                });
                let res = stdout.read_line(&mut ready_line);
                hs_done.store(true, Ordering::Relaxed);
                res
            });
            hs_res.map_err(|e| format!("Worker TTS gagal handshake: {e}"))?;
            if stop_flag.load(Ordering::Relaxed) {
                return Err("Dibatalkan oleh pengguna.".to_string());
            }
            if hs_timed_out.load(Ordering::Relaxed) {
                return Err("Worker TTS timeout saat startup (>300s).".to_string());
            }
            if !ready_line.contains("\"ready\"") {
                if let Ok(mut ch) = child_arc.lock() {
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
                return Err(format!("Respon awal worker TTS tidak valid: {ready_line}"));
            }

            *guard = Some(WorkerProc {
                child: child_arc,
                stdin,
                stdout,
                torch_threads,
            });
        }

        let proc = guard.as_mut().ok_or_else(|| "Worker belum siap".to_string())?;
        let line = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        if let Err(e) = writeln!(proc.stdin, "{line}").and_then(|_| proc.stdin.flush()) {
            if let Ok(mut ch) = proc.child.lock() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
            *guard = None;
            return Err(format!("Koneksi ke worker TTS terputus: {e}"));
        }

        let req_done = AtomicBool::new(false);
        let req_timed_out = AtomicBool::new(false);
        let last_activity_secs = AtomicU64::new(0);
        let req_start = Instant::now();

        let result = std::thread::scope(|scope| {
            let child_watch = Arc::clone(&proc.child);
            let done_ref = &req_done;
            let to_ref = &req_timed_out;
            let act_ref = &last_activity_secs;
            scope.spawn(move || {
                while !done_ref.load(Ordering::Relaxed) {
                    if stop_flag.load(Ordering::Relaxed) {
                        if let Ok(mut ch) = child_watch.lock() {
                            let _ = ch.kill();
                        }
                        break;
                    }
                    let last = act_ref.load(Ordering::Relaxed);
                    let elapsed = req_start.elapsed().as_secs();
                    if elapsed.saturating_sub(last) > TTS_STALL_TIMEOUT_SECS {
                        to_ref.store(true, Ordering::Relaxed);
                        if let Ok(mut ch) = child_watch.lock() {
                            let _ = ch.kill();
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });

            let loop_res = loop {
                let mut resp_line = String::new();
                match proc.stdout.read_line(&mut resp_line) {
                    Err(e) => break Err(format!("Gagal membaca respon worker TTS: {e}")),
                    Ok(0) => {
                        if stop_flag.load(Ordering::Relaxed) {
                            break Err("Dibatalkan oleh pengguna.".to_string());
                        }
                        if to_ref.load(Ordering::Relaxed) {
                            break Err(format!(
                                "Worker TTS hang/timeout (>{TTS_STALL_TIMEOUT_SECS}s). Proses dihentikan."
                            ));
                        }
                        break Err("Worker Python TTS berhenti tiba-tiba.".to_string());
                    }
                    Ok(_) => {
                        act_ref.store(req_start.elapsed().as_secs(), Ordering::Relaxed);
                    }
                }
                let parsed: Value = match serde_json::from_str(resp_line.trim()) {
                    Ok(v) => v,
                    Err(e) => break Err(format!("JSON worker tidak valid ({e}): {resp_line}")),
                };
                let kind = parsed.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match kind {
                    "progress" => {
                        let pct = parsed
                            .get("pct")
                            .and_then(|v| v.as_u64())
                            .map(|v| v.min(100) as u8);
                        let msg = parsed
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        progress_cb(pct, msg);
                    }
                    "done" => break Ok(parsed),
                    "error" => {
                        let msg = parsed
                            .get("error")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Error tidak diketahui");
                        break Err(msg.to_string());
                    }
                    _ => {}
                }
            };

            done_ref.store(true, Ordering::Relaxed);
            loop_res
        });

        if result.is_err() {
            let dead = proc
                .child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok().flatten())
                .is_some();
            if dead || stop_flag.load(Ordering::Relaxed) || req_timed_out.load(Ordering::Relaxed) {
                if let Ok(mut ch) = proc.child.lock() {
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
                *guard = None;
            }
        }
        result
    }

    pub fn load_voxcpm<F>(&self, device: &str, optimize: bool, progress_cb: F) -> Result<Value, String>
    where
        F: Fn(&str),
    {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let id = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
        let never_stop = AtomicBool::new(false);
        self.send_request_on_slot(
            0,
            cpus,
            json!({
                "id": id,
                "cmd": "load_voxcpm",
                "device": device,
                "optimize": optimize,
            }),
            &never_stop,
            &|_, msg| progress_cb(msg),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generate_segment_audio_on_slot<F>(
        &self,
        slot: usize,
        torch_threads: usize,
        raw_text: &str,
        output_wav: &Path,
        engine: &str,
        vox_params: &TtsVoxParams,
        draft_params: &TtsDraftParams,
        glossary: &BTreeMap<String, String>,
        stop_flag: &AtomicBool,
        postprocess_inline: bool,
        progress_cb: F,
    ) -> Result<PathBuf, String>
    where
        F: Fn(u8, &str),
    {
        if stop_flag.load(Ordering::Relaxed) {
            return Err("Dibatalkan oleh pengguna.".to_string());
        }
        if let Some(parent) = output_wav.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        let chunks = parse_pause_markers_typed(raw_text);
        let active_chunks: Vec<(String, f64)> = if chunks.is_empty() {
            vec![(normalize_tts_text(raw_text, Some(glossary)), 0.0)]
        } else {
            chunks
                .into_iter()
                .map(|c| {
                    let norm = normalize_tts_text(&c.text, Some(glossary));
                    (norm, c.pause_after_sec)
                })
                .filter(|(t, _)| !t.trim().is_empty())
                .collect()
        };

        if active_chunks.is_empty() {
            return Err("Teks narasi kosong setelah normalisasi.".to_string());
        }

        let total_chunks = active_chunks.len();
        let synthesize_one = |ci: usize, chunk_text: &str, dest_wav: &Path| -> Result<(), String> {
            let id = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
            let req = if engine == "draft" {
                json!({
                    "id": id,
                    "cmd": "generate_draft",
                    "text": chunk_text,
                    "output_path": dest_wav.to_string_lossy(),
                    "voice": draft_params.voice,
                    "rate": draft_params.rate,
                    "pitch": draft_params.pitch,
                })
            } else {
                json!({
                    "id": id,
                    "cmd": "generate_voxcpm",
                    "text": chunk_text,
                    "output_path": dest_wav.to_string_lossy(),
                    "reference_audio": vox_params.reference_audio,
                    "reference_text": vox_params.reference_text,
                    "cfg_value": vox_params.cfg_value,
                    "inference_timesteps": vox_params.inference_timesteps,
                    "speed": vox_params.speed,
                    "normalize": vox_params.normalize,
                })
            };
            self.send_request_on_slot(slot, torch_threads, req, stop_flag, &|pct_opt, msg| {
                let raw_pct = pct_opt.unwrap_or(50) as f32;
                let scaled = (((ci as f32) + raw_pct / 100.0) / total_chunks as f32) * 92.0;
                progress_cb(scaled.clamp(1.0, 92.0) as u8, msg);
            })
            .map(|_| ())
        };

        if total_chunks == 1 && active_chunks[0].1 <= 0.01 {
            synthesize_one(0, &active_chunks[0].0, output_wav)?;
        } else {
            let stem = output_wav
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("part");
            let tmp_dir = output_wav
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(".tmp_tts_chunks")
                .join(stem);
            let _ = fs::create_dir_all(&tmp_dir);

            let mut parts: Vec<(PathBuf, f64)> = Vec::new();
            for (i, (txt, pause)) in active_chunks.iter().enumerate() {
                if stop_flag.load(Ordering::Relaxed) {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return Err("Dibatalkan oleh pengguna.".to_string());
                }
                let cpath = tmp_dir.join(format!("chunk_{i:03}.wav"));
                synthesize_one(i, txt, &cpath)?;
                parts.push((cpath, *pause));
            }

            let res = concat_wavs_with_pauses(&parts, output_wav);
            let _ = fs::remove_dir_all(&tmp_dir);
            res?;
        }

        if postprocess_inline {
            let need_speed = (vox_params.speed - 1.0).abs() > 0.01;
            let need_norm = vox_params.normalize;
            if need_speed || need_norm {
                progress_cb(95, "Normalisasi audio (-16 LUFS)...");
                postprocess_wav_file(
                    output_wav,
                    vox_params.speed,
                    need_norm,
                    Some(&self.project_root),
                );
            }
        }
        progress_cb(100, "Selesai");
        Ok(output_wav.to_path_buf())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generate_segment_audio<F>(
        &self,
        raw_text: &str,
        output_wav: &Path,
        engine: &str,
        vox_params: &TtsVoxParams,
        draft_params: &TtsDraftParams,
        glossary: &BTreeMap<String, String>,
        stop_flag: &AtomicBool,
        progress_cb: F,
    ) -> Result<PathBuf, String>
    where
        F: Fn(&str),
    {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        self.generate_segment_audio_on_slot(
            0,
            cpus,
            raw_text,
            output_wav,
            engine,
            vox_params,
            draft_params,
            glossary,
            stop_flag,
            true,
            |_, msg| progress_cb(msg),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_batch_parallel<F>(
        &self,
        targets: &[TimestampSegment],
        audio_dir: &Path,
        engine: &str,
        vox_params: &TtsVoxParams,
        draft_params: &TtsDraftParams,
        glossary: &BTreeMap<String, String>,
        skip_existing: bool,
        requested_workers: usize,
        max_performance: bool,
        stop_flag: Arc<AtomicBool>,
        event_cb: F,
    ) -> VoiceBatchSummary
    where
        F: Fn(VoiceBatchEvent) + Send + Sync,
    {
        let _ = fs::create_dir_all(audio_dir);
        let n_workers = recommended_voice_workers(engine, requested_workers, max_performance)
            .min(targets.len().max(1));
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let torch_threads = (cpus / n_workers.max(1)).max(1);

        let next_idx = AtomicUsize::new(0);
        let generated = AtomicUsize::new(0);
        let skipped = AtomicUsize::new(0);
        let failed = Mutex::new(Vec::<String>::new());

        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(n_workers)
            .build()
            .ok();

        let run_worker = |slot: usize| {
            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                let Some(seg) = targets.get(idx) else {
                    break;
                };
                let out_wav = audio_dir.join(format!("{}.wav", seg.file_stem()));
                if skip_existing && out_wav.is_file() {
                    skipped.fetch_add(1, Ordering::Relaxed);
                    event_cb(VoiceBatchEvent::PartDone {
                        part_number: seg.part_number,
                        result: Ok(out_wav),
                    });
                    continue;
                }

                event_cb(VoiceBatchEvent::PartProgress {
                    part_number: seg.part_number,
                    pct: 2.0,
                    message: format!("Worker {} mulai...", slot + 1),
                });

                let res = self.generate_segment_audio_on_slot(
                    slot,
                    torch_threads,
                    &seg.narration,
                    &out_wav,
                    engine,
                    vox_params,
                    draft_params,
                    glossary,
                    &stop_flag,
                    true,
                    |pct, msg| {
                        event_cb(VoiceBatchEvent::PartProgress {
                            part_number: seg.part_number,
                            pct: pct as f32,
                            message: msg.to_string(),
                        });
                    },
                );
                match &res {
                    Ok(_) => {
                        generated.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        if let Ok(mut f) = failed.lock() {
                            f.push(format!("{}: {e}", seg.file_stem()));
                        }
                    }
                }
                event_cb(VoiceBatchEvent::PartDone {
                    part_number: seg.part_number,
                    result: res,
                });
            }
        };

        if let Some(p) = pool {
            p.install(|| {
                (0..n_workers).into_par_iter().for_each(run_worker);
            });
        } else {
            run_worker(0);
        }

        VoiceBatchSummary {
            generated: generated.load(Ordering::Relaxed),
            skipped: skipped.load(Ordering::Relaxed),
            failed: failed.into_inner().unwrap_or_default(),
            stopped: stop_flag.load(Ordering::Relaxed),
        }
    }

    pub fn shutdown(&self) {
        for slot in &self.workers {
            if let Ok(mut guard) = slot.lock()
                && let Some(mut proc) = guard.take()
            {
                let _ = writeln!(proc.stdin, "{{\"id\":0,\"cmd\":\"shutdown\"}}");
                let _ = proc.stdin.flush();
                if let Ok(mut ch) = proc.child.lock() {
                    let _ = ch.wait();
                }
            }
        }
    }
}

impl Drop for TtsBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn concat_wavs_with_pauses(parts: &[(PathBuf, f64)], out_wav: &Path) -> Result<(), String> {
    let mut base_spec: Option<WavSpec> = None;
    let stem = out_wav
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("voice");
    let tmp = out_wav.with_file_name(format!(".{stem}.concat.tmp.wav"));
    let mut writer: Option<WavWriter<std::io::BufWriter<fs::File>>> = None;

    for (p, pause_sec) in parts {
        let Ok(mut rdr) = WavReader::open(p) else {
            log_warn("TTS_BRIDGE", &format!("Chunk WAV hilang: {}", p.display()));
            continue;
        };
        let sp = rdr.spec();
        if base_spec.is_none() {
            let target = WavSpec {
                channels: 1,
                sample_rate: sp.sample_rate,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            };
            writer = Some(WavWriter::create(&tmp, target).map_err(|e| e.to_string())?);
            base_spec = Some(target);
        }
        let Some(ref mut wtr) = writer else {
            continue;
        };
        let ch = sp.channels.max(1) as usize;
        match sp.sample_format {
            SampleFormat::Int => {
                let all: Vec<i32> = rdr.samples::<i32>().filter_map(Result::ok).collect();
                let shift = sp.bits_per_sample.saturating_sub(16);
                for frame in all.chunks(ch) {
                    let avg = frame.iter().map(|&s| (s >> shift) as i64).sum::<i64>()
                        / frame.len().max(1) as i64;
                    wtr.write_sample(avg.clamp(i16::MIN as i64, i16::MAX as i64) as i16)
                        .map_err(|e| e.to_string())?;
                }
            }
            SampleFormat::Float => {
                let all: Vec<f32> = rdr.samples::<f32>().filter_map(Result::ok).collect();
                for frame in all.chunks(ch) {
                    let avg = frame.iter().copied().sum::<f32>() / frame.len().max(1) as f32;
                    wtr.write_sample((avg.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        if *pause_sec > 0.01
            && let Some(bsp) = base_spec
        {
            let silence_samples = ((bsp.sample_rate as f64) * (*pause_sec)).round() as usize;
            for _ in 0..silence_samples {
                wtr.write_sample(0_i16).map_err(|e| e.to_string())?;
            }
        }
    }

    if let Some(wtr) = writer {
        wtr.finalize().map_err(|e| e.to_string())?;
        if out_wav.exists() {
            let _ = fs::remove_file(out_wav);
        }
        fs::rename(&tmp, out_wav).map_err(|e| e.to_string())?;
        Ok(())
    } else {
        Err("Tidak ada audio chunk yang berhasil ditulis.".to_string())
    }
}

pub fn postprocess_wav_file(
    wav_path: &Path,
    speed: f64,
    normalize_lufs: bool,
    project_root: Option<&Path>,
) {
    let Some(ffmpeg) = find_ffmpeg(project_root) else {
        return;
    };
    let mut filters = Vec::new();
    if (speed - 1.0).abs() > 0.01 {
        let mut r = speed.clamp(0.5, 2.5);
        while r > 2.0 {
            filters.push("atempo=2.0".to_string());
            r /= 2.0;
        }
        while r < 0.5 {
            filters.push("atempo=0.5".to_string());
            r /= 0.5;
        }
        filters.push(format!("atempo={r:.4}"));
    }
    if normalize_lufs {
        filters.push("loudnorm=I=-16:TP=-1.5:LRA=11".to_string());
    }
    if filters.is_empty() {
        return;
    }
    let stem = wav_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("voice");
    let tmp = wav_path.with_file_name(format!(".{stem}.post.tmp.wav"));
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        &wav_path.to_string_lossy(),
        "-filter:a",
        &filters.join(","),
        "-ar",
        "48000",
        "-c:a",
        "pcm_s16le",
        &tmp.to_string_lossy(),
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Ok(out) = cmd.output()
        && out.status.success()
        && tmp.is_file()
    {
        let _ = fs::remove_file(wav_path);
        let _ = fs::rename(&tmp, wav_path);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

pub fn default_draft_voices() -> &'static [(&'static str, &'static str)] {
    &[
        ("id-ID-GadisNeural", "Gadis (Wanita Indonesia)"),
        ("id-ID-ArdiNeural", "Ardi (Pria Indonesia)"),
    ]
}
