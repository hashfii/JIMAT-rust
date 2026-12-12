//! Packager proyek CapCut: membaca durasi WAV, menyusun tabel sinkronisasi kronologis,
//! mengekspor CAPCUT_SUMMARY.md, CAPCUT_SUMMARY.csv, TIMELINE_NASKAH.srt,
//! MASTER_VO.wav (streaming WAV), dan ROUGH_CUT_PREVIEW.mp4.

use crate::crash_guard::write_text_atomic;
use crate::gated_ports::video_encode_args;
use crate::timestamp_engine::TimestampSegment;
use crate::video_cutter::{
    detect_encoder_profile, escape_concat_path, find_ffmpeg, get_recommended_workers,
    max_gpu_slots_adaptive, probe_video_info, resolve_encoder_from_profile,
    run_ffmpeg_with_watchdog,
};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static PART_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)PART_(\d+)").expect("valid PART_NUM_RE"));

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CapCutRow {
    pub part_number: usize,
    pub file_stem: String,
    pub label: String,
    pub kind: String,
    pub cut_mode: String,
    pub start: String,
    pub end: String,
    pub video_file: String,
    pub video_path: PathBuf,
    pub video_exists: bool,
    pub video_duration: f64,
    pub video_duration_is_actual: bool,
    pub audio_files: Vec<PathBuf>,
    pub audio_display: String,
    pub vo_exists: bool,
    pub vo_duration: f64,
    pub vo_duration_is_actual: bool,
    pub editor_note: String,
    pub sync_status: String,
}

pub fn read_wav_duration(path: &Path) -> Option<f64> {
    let reader = WavReader::open(path).ok()?;
    let spec = reader.spec();
    let sr = spec.sample_rate as f64;
    let ch = spec.channels.max(1) as f64;
    if sr <= 0.0 {
        return None;
    }
    let samples = reader.len() as f64;
    Some(samples / (sr * ch))
}

fn index_audio_directory(audio_dir: &Path) -> HashMap<usize, Vec<PathBuf>> {
    let mut map: HashMap<usize, Vec<PathBuf>> = HashMap::new();
    let Ok(entries) = fs::read_dir(audio_dir) else {
        return map;
    };
    let mut wavs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|e| e.eq_ignore_ascii_case("wav"))
                    .unwrap_or(false)
        })
        .collect();
    wavs.sort();

    for path in wavs {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if let Some(caps) = PART_NUM_RE.captures(name)
            && let Ok(num) = caps[1].parse::<usize>()
        {
            map.entry(num).or_default().push(path);
        }
    }
    map
}

pub fn build_capcut_rows(
    segments: &[TimestampSegment],
    video_dir: &Path,
    audio_dir: &Path,
    take_sec: f64,
    skip_sec: f64,
    speed: f64,
    probe_video: bool,
    project_root: Option<&Path>,
) -> Vec<CapCutRow> {
    let mut video_index: HashMap<String, PathBuf> = HashMap::new();
    if let Ok(entries) = fs::read_dir(video_dir) {
        for p in entries.filter_map(|e| e.ok()).map(|e| e.path()) {
            if p.is_file()
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
            {
                video_index.insert(name.to_ascii_lowercase(), p);
            }
        }
    }

    let audio_index = index_audio_directory(audio_dir);

    let probed: HashMap<String, f64> = if probe_video {
        video_index
            .par_iter()
            .filter_map(|(k, p)| {
                let info = probe_video_info(p, project_root)?;
                Some((k.clone(), info.duration?))
            })
            .collect()
    } else {
        HashMap::new()
    };

    let mut rows = Vec::new();
    for seg in segments {
        if !seg.is_active() {
            continue;
        }
        let expected_name = format!("{}.mp4", seg.file_stem());
        let expected_key = expected_name.to_ascii_lowercase();
        let video_exists = video_index.contains_key(&expected_key);
        let video_file_path = video_index
            .get(&expected_key)
            .cloned()
            .unwrap_or_else(|| video_dir.join(&expected_name));
        let est_vid_dur = seg.estimated_clip_seconds(take_sec, skip_sec);
        let actual_vid = if probe_video && video_exists {
            probed.get(&expected_key).copied()
        } else {
            None
        };
        let vid_dur = actual_vid.unwrap_or(est_vid_dur);

        let (audio_files, audio_display, vo_exists, vo_dur, vo_actual) =
            if seg.kind == "visual_gap" {
                (vec![], "-".to_string(), false, 0.0, false)
            } else {
                let files = audio_index.get(&seg.part_number).cloned().unwrap_or_default();
                let exists = !files.is_empty();
                if exists {
                    let disp = files
                        .iter()
                        .filter_map(|p| p.file_name().and_then(|s| s.to_str()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let durs: Vec<f64> = files.iter().filter_map(|p| read_wav_duration(p)).collect();
                    if !durs.is_empty() {
                        (files, disp, true, durs.iter().sum(), true)
                    } else {
                        (files, disp, true, seg.estimated_vo_seconds(speed), false)
                    }
                } else {
                    (
                        vec![],
                        format!("{}.wav", seg.file_stem()),
                        false,
                        seg.estimated_vo_seconds(speed),
                        false,
                    )
                }
            };

        let sync_status = if seg.kind == "visual_gap" {
            if video_exists {
                "Siap (Klip Visual/Dialog)".to_string()
            } else {
                "Menunggu Video".to_string()
            }
        } else if video_exists && vo_exists {
            if vo_dur > 0.0 && vid_dur < vo_dur * 0.75 {
                "Video < VO (Perlu cek di CapCut)".to_string()
            } else {
                "Siap CapCut".to_string()
            }
        } else if video_exists {
            "Menunggu VO".to_string()
        } else if vo_exists {
            "Menunggu Video".to_string()
        } else {
            "Menunggu Video & VO".to_string()
        };

        rows.push(CapCutRow {
            part_number: seg.part_number,
            file_stem: seg.file_stem(),
            label: seg.label(),
            kind: seg.kind.clone(),
            cut_mode: seg.cut_mode.clone(),
            start: seg.start.clone(),
            end: seg.end.clone(),
            video_file: expected_name,
            video_path: video_file_path,
            video_exists,
            video_duration: (vid_dur * 10.0).round() / 10.0,
            video_duration_is_actual: actual_vid.is_some(),
            audio_files,
            audio_display,
            vo_exists,
            vo_duration: (vo_dur * 10.0).round() / 10.0,
            vo_duration_is_actual: vo_actual,
            editor_note: seg.editor_note.clone(),
            sync_status,
        });
    }

    rows
}

pub fn write_capcut_csv(path: &Path, rows: &[CapCutRow]) -> Result<PathBuf, String> {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "Part",
        "Stem",
        "Jenis",
        "ModePotong",
        "Mulai",
        "Selesai",
        "FileVideo",
        "DurasiVideoSec",
        "FileVO",
        "DurasiVOSec",
        "StatusSync",
        "CatatanEditor",
    ])
    .map_err(|e| e.to_string())?;

    for r in rows {
        wtr.write_record([
            &r.part_number.to_string(),
            &r.file_stem,
            &r.kind,
            &r.cut_mode,
            &r.start,
            &r.end,
            &r.video_file,
            &format!("{:.1}", r.video_duration),
            &r.audio_display,
            &format!("{:.1}", r.vo_duration),
            &r.sync_status,
            &r.editor_note,
        ])
        .map_err(|e| e.to_string())?;
    }

    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    let content = format!("\u{FEFF}{}", String::from_utf8_lossy(&bytes));
    write_text_atomic(path, &content)?;
    Ok(path.to_path_buf())
}

fn fmt_srt_time(sec: f64) -> String {
    let ms_tot = (sec.max(0.0) * 1000.0).round() as u64;
    let ms = ms_tot % 1000;
    let s_tot = ms_tot / 1000;
    let s = s_tot % 60;
    let m = (s_tot / 60) % 60;
    let h = s_tot / 3600;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

pub fn write_capcut_srt(
    path: &Path,
    segments: &[TimestampSegment],
    rows: &[CapCutRow],
    pause_ms: u32,
) -> Result<PathBuf, String> {
    let mut seg_map: HashMap<String, &TimestampSegment> = HashMap::new();
    for s in segments {
        if s.is_active() && s.kind == "narration" {
            seg_map.insert(s.file_stem(), s);
        }
    }

    let mut out = Vec::new();
    let mut cursor = 0.0_f64;
    let mut idx = 1usize;
    let pause_sec = pause_ms as f64 / 1000.0;

    for r in rows {
        let slot = if r.kind == "visual_gap" {
            r.video_duration.max(1.0)
        } else {
            r.vo_duration.max(r.video_duration).max(1.0)
        };
        if r.kind != "visual_gap"
            && let Some(seg) = seg_map.get(&r.file_stem)
            && !seg.narration.trim().is_empty()
        {
            let dur = if r.vo_duration > 0.3 {
                r.vo_duration
            } else {
                slot
            };
            out.push(format!("{idx}"));
            out.push(format!(
                "{} --> {}",
                fmt_srt_time(cursor),
                fmt_srt_time(cursor + dur)
            ));
            out.push(seg.narration.trim().to_string());
            out.push(String::new());
            idx += 1;
        }
        cursor += slot + pause_sec;
    }

    write_text_atomic(path, &out.join("\n"))?;
    Ok(path.to_path_buf())
}

pub fn write_capcut_summary(path: &Path, rows: &[CapCutRow]) -> Result<PathBuf, String> {
    let ready_vid = rows.iter().filter(|r| r.video_exists).count();
    let narr_rows: Vec<&CapCutRow> = rows.iter().filter(|r| r.kind != "visual_gap").collect();
    let ready_vo = narr_rows.iter().filter(|r| r.vo_exists).count();
    let total_vid: f64 = rows.iter().map(|r| r.video_duration).sum();
    let total_vo: f64 = narr_rows.iter().map(|r| r.vo_duration).sum();

    let mut md = String::new();
    md.push_str("# CAPCUT PROJECT SUMMARY — JIMAT STUDIO v4.7\n\n");
    md.push_str(&format!("- Total Segmen Aktif: **{}**\n", rows.len()));
    md.push_str(&format!("- Klip Video Siap: **{ready_vid}/{}** (Total ~{total_vid:.1} dtk)\n", rows.len()));
    md.push_str(&format!(
        "- File Voiceover Siap: **{ready_vo}/{}** (Total ~{total_vo:.1} dtk)\n\n",
        narr_rows.len()
    ));
    md.push_str("| Part | Timestamp | Mode | Klip Video | Dur Video | File VO | Dur VO | Status |\n");
    md.push_str("|------|-----------|------|------------|-----------|---------|--------|--------|\n");
    for r in rows {
        md.push_str(&format!(
            "| {} | {} - {} | {} | `{}` | {:.1}s | `{}` | {:.1}s | {} |\n",
            r.file_stem,
            r.start,
            r.end,
            r.cut_mode,
            r.video_file,
            r.video_duration,
            r.audio_display,
            r.vo_duration,
            r.sync_status
        ));
    }
    md.push_str("\n## Cara Import Cepat ke CapCut Desktop\n");
    md.push_str("1. Import semua file di folder `01_VIDEO_CLIPS` ke Media Bin CapCut (urut sesuai `PART_01`, `PART_02`, dst).\n");
    md.push_str("2. Import folder `02_AUDIO_VO` atau langsung `CAPCUT_MASTER_VO.wav` ke track Audio.\n");
    md.push_str("3. Import `CAPCUT_SUBTITLE.srt` via menu **Text -> Local Captions -> Import**.\n");

    write_text_atomic(path, &md)?;
    Ok(path.to_path_buf())
}

pub fn export_master_vo_track(
    out_wav: &Path,
    rows: &[CapCutRow],
    pause_ms: u32,
) -> Result<PathBuf, String> {
    let mut inputs: Vec<(PathBuf, u32, u16)> = Vec::new();
    let mut target_sr = 24_000_u32;
    let mut first_found = false;

    for r in rows {
        for af in &r.audio_files {
            if let Ok(rdr) = WavReader::open(af) {
                let sp = rdr.spec();
                if !first_found {
                    target_sr = sp.sample_rate;
                    first_found = true;
                }
                inputs.push((af.clone(), sp.sample_rate, sp.channels));
            }
        }
    }

    if inputs.is_empty() {
        return Err("Belum ada file WAV voiceover untuk digabung.".to_string());
    }

    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp_wav = out_wav.with_extension("tmp.wav");
    let spec = WavSpec {
        channels: 1,
        sample_rate: target_sr,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer =
        WavWriter::create(&tmp_wav, spec).map_err(|e| format!("Gagal membuat MASTER_VO: {e}"))?;

    let pause_samples = ((target_sr as f64) * (pause_ms as f64 / 1000.0)).round() as usize;
    let has_video_timeline = rows.iter().any(|r| r.video_exists);

    for (idx, r) in rows.iter().enumerate() {
        let has_next = idx + 1 < rows.len();
        let slot_samples = if has_video_timeline && r.video_duration > 0.0 {
            ((r.video_duration * target_sr as f64).round() as usize).max(1)
        } else {
            0
        };

        if r.kind == "visual_gap" || r.audio_files.is_empty() {
            if slot_samples > 0 {
                for _ in 0..slot_samples {
                    writer.write_sample(0_i16).map_err(|e| e.to_string())?;
                }
            } else if has_next {
                for _ in 0..pause_samples {
                    writer.write_sample(0_i16).map_err(|e| e.to_string())?;
                }
            }
            continue;
        }

        let mut seg_pcm: Vec<i16> = Vec::new();
        for af in &r.audio_files {
            let Ok(mut rdr) = WavReader::open(af) else {
                continue;
            };
            let sp = rdr.spec();
            let ch = sp.channels.max(1) as usize;
            let mono: Vec<i16> = match sp.sample_format {
                SampleFormat::Int => {
                    let all: Vec<i32> = rdr.samples::<i32>().filter_map(Result::ok).collect();
                    let shift = sp.bits_per_sample.saturating_sub(16);
                    all.chunks(ch)
                        .map(|frame| {
                            let avg: i64 = frame.iter().map(|&s| (s >> shift) as i64).sum::<i64>()
                                / frame.len().max(1) as i64;
                            avg.clamp(i16::MIN as i64, i16::MAX as i64) as i16
                        })
                        .collect()
                }
                SampleFormat::Float => {
                    let all: Vec<f32> = rdr.samples::<f32>().filter_map(Result::ok).collect();
                    all.chunks(ch)
                        .map(|frame| {
                            let avg: f32 =
                                frame.iter().copied().sum::<f32>() / frame.len().max(1) as f32;
                            (avg.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
                        })
                        .collect()
                }
            };

            if sp.sample_rate == target_sr {
                seg_pcm.extend(mono);
            } else if !mono.is_empty() {
                let ratio = sp.sample_rate as f64 / target_sr as f64;
                let out_len = ((mono.len() as f64) / ratio).round() as usize;
                for oi in 0..out_len {
                    let src_pos = (oi as f64) * ratio;
                    let i0 = (src_pos.floor() as usize).min(mono.len() - 1);
                    let i1 = (i0 + 1).min(mono.len() - 1);
                    let frac = src_pos - i0 as f64;
                    let val = mono[i0] as f64 * (1.0 - frac) + mono[i1] as f64 * frac;
                    seg_pcm.push(val.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
                }
            }
        }

        if has_video_timeline && slot_samples > 0 {
            if has_next && seg_pcm.len() > slot_samples {
                seg_pcm.truncate(slot_samples);
                let fade = ((target_sr as f64 * 0.020).round() as usize).min(seg_pcm.len());
                let start_fade = seg_pcm.len().saturating_sub(fade);
                for (fi, sample) in seg_pcm[start_fade..].iter_mut().enumerate() {
                    let factor = 1.0 - (fi as f64 / fade.max(1) as f64);
                    *sample = (*sample as f64 * factor).round() as i16;
                }
            }
            for &s in &seg_pcm {
                writer.write_sample(s).map_err(|e| e.to_string())?;
            }
            if seg_pcm.len() < slot_samples {
                for _ in 0..(slot_samples - seg_pcm.len()) {
                    writer.write_sample(0_i16).map_err(|e| e.to_string())?;
                }
            }
        } else {
            for &s in &seg_pcm {
                writer.write_sample(s).map_err(|e| e.to_string())?;
            }
            if has_next {
                for _ in 0..pause_samples {
                    writer.write_sample(0_i16).map_err(|e| e.to_string())?;
                }
            }
        }
    }

    writer.finalize().map_err(|e| e.to_string())?;
    if out_wav.exists() {
        let _ = fs::remove_file(out_wav);
    }
    fs::rename(&tmp_wav, out_wav).map_err(|e| e.to_string())?;
    Ok(out_wav.to_path_buf())
}

struct RoughGpuGuard<'a>(&'a AtomicUsize);
impl Drop for RoughGpuGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_rough_gpu<'a>(counter: &'a AtomicUsize, limit: usize) -> Option<RoughGpuGuard<'a>> {
    if limit == 0 {
        return None;
    }
    loop {
        let cur = counter.load(Ordering::Acquire);
        if cur >= limit {
            return None;
        }
        if counter
            .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some(RoughGpuGuard(counter));
        }
    }
}

pub fn render_rough_cut_preview(
    project_dir: &Path,
    rows: &[CapCutRow],
    master_wav: Option<&Path>,
    project_root: Option<&Path>,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    render_rough_cut_preview_with_encoder(
        project_dir,
        rows,
        master_wav,
        "auto",
        project_root,
        stop_flag,
    )
}

pub fn render_rough_cut_preview_with_encoder(
    project_dir: &Path,
    rows: &[CapCutRow],
    master_wav: Option<&Path>,
    preferred_encoder: &str,
    project_root: Option<&Path>,
    stop_flag: &AtomicBool,
) -> Result<PathBuf, String> {
    let ffmpeg = find_ffmpeg(project_root)
        .ok_or_else(|| "FFmpeg tidak ditemukan untuk render Rough Cut Preview.".to_string())?;
    let ready_clips: Vec<&CapCutRow> = rows.iter().filter(|r| r.video_exists).collect();
    if ready_clips.is_empty() {
        return Err("Belum ada klip video yang tersedia untuk dirangkai.".to_string());
    }

    let tmp_dir = project_dir.join(".tmp_rough_cut");
    let _ = fs::remove_dir_all(&tmp_dir);
    let _ = fs::create_dir_all(&tmp_dir);
    let concat_list = tmp_dir.join("concat.txt");

    let profile = detect_encoder_profile(project_root, false);
    let (enc, _) = resolve_encoder_from_profile(preferred_encoder, &profile);
    let gpu_slot_limit = max_gpu_slots_adaptive(&enc, &profile);
    let gpu_in_use = AtomicUsize::new(0);

    let n_workers = get_recommended_workers(&enc, 0, true, true).min(ready_clips.len().max(1));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n_workers)
        .build()
        .map_err(|e| format!("Gagal membuat pool rough cut: {e}"))?;

    let enc_args = video_encode_args(Some(&enc), 21, Some("fast"), None);
    let cpu_fallback_args = video_encode_args(Some("libx264"), 21, Some("fast"), None);

    let norm_results: Vec<(usize, Result<PathBuf, String>)> = pool.install(|| {
        ready_clips
            .par_iter()
            .enumerate()
            .map(|(idx, r)| {
                let norm = tmp_dir.join(format!("clip_{idx:03}.mp4"));
                let _gpu_guard = if enc != "libx264" {
                    try_acquire_rough_gpu(&gpu_in_use, gpu_slot_limit)
                } else {
                    None
                };
                let use_gpu = _gpu_guard.is_some();
                let mut args = vec![
                    "-y".to_string(),
                    "-i".to_string(),
                    r.video_path.to_string_lossy().to_string(),
                    "-an".to_string(),
                    "-vf".to_string(),
                    "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2:black,fps=30,format=yuv420p".to_string(),
                ];
                if use_gpu {
                    args.extend(enc_args.clone());
                } else {
                    args.extend(cpu_fallback_args.clone());
                }
                args.push(norm.to_string_lossy().to_string());

                let res = match run_ffmpeg_with_watchdog(&ffmpeg, &args, stop_flag, 120) {
                    Ok(()) => Ok(norm),
                    Err(_) if use_gpu && !stop_flag.load(Ordering::Relaxed) => {
                        drop(_gpu_guard);
                        let mut fallback = vec![
                            "-y".to_string(),
                            "-i".to_string(),
                            r.video_path.to_string_lossy().to_string(),
                            "-an".to_string(),
                            "-vf".to_string(),
                            "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2:black,fps=30,format=yuv420p".to_string(),
                        ];
                        fallback.extend(cpu_fallback_args.clone());
                        fallback.push(norm.to_string_lossy().to_string());
                        run_ffmpeg_with_watchdog(&ffmpeg, &fallback, stop_flag, 120).map(|()| norm)
                    }
                    Err(e) => Err(e),
                };
                (idx, res)
            })
            .collect()
    });

    let mut ordered = norm_results;
    ordered.sort_by_key(|(idx, _)| *idx);
    let mut norm_paths = Vec::with_capacity(ordered.len());
    for (_, res) in ordered {
        match res {
            Ok(p) => norm_paths.push(p),
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        }
    }

    let mut body = Vec::with_capacity(norm_paths.len());
    for p in &norm_paths {
        body.push(format!("file '{}'", escape_concat_path(p)?));
    }
    fs::write(&concat_list, body.join("\n")).map_err(|e| e.to_string())?;

    let final_mp4 = project_dir.join("ROUGH_CUT_PREVIEW.mp4");
    let tmp_mp4 = project_dir.join(".tmp.ROUGH_CUT_PREVIEW.mp4");

    let mut mux_args = vec![
        "-y".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        concat_list.to_string_lossy().to_string(),
    ];
    if let Some(wav) = master_wav
        && wav.is_file()
    {
        mux_args.extend([
            "-i".to_string(),
            wav.to_string_lossy().to_string(),
            "-c:v".to_string(),
            "copy".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
            "-shortest".to_string(),
        ]);
    } else {
        mux_args.extend(["-c:v".to_string(), "copy".to_string()]);
    }
    mux_args.extend([
        "-movflags".to_string(),
        "+faststart".to_string(),
        tmp_mp4.to_string_lossy().to_string(),
    ]);

    let res = run_ffmpeg_with_watchdog(&ffmpeg, &mux_args, stop_flag, 180);
    let _ = fs::remove_dir_all(&tmp_dir);
    res?;

    if final_mp4.exists() {
        let _ = fs::remove_file(&final_mp4);
    }
    fs::rename(&tmp_mp4, &final_mp4).map_err(|e| e.to_string())?;
    Ok(final_mp4)
}
