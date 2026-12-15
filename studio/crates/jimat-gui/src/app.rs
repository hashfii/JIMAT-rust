//! State utama & shell aplikasi desktop JIMAT Studio (GPUI).

use crate::components::text_input::TextInput;
use crate::components::widgets::{BtnVariant, badge, button, muted_label};
use crate::state::{CutPartLive, PickTarget, TabId, VoicePartLive, WorkerEvent, png_bytes_to_image};
use crate::theme;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Image, ImageSource, KeyBinding, SharedString,
    Window, actions, div, img, prelude::*, px,
};
use jimat_core::asset_loader::{
    get_default_output_root, list_audio_reference_files, list_script_files, list_video_files,
    prepare_clean_voice_reference,
};
use jimat_core::audio_player::AudioPlayer;
use jimat_core::capcut_packager::{
    CapCutRow, build_capcut_rows, export_master_vo_track, render_rough_cut_preview_with_encoder,
    write_capcut_csv, write_capcut_srt, write_capcut_summary,
};
use jimat_core::crash_guard::{init_log_dir, log_info, safe_open_path};
use jimat_core::document_reader::read_document;
use jimat_core::gated_ports::normalize_tts_text;
use jimat_core::settings::{
    AppSettings, DEFAULT_PROJECT_FILE, ProjectData, detect_project_root, load_glossary,
    load_project, load_settings, save_glossary, save_project, save_settings,
};
use jimat_core::timestamp_engine::{
    TimestampSegment, ValidationResult, extract_from_script, renumber_segments, save_manifest,
    validate_segments,
};
use jimat_core::tts_bridge::{
    TtsBridge, TtsDraftParams, TtsVoxParams, VoiceBatchEvent, find_setup_script,
};
use jimat_core::video_cutter::{
    CutBatchSummary, CutOptions, CutPartState, CutProgress, CutSegmentPlan, EncoderProfile,
    GpuAdapterInfo, VideoInfo, build_cut_plan, cut_all_segments, detect_crop_box,
    detect_encoder_profile, extract_preview_frame, find_ffmpeg, hwaccel_candidates_for_encoder,
    probe_video_info, resolve_encoder_from_profile,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

const LOGO_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../app/resources/jimat_hand_seal.png"
));

actions!(
    jimat_app,
    [
        TabTimestamp,
        TabVideo,
        TabVoice,
        TabCapCut,
        SaveAction,
        UndoAction,
        RefreshAction,
    ]
);

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-1", TabTimestamp, None),
        KeyBinding::new("ctrl-2", TabVideo, None),
        KeyBinding::new("ctrl-3", TabVoice, None),
        KeyBinding::new("ctrl-4", TabCapCut, None),
        KeyBinding::new("ctrl-s", SaveAction, None),
        KeyBinding::new("ctrl-z", UndoAction, None),
        KeyBinding::new("f5", RefreshAction, None),
    ]);
}

pub struct JimatStudioApp {
    pub(crate) project_root: PathBuf,
    pub(crate) settings: AppSettings,
    pub(crate) glossary: BTreeMap<String, String>,
    pub(crate) active_tab: TabId,
    pub(crate) focus_handle: FocusHandle,

    // Media & folder aktif
    pub(crate) script_path: Option<PathBuf>,
    pub(crate) video_path: Option<PathBuf>,
    pub(crate) ref_audio_path: Option<PathBuf>,
    pub(crate) output_dir: PathBuf,

    // Hardware & Video info
    pub(crate) cpu_threads: usize,
    pub(crate) video_info: Option<VideoInfo>,
    pub(crate) detected_crop: Option<String>,
    pub(crate) adapters: Vec<GpuAdapterInfo>,
    pub(crate) encoder_profile: Option<EncoderProfile>,
    pub(crate) available_encoders: Vec<String>,
    pub(crate) best_encoder: String,
    pub(crate) effective_hwaccel: String,
    pub(crate) ffmpeg_ok: bool,

    // Segmen & Editor Timestamp
    pub(crate) segments: Vec<TimestampSegment>,
    pub(crate) validation: ValidationResult,
    pub(crate) source_format: String,
    pub(crate) selected_seg_idx: Option<usize>,
    pub(crate) undo_stack: Vec<Vec<TimestampSegment>>,
    pub(crate) include_visual_gaps: bool,

    // Preview Frame & Logo
    pub(crate) thumb_req_id: u64,
    pub(crate) start_thumb: Option<Arc<Image>>,
    pub(crate) end_thumb: Option<Arc<Image>>,
    pub(crate) thumb_note: String,
    pub(crate) logo_img: Option<Arc<Image>>,

    // Input fields
    pub(crate) raw_script_input: Entity<TextInput>,
    pub(crate) seg_start_input: Entity<TextInput>,
    pub(crate) seg_end_input: Entity<TextInput>,
    pub(crate) seg_narration_input: Entity<TextInput>,
    pub(crate) seg_note_input: Entity<TextInput>,
    pub(crate) ref_text_input: Entity<TextInput>,
    pub(crate) glossary_key_input: Entity<TextInput>,
    pub(crate) glossary_val_input: Entity<TextInput>,

    // Video Cutter State
    pub(crate) cut_running: bool,
    pub(crate) cut_stop_flag: Arc<AtomicBool>,
    pub(crate) cut_progress: Option<CutProgress>,
    pub(crate) cut_parts: BTreeMap<String, CutPartLive>,
    pub(crate) cut_summary: Option<CutBatchSummary>,
    pub(crate) take_sec: f64,
    pub(crate) skip_sec: f64,
    pub(crate) keep_audio: bool,
    pub(crate) skip_existing_clips: bool,

    // Voice TTS State
    pub(crate) tts_bridge: Arc<TtsBridge>,
    pub(crate) tts_available: bool,
    pub(crate) tts_info: String,
    pub(crate) voice_running: bool,
    pub(crate) voice_stop_flag: Arc<AtomicBool>,
    pub(crate) voice_status: String,
    pub(crate) voice_done: usize,
    pub(crate) voice_total: usize,
    pub(crate) part_audio_statuses: BTreeMap<usize, String>,
    pub(crate) voice_parts: BTreeMap<usize, VoicePartLive>,
    pub(crate) selected_voice_part: Option<usize>,
    pub(crate) audio_player: AudioPlayer,

    // CapCut Tab State
    pub(crate) capcut_rows: Vec<CapCutRow>,
    pub(crate) capcut_busy: bool,
    pub(crate) capcut_stop_flag: Arc<AtomicBool>,
    pub(crate) last_summary_md: Option<PathBuf>,
    pub(crate) last_master_vo: Option<PathBuf>,
    pub(crate) last_rough_cut: Option<PathBuf>,

    // Worker event channel & toast
    pub(crate) worker_tx: Sender<WorkerEvent>,
    pub(crate) worker_rx: Receiver<WorkerEvent>,
    pub(crate) toast_msg: String,
    pub(crate) toast_is_error: bool,

    // Cache render-loop (hindari I/O disk & re-parsing per frame)
    pub(crate) cached_cut_plan: Vec<CutSegmentPlan>,
    pub(crate) cached_video_exists: HashSet<String>,
    pub(crate) cached_audio_exists: HashSet<usize>,
    pub(crate) cached_norm_preview: String,
    pub(crate) cached_norm_key: (Option<usize>, usize),
    pub(crate) last_audio_playing: bool,
}

impl JimatStudioApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let project_root = detect_project_root();
        init_log_dir(&project_root);
        log_info("APP", "Memulai JIMAT Studio GPUI v4.7");

        let settings = load_settings(&project_root);
        let glossary = load_glossary(&project_root);
        let default_out = get_default_output_root(&project_root);
        let output_dir = if !settings.last_output_dir.trim().is_empty() {
            PathBuf::from(&settings.last_output_dir)
        } else {
            default_out
        };

        let script_path = if !settings.last_script_path.trim().is_empty()
            && PathBuf::from(&settings.last_script_path).is_file()
        {
            Some(PathBuf::from(&settings.last_script_path))
        } else {
            list_script_files(&project_root).into_iter().next()
        };

        let video_path = if !settings.last_video_path.trim().is_empty()
            && PathBuf::from(&settings.last_video_path).is_file()
        {
            Some(PathBuf::from(&settings.last_video_path))
        } else {
            list_video_files(&project_root).into_iter().next()
        };

        let ref_audio_path = if !settings.last_ref_audio_path.trim().is_empty()
            && PathBuf::from(&settings.last_ref_audio_path).is_file()
        {
            Some(PathBuf::from(&settings.last_ref_audio_path))
        } else {
            list_audio_reference_files(&project_root).into_iter().next()
        };

        let tts_bridge = Arc::new(TtsBridge::new(project_root.clone()));
        let (tts_available, tts_info) = tts_bridge.is_available();

        let raw_script_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, "Tempel naskah / output timestamp AI di sini...", true)
                .with_height(150.0);
            if !settings.script_paste_text.is_empty() {
                ti.set_text(settings.script_paste_text.clone(), cx);
            }
            ti
        });
        let seg_start_input = cx.new(|cx| TextInput::new(cx, "00:00", false));
        let seg_end_input = cx.new(|cx| TextInput::new(cx, "00:15", false));
        let seg_narration_input =
            cx.new(|cx| TextInput::new(cx, "Teks narasi segmen terpilih...", true).with_height(88.0));
        let seg_note_input = cx.new(|cx| TextInput::new(cx, "Catatan visual / editor...", false));
        let ref_text_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, "Transkrip suara referensi (opsional untuk Ultimate Clone)...", false);
            if !settings.voice_ref_text.is_empty() {
                ti.set_text(settings.voice_ref_text.clone(), cx);
            }
            ti
        });
        let glossary_key_input = cx.new(|cx| TextInput::new(cx, "Istilah asli (mis. AI)", false));
        let glossary_val_input = cx.new(|cx| TextInput::new(cx, "Pelafalan (mis. ei ai)", false));

        let (worker_tx, worker_rx) = mpsc::channel();
        let logo_img = png_bytes_to_image(LOGO_PNG.to_vec());

        let mut app = Self {
            project_root,
            settings,
            glossary,
            active_tab: TabId::Timestamp,
            focus_handle: cx.focus_handle(),
            script_path,
            video_path,
            ref_audio_path,
            output_dir,
            cpu_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
            video_info: None,
            detected_crop: None,
            adapters: Vec::new(),
            encoder_profile: None,
            available_encoders: vec!["libx264".to_string()],
            best_encoder: "auto".to_string(),
            effective_hwaccel: String::new(),
            ffmpeg_ok: false,
            segments: Vec::new(),
            validation: ValidationResult::default(),
            source_format: "-".to_string(),
            selected_seg_idx: None,
            undo_stack: Vec::new(),
            include_visual_gaps: true,
            thumb_req_id: 0,
            start_thumb: None,
            end_thumb: None,
            thumb_note: "Pilih segmen untuk preview frame video.".to_string(),
            logo_img,
            raw_script_input,
            seg_start_input,
            seg_end_input,
            seg_narration_input,
            seg_note_input,
            ref_text_input,
            glossary_key_input,
            glossary_val_input,
            cut_running: false,
            cut_stop_flag: Arc::new(AtomicBool::new(false)),
            cut_progress: None,
            cut_parts: BTreeMap::new(),
            cut_summary: None,
            take_sec: 3.0,
            skip_sec: 10.0,
            keep_audio: false,
            skip_existing_clips: true,
            tts_bridge,
            tts_available,
            tts_info,
            voice_running: false,
            voice_stop_flag: Arc::new(AtomicBool::new(false)),
            voice_status: "Siap melakukan sintesis suara.".to_string(),
            voice_done: 0,
            voice_total: 0,
            part_audio_statuses: BTreeMap::new(),
            voice_parts: BTreeMap::new(),
            selected_voice_part: None,
            audio_player: AudioPlayer::new(),
            capcut_rows: Vec::new(),
            capcut_busy: false,
            capcut_stop_flag: Arc::new(AtomicBool::new(false)),
            last_summary_md: None,
            last_master_vo: None,
            last_rough_cut: None,
            worker_tx,
            worker_rx,
            toast_msg: "JIMAT Studio Rust siap digunakan.".to_string(),
            toast_is_error: false,
            cached_cut_plan: Vec::new(),
            cached_video_exists: HashSet::new(),
            cached_audio_exists: HashSet::new(),
            cached_norm_preview: "Pilih part narasi untuk melihat pratinjau normalisasi Bahasa Indonesia.".to_string(),
            cached_norm_key: (None, 0),
            last_audio_playing: false,
        };

        // Load auto-detected script asynchronously at startup (tidak memblokir UI frame pertama)
        if let Some(sp) = app.script_path.clone() {
            let tx = app.worker_tx.clone();
            app.set_toast(format!("Memuat naskah awal: {}...", sp.display()), false);
            std::thread::spawn(move || {
                let res = read_document(&sp);
                let _ = tx.send(WorkerEvent::InitialScriptLoaded {
                    path: sp,
                    result: res,
                });
            });
        }

        // Start background GPU/FFmpeg probe
        app.spawn_hardware_probe(false);
        if let Some(vp) = app.video_path.clone() {
            app.spawn_video_probe(vp);
        }

        // Poll worker events every 50ms for smooth realtime progress bars
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                if this
                    .update(cx, |app, cx| {
                        app.drain_worker_events(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        app
    }

    pub fn video_clips_dir(&self) -> PathBuf {
        self.output_dir.join("01_VIDEO_CLIPS")
    }

    pub fn audio_vo_dir(&self) -> PathBuf {
        self.output_dir.join("02_AUDIO_VO")
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast_msg = msg.into();
        self.toast_is_error = is_error;
    }

    pub fn persist_settings(&mut self, cx: &App) {
        self.settings.last_script_path = self
            .script_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.settings.last_video_path = self
            .video_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.settings.last_ref_audio_path = self
            .ref_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.settings.last_output_dir = self.output_dir.to_string_lossy().to_string();
        self.settings.voice_ref_text = self.ref_text_input.read(cx).text().to_string();
        let raw = self.raw_script_input.read(cx).text();
        if raw.len() <= 32_000 {
            self.settings.script_paste_text = raw.to_string();
        }
        let _ = save_settings(&self.project_root, &self.settings);
    }

    pub fn push_undo(&mut self) {
        if self.undo_stack.len() >= 25 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.segments.clone());
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo_stack.pop() {
            self.segments = prev;
            self.revalidate_and_sync_selection(cx);
            self.set_toast("Undo perubahan segmen diterapkan.", false);
        } else {
            self.set_toast("Tidak ada riwayat undo.", false);
        }
        cx.notify();
    }

    pub fn rebuild_cut_plan_cache(&mut self) {
        let plan = build_cut_plan(
            &self.segments,
            &self.video_clips_dir(),
            self.video_info.as_ref().and_then(|v| v.duration),
            &CutOptions {
                take_sec: self.take_sec,
                skip_sec: self.skip_sec,
                speed: self.settings.video_speed,
                auto_fit: self.settings.video_auto_fit,
                use_310_globally: self.settings.video_310_mode,
                skip_existing: self.skip_existing_clips,
                workers: self.settings.video_workers,
                max_performance: self.settings.video_max_performance,
                hybrid_gpu_cpu: self.settings.video_hybrid_gpu_cpu,
                vo_durations: HashMap::new(),
                ..Default::default()
            },
        );
        self.cached_video_exists.clear();
        for item in &plan {
            if item.output_path.is_file() {
                self.cached_video_exists.insert(item.file_stem.clone());
            }
        }
        self.cached_cut_plan = plan;
    }

    pub fn refresh_audio_exists_cache(&mut self) {
        let audio_dir = self.audio_vo_dir();
        self.cached_audio_exists.clear();
        for seg in &self.segments {
            if seg.is_active()
                && seg.kind == "narration"
                && audio_dir.join(format!("{}.wav", seg.file_stem())).is_file()
            {
                self.cached_audio_exists.insert(seg.part_number);
            }
        }
    }

    pub fn refresh_norm_preview_cache(&mut self) {
        let key = (self.selected_voice_part, self.glossary.len());
        let sel_part = self.selected_voice_part.and_then(|pn| {
            self.segments
                .iter()
                .find(|s| s.is_active() && s.kind == "narration" && s.part_number == pn)
        });
        self.cached_norm_preview = sel_part
            .map(|s| normalize_tts_text(&s.narration, Some(&self.glossary)))
            .unwrap_or_else(|| {
                "Pilih part narasi untuk melihat pratinjau normalisasi Bahasa Indonesia.".to_string()
            });
        self.cached_norm_key = key;
    }

    pub fn refresh_tts_status(&mut self) {
        let (ok, info) = self.tts_bridge.is_available();
        self.tts_available = ok;
        self.tts_info = info;
    }

    pub fn launch_voice_setup(&mut self, cx: &mut Context<Self>) {
        if let Some(script) = find_setup_script(&self.project_root) {
            match safe_open_path(&script) {
                Ok(()) => {
                    self.set_toast(
                        format!(
                            "Membuka {}... Setelah instalasi selesai, klik 'Cek Ulang'.",
                            script.file_name().and_then(|s| s.to_str()).unwrap_or("Setup")
                        ),
                        false,
                    );
                }
                Err(e) => self.set_toast(format!("Gagal membuka installer Voice AI: {e}"), true),
            }
        } else {
            self.set_toast(
                "Script Setup_Voice_AI.bat / Setup.bat tidak ditemukan di folder aplikasi.",
                true,
            );
        }
        cx.notify();
    }

    pub fn switch_tab(&mut self, tab: TabId) {
        self.active_tab = tab;
        match tab {
            TabId::Timestamp => {}
            TabId::Video => self.rebuild_cut_plan_cache(),
            TabId::Voice => {
                self.refresh_tts_status();
                self.refresh_audio_exists_cache();
                self.refresh_norm_preview_cache();
            }
            TabId::CapCut => self.refresh_capcut_rows_fast(),
        }
    }

    pub fn revalidate_and_sync_selection(&mut self, cx: &mut Context<Self>) {
        renumber_segments(&mut self.segments);
        self.validation = validate_segments(&self.segments);
        if let Some(idx) = self.selected_seg_idx {
            if idx >= self.segments.len() {
                self.selected_seg_idx = if self.segments.is_empty() { None } else { Some(0) };
            }
        } else if !self.segments.is_empty() {
            self.selected_seg_idx = Some(0);
        }
        self.load_selected_segment_to_inputs(cx);
        self.refresh_capcut_rows_fast();
        self.rebuild_cut_plan_cache();
        self.refresh_audio_exists_cache();
        self.refresh_norm_preview_cache();
    }

    pub fn load_selected_segment_to_inputs(&mut self, cx: &mut Context<Self>) {
        if let Some(idx) = self.selected_seg_idx
            && let Some(seg) = self.segments.get(idx).cloned()
        {
            self.seg_start_input.update(cx, |t, cx| t.set_text(seg.start.clone(), cx));
            self.seg_end_input.update(cx, |t, cx| t.set_text(seg.end.clone(), cx));
            self.seg_narration_input
                .update(cx, |t, cx| t.set_text(seg.narration.clone(), cx));
            self.seg_note_input
                .update(cx, |t, cx| t.set_text(seg.editor_note.clone(), cx));
            self.spawn_thumbnails_for_segment(seg.start_sec, seg.end_sec);
        }
    }

    pub fn extract_current_script(&mut self, cx: &mut Context<Self>) {
        let raw = self.raw_script_input.read(cx).text().to_string();
        if raw.trim().is_empty() {
            self.set_toast("Naskah masih kosong.", true);
            cx.notify();
            return;
        }
        self.push_undo();
        let fps = self
            .video_info
            .as_ref()
            .map(|v| v.fps)
            .filter(|f| *f > 1.0)
            .unwrap_or(30.0);
        let mut ext = extract_from_script(&raw, fps, true, false);
        if !self.include_visual_gaps {
            for seg in &mut ext.segments {
                if seg.kind == "visual_gap" {
                    seg.status = "ignored".to_string();
                }
            }
        }
        self.segments = ext.segments;
        if self.source_format == "-" {
            self.source_format = ext.source_format;
        }
        self.selected_seg_idx = if self.segments.is_empty() { None } else { Some(0) };
        self.revalidate_and_sync_selection(cx);
        let active_count = self.validation.total_active;
        self.set_toast(
            format!("Berhasil mengekstrak {active_count} segmen aktif ({}).", self.source_format),
            false,
        );
        cx.notify();
    }

    pub fn spawn_hardware_probe(&self, force_refresh: bool) {
        let tx = self.worker_tx.clone();
        let root = self.project_root.clone();
        let req_enc = self.settings.video_encoder.clone();
        std::thread::spawn(move || {
            let ffmpeg_ok = find_ffmpeg(Some(&root)).is_some();
            let profile = detect_encoder_profile(Some(&root), force_refresh);
            let (effective_encoder, healed_notice) =
                resolve_encoder_from_profile(&req_enc, &profile);
            let effective_hwaccel = hwaccel_candidates_for_encoder(&effective_encoder)
                .first()
                .copied()
                .unwrap_or("")
                .to_string();
            let _ = tx.send(WorkerEvent::GpuDetected {
                profile,
                effective_encoder,
                effective_hwaccel,
                healed_notice,
                ffmpeg_ok,
            });
        });
    }

    pub fn spawn_video_probe(&self, video_path: PathBuf) {
        let tx = self.worker_tx.clone();
        let root = self.project_root.clone();
        let auto_crop = self.settings.video_auto_crop;
        std::thread::spawn(move || {
            let info = probe_video_info(&video_path, Some(&root));
            let _ = tx.send(WorkerEvent::VideoProbed {
                path: video_path.clone(),
                info,
            });
            if auto_crop {
                let crop = detect_crop_box(&video_path, Some(&root));
                let _ = tx.send(WorkerEvent::CropDetected {
                    video_path,
                    crop_box: crop,
                });
            }
        });
    }

    pub fn spawn_thumbnails_for_segment(&mut self, start_sec: f64, end_sec: f64) {
        let Some(vp) = self.video_path.clone() else {
            self.thumb_note = "Pilih file video sumber untuk melihat preview frame.".to_string();
            return;
        };
        if !vp.is_file() {
            return;
        }
        self.thumb_req_id += 1;
        let req_id = self.thumb_req_id;
        let tx = self.worker_tx.clone();
        let root = self.project_root.clone();
        self.thumb_note = "Memuat preview frame...".to_string();

        std::thread::spawn(move || {
            let cache_dir = std::env::temp_dir().join("jimat_rust_thumbs");
            let s_png_path = cache_dir.join(format!("start_{req_id}.png"));
            let e_png_path = cache_dir.join(format!("end_{req_id}.png"));
            let s_bytes = extract_preview_frame(&vp, start_sec, &s_png_path, Some(&root))
                .ok()
                .and_then(|p| fs::read(p).ok());
            let e_bytes = extract_preview_frame(&vp, end_sec.max(start_sec + 0.5), &e_png_path, Some(&root))
                .ok()
                .and_then(|p| fs::read(p).ok());
            let _ = fs::remove_file(&s_png_path);
            let _ = fs::remove_file(&e_png_path);
            let _ = tx.send(WorkerEvent::ThumbnailsReady {
                request_id: req_id,
                start_img: s_bytes.and_then(png_bytes_to_image),
                end_img: e_bytes.and_then(png_bytes_to_image),
                note: String::new(),
            });
        });
    }

    pub fn spawn_file_picker(&self, target: PickTarget) {
        let tx = self.worker_tx.clone();
        let start_dir = self.project_root.clone();
        std::thread::spawn(move || {
            let picked = match target {
                PickTarget::ScriptFile => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .add_filter(
                        "Dokumen Naskah",
                        &[
                            "docx", "odt", "pdf", "txt", "md", "rtf", "html", "htm", "xml",
                            "xlsx", "xlsm", "ods", "csv", "tsv", "doc",
                        ],
                    )
                    .pick_file(),
                PickTarget::VideoFile => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .add_filter("Video", &["mp4", "mkv", "mov", "avi", "webm", "m4v", "ts"])
                    .pick_file(),
                PickTarget::RefAudioFile => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .add_filter("Audio Referensi", &["wav", "mp3", "m4a", "flac", "ogg"])
                    .pick_file(),
                PickTarget::OutputDir => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .pick_folder(),
                PickTarget::ProjectOpen => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .add_filter("Proyek JIMAT", &["json", "jimat"])
                    .pick_file(),
                PickTarget::ProjectSave => rfd::FileDialog::new()
                    .set_directory(&start_dir)
                    .set_file_name(DEFAULT_PROJECT_FILE)
                    .add_filter("Proyek JIMAT", &["json", "jimat"])
                    .save_file(),
            };
            let _ = tx.send(WorkerEvent::FilePicked {
                target,
                path: picked,
            });
        });
    }

    pub fn auto_scan_assets(&mut self, cx: &mut Context<Self>) {
        self.cut_parts.clear();
        self.cut_progress = None;
        self.cut_summary = None;
        self.voice_parts.clear();
        self.part_audio_statuses.clear();
        if let Some(sp) = list_script_files(&self.project_root).into_iter().next() {
            self.load_script_file(sp, cx);
        }
        if let Some(vp) = list_video_files(&self.project_root).into_iter().next() {
            self.video_path = Some(vp.clone());
            self.spawn_video_probe(vp);
        }
        if let Some(ap) = list_audio_reference_files(&self.project_root).into_iter().next() {
            self.ref_audio_path = Some(ap);
        }
        self.rebuild_cut_plan_cache();
        self.refresh_audio_exists_cache();
        self.refresh_tts_status();
        self.persist_settings(cx);
        self.spawn_hardware_probe(true);
        self.set_toast("Auto-scan 01_INPUT & deteksi hardware selesai.", false);
        cx.notify();
    }

    pub fn load_script_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match read_document(&path) {
            Ok(doc) => {
                self.script_path = Some(path.clone());
                self.source_format = doc.format;
                self.raw_script_input.update(cx, |t, cx| t.set_text(doc.text, cx));
                self.extract_current_script(cx);
                self.persist_settings(cx);
                if let Some(w) = doc.warnings.first() {
                    self.set_toast(w.clone(), false);
                }
            }
            Err(e) => self.set_toast(format!("Gagal membaca naskah: {e}"), true),
        }
        cx.notify();
    }

    pub fn refresh_capcut_rows_fast(&mut self) {
        self.capcut_rows = build_capcut_rows(
            &self.segments,
            &self.video_clips_dir(),
            &self.audio_vo_dir(),
            self.take_sec,
            self.skip_sec,
            self.settings.voice_speed,
            false,
            Some(&self.project_root),
        );
    }

    pub fn refresh_capcut_rows_probed(&mut self) {
        let segs = self.segments.clone();
        let vdir = self.video_clips_dir();
        let adir = self.audio_vo_dir();
        let take = self.take_sec;
        let skip = self.skip_sec;
        let spd = self.settings.voice_speed;
        let root = self.project_root.clone();
        let tx = self.worker_tx.clone();
        self.capcut_busy = true;
        std::thread::spawn(move || {
            let rows = build_capcut_rows(&segs, &vdir, &adir, take, skip, spd, true, Some(&root));
            let _ = tx.send(WorkerEvent::CapCutRowsReady(rows));
        });
    }

    pub fn start_video_cutting(&mut self, cx: &mut Context<Self>) {
        if self.cut_running {
            return;
        }
        let Some(video_path) = self.video_path.clone() else {
            self.set_toast("Pilih video sumber terlebih dahulu.", true);
            cx.notify();
            return;
        };
        if !self.validation.ok {
            self.set_toast("Validasi timestamp belum lolos. Perbaiki di tab Timestamp.", true);
            cx.notify();
            return;
        }
        self.persist_settings(cx);
        self.cut_running = true;
        self.cut_stop_flag.store(false, Ordering::Relaxed);
        self.cut_summary = None;
        self.cut_progress = None;
        self.cut_parts.clear();

        // Refresh baris CapCut sebelum membaca vo_durations agar Auto-Fit memakai durasi VO aktual
        self.refresh_capcut_rows_fast();

        // Hitung durasi VO nyata jika Auto-Fit aktif
        let mut vo_durations = HashMap::new();
        if self.settings.video_auto_fit {
            for r in &self.capcut_rows {
                if r.vo_exists && r.vo_duration > 0.2 {
                    vo_durations.insert(r.part_number, r.vo_duration);
                }
            }
        }

        let opts = CutOptions {
            encoder: self.settings.video_encoder.clone(),
            crf: self.settings.video_crf,
            preset: self.settings.video_preset.clone(),
            hw_decode: self.settings.video_hw_decode,
            auto_crop: self.settings.video_auto_crop,
            crop_box: self
                .settings
                .video_crop_box
                .clone()
                .or_else(|| self.detected_crop.clone()),
            aspect_mode: self.settings.video_aspect_mode.clone(),
            blur_bg: self.settings.video_blur_bg,
            mirror: self.settings.video_mirror,
            speed: self.settings.video_speed,
            pitch_keep: self.settings.video_pitch_keep,
            take_sec: self.take_sec,
            skip_sec: self.skip_sec,
            auto_fit: self.settings.video_auto_fit,
            auto_fit_tolerance: self.settings.video_auto_fit_tolerance,
            use_310_globally: self.settings.video_310_mode,
            keep_audio: self.keep_audio,
            skip_existing: self.skip_existing_clips,
            workers: self.settings.video_workers,
            max_performance: self.settings.video_max_performance,
            hybrid_gpu_cpu: self.settings.video_hybrid_gpu_cpu,
            vo_durations,
        };

        let out_dir = self.video_clips_dir();
        let initial_plan = build_cut_plan(
            &self.segments,
            &out_dir,
            self.video_info.as_ref().and_then(|v| v.duration),
            &opts,
        );
        for item in &initial_plan {
            self.cut_parts.insert(
                item.file_stem.clone(),
                CutPartLive {
                    pct: if item.will_skip { 100.0 } else { 0.0 },
                    chunk_done: 0,
                    chunk_total: item.chunks.len().max(1),
                    state: if item.will_skip {
                        CutPartState::Skipped
                    } else {
                        CutPartState::Queued
                    },
                    label: if item.will_skip {
                        "Skip (sudah ada)".to_string()
                    } else {
                        "Antre".to_string()
                    },
                    encoder: String::new(),
                },
            );
        }

        let segs = self.segments.clone();
        let root = self.project_root.clone();
        let stop = Arc::clone(&self.cut_stop_flag);
        let tx = self.worker_tx.clone();

        std::thread::spawn(move || {
            let res = cut_all_segments(&video_path, &segs, &out_dir, &opts, Some(&root), stop, |p| {
                let _ = tx.send(WorkerEvent::CutProgress(p));
            });
            let _ = tx.send(WorkerEvent::CutFinished(res));
        });
        self.set_toast("Memulai pemotongan video paralel...", false);
        cx.notify();
    }

    pub fn start_voice_batch(&mut self, single_part: Option<usize>, cx: &mut Context<Self>) {
        if self.voice_running {
            return;
        }
        self.refresh_tts_status();
        if !self.tts_available {
            self.set_toast(format!("Sidecar TTS belum tersedia: {}", self.tts_info), true);
            cx.notify();
            return;
        }
        let targets: Vec<TimestampSegment> = self
            .segments
            .iter()
            .filter(|s| {
                s.is_active()
                    && s.kind == "narration"
                    && !s.narration.trim().is_empty()
                    && single_part.map(|p| s.part_number == p).unwrap_or(true)
            })
            .cloned()
            .collect();
        if targets.is_empty() {
            self.set_toast("Tidak ada segmen narasi aktif untuk disintesis.", true);
            cx.notify();
            return;
        }

        self.persist_settings(cx);
        self.voice_running = true;
        self.voice_stop_flag.store(false, Ordering::Relaxed);
        self.voice_done = 0;
        self.voice_total = targets.len();
        self.voice_status = "Menyiapkan worker pool TTS paralel...".to_string();
        for seg in &targets {
            self.voice_parts.insert(
                seg.part_number,
                VoicePartLive {
                    pct: 0.0,
                    running: false,
                    label: "Antre".to_string(),
                },
            );
        }

        let bridge = Arc::clone(&self.tts_bridge);
        let audio_dir = self.audio_vo_dir();
        let engine = self.settings.voice_engine.clone();
        let ref_audio = self.ref_audio_path.clone();
        let ref_text = self.ref_text_input.read(cx).text().trim().to_string();
        let vox_params = TtsVoxParams {
            reference_audio: ref_audio.as_ref().map(|p| p.to_string_lossy().to_string()),
            reference_text: if self.settings.voice_clone_mode && !ref_text.is_empty() {
                Some(ref_text)
            } else {
                None
            },
            cfg_value: self.settings.voice_cfg_value,
            inference_timesteps: self.settings.voice_steps,
            speed: self.settings.voice_speed,
            normalize: self.settings.voice_normalize,
        };
        let draft_params = TtsDraftParams {
            voice: self.settings.voice_draft_name.clone(),
            rate: self.settings.voice_draft_rate.clone(),
            pitch: self.settings.voice_draft_pitch.clone(),
        };
        let glossary = self.glossary.clone();
        let skip_existing = self.settings.voice_skip_existing && single_part.is_none();
        let req_workers = self.settings.voice_workers;
        let max_perf = self.settings.video_max_performance;
        let clean_ref = ref_audio.clone();
        let root = self.project_root.clone();
        let stop = Arc::clone(&self.voice_stop_flag);
        let tx = self.worker_tx.clone();

        std::thread::spawn(move || {
            let _ = fs::create_dir_all(&audio_dir);
            let mut effective_vox = vox_params;
            if engine != "draft"
                && let Some(ref raw_ref) = clean_ref
                && let Some(ffmpeg) = find_ffmpeg(Some(&root))
                && let Ok(cleaned) = prepare_clean_voice_reference(
                    raw_ref,
                    &audio_dir.join(".ref_cache"),
                    &ffmpeg,
                    12.0,
                )
            {
                effective_vox.reference_audio = Some(cleaned.to_string_lossy().to_string());
            }

            let summary = bridge.run_batch_parallel(
                &targets,
                &audio_dir,
                &engine,
                &effective_vox,
                &draft_params,
                &glossary,
                skip_existing,
                req_workers,
                max_perf,
                stop,
                |ev| match ev {
                    VoiceBatchEvent::PartProgress {
                        part_number,
                        pct,
                        message,
                    } => {
                        let _ = tx.send(WorkerEvent::VoicePartProgress {
                            part_number,
                            pct,
                            message,
                        });
                    }
                    VoiceBatchEvent::PartDone {
                        part_number,
                        result,
                    } => {
                        let _ = tx.send(WorkerEvent::VoicePartDone {
                            part_number,
                            result,
                        });
                    }
                },
            );

            let _ = tx.send(WorkerEvent::VoiceBatchFinished {
                generated: summary.generated,
                skipped: summary.skipped,
                failed: summary.failed,
                stopped: summary.stopped,
            });
        });
        cx.notify();
    }

    pub fn start_voice_test(&mut self, cx: &mut Context<Self>) {
        if self.voice_running {
            return;
        }
        self.refresh_tts_status();
        if !self.tts_available {
            self.set_toast(format!("Sidecar TTS belum tersedia: {}", self.tts_info), true);
            cx.notify();
            return;
        }
        self.voice_running = true;
        self.voice_stop_flag.store(false, Ordering::Relaxed);
        self.voice_status = "Menghasilkan test suara...".to_string();

        let bridge = Arc::clone(&self.tts_bridge);
        let test_wav = self.audio_vo_dir().join("_TEST_VOICE_PREVIEW.wav");
        let engine = self.settings.voice_engine.clone();
        let ref_audio = self
            .ref_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        let ref_text = self.ref_text_input.read(cx).text().trim().to_string();
        let vox = TtsVoxParams {
            reference_audio: ref_audio,
            reference_text: if self.settings.voice_clone_mode && !ref_text.is_empty() {
                Some(ref_text)
            } else {
                None
            },
            cfg_value: self.settings.voice_cfg_value,
            inference_timesteps: self.settings.voice_steps,
            speed: self.settings.voice_speed,
            normalize: self.settings.voice_normalize,
        };
        let draft = TtsDraftParams {
            voice: self.settings.voice_draft_name.clone(),
            rate: self.settings.voice_draft_rate.clone(),
            pitch: self.settings.voice_draft_pitch.clone(),
        };
        let glossary = self.glossary.clone();
        let stop = Arc::clone(&self.voice_stop_flag);
        let tx = self.worker_tx.clone();

        std::thread::spawn(move || {
            let sample = "Halo, ini adalah uji coba suara JIMAT Studio versi Rust.";
            let res = bridge.generate_segment_audio(
                sample,
                &test_wav,
                &engine,
                &vox,
                &draft,
                &glossary,
                &stop,
                |msg| {
                    let _ = tx.send(WorkerEvent::VoiceStatus(msg.to_string()));
                },
            );
            let _ = tx.send(WorkerEvent::VoiceTestFinished(res));
        });
        cx.notify();
    }

    pub fn export_capcut_summary(&mut self, cx: &mut Context<Self>) {
        self.refresh_capcut_rows_fast();
        let path = self.output_dir.join("CAPCUT_SUMMARY.md");
        match write_capcut_summary(&path, &self.capcut_rows) {
            Ok(p) => {
                self.last_summary_md = Some(p.clone());
                self.set_toast(format!("CAPCUT_SUMMARY.md tersimpan: {}", p.display()), false);
            }
            Err(e) => self.set_toast(e, true),
        }
        cx.notify();
    }

    pub fn export_capcut_csv(&mut self, cx: &mut Context<Self>) {
        self.refresh_capcut_rows_fast();
        let path = self.output_dir.join("CAPCUT_SUMMARY.csv");
        match write_capcut_csv(&path, &self.capcut_rows) {
            Ok(p) => self.set_toast(format!("CSV CapCut tersimpan: {}", p.display()), false),
            Err(e) => self.set_toast(e, true),
        }
        cx.notify();
    }

    pub fn export_capcut_srt(&mut self, cx: &mut Context<Self>) {
        self.refresh_capcut_rows_fast();
        let path = self.output_dir.join("CAPCUT_SUBTITLE.srt");
        match write_capcut_srt(&path, &self.segments, &self.capcut_rows, self.settings.voice_pause_ms) {
            Ok(p) => self.set_toast(format!("Subtitle SRT tersimpan: {}", p.display()), false),
            Err(e) => self.set_toast(e, true),
        }
        cx.notify();
    }

    pub fn export_capcut_master_vo(&mut self, cx: &mut Context<Self>) {
        if self.capcut_busy {
            return;
        }
        self.refresh_capcut_rows_fast();
        self.capcut_busy = true;
        let rows = self.capcut_rows.clone();
        let out = self.output_dir.join("CAPCUT_MASTER_VO.wav");
        let pause = self.settings.voice_pause_ms;
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let res = export_master_vo_track(&out, &rows, pause);
            let _ = tx.send(WorkerEvent::MasterVoFinished(res));
        });
        self.set_toast("Menggabungkan Master VO (.wav)...", false);
        cx.notify();
    }

    pub fn start_rough_cut_render(&mut self, cx: &mut Context<Self>) {
        if self.capcut_busy {
            return;
        }
        self.refresh_capcut_rows_fast();
        self.capcut_busy = true;
        self.capcut_stop_flag.store(false, Ordering::Relaxed);
        let proj = self.output_dir.clone();
        let rows = self.capcut_rows.clone();
        let master = self.output_dir.join("CAPCUT_MASTER_VO.wav");
        let pause = self.settings.voice_pause_ms;
        let root = self.project_root.clone();
        let pref_enc = self.settings.video_encoder.clone();
        let stop = Arc::clone(&self.capcut_stop_flag);
        let tx = self.worker_tx.clone();

        std::thread::spawn(move || {
            let master_opt = if master.is_file() {
                Some(master)
            } else {
                export_master_vo_track(&master, &rows, pause).ok()
            };
            let res = render_rough_cut_preview_with_encoder(
                &proj,
                &rows,
                master_opt.as_deref(),
                &pref_enc,
                Some(&root),
                &stop,
            );
            let _ = tx.send(WorkerEvent::RoughCutFinished(res));
        });
        self.set_toast("Merender ROUGH_CUT_PREVIEW.mp4...", false);
        cx.notify();
    }

    pub fn save_current_project_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let proj = ProjectData {
            schema_version: jimat_core::settings::PROJECT_SCHEMA_VERSION,
            name: self
                .script_path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("JIMAT Project")
                .to_string(),
            saved_at: String::new(),
            script_path: self
                .script_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            video_path: self
                .video_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            ref_audio_path: self
                .ref_audio_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            output_dir: self.output_dir.to_string_lossy().to_string(),
            raw_script_text: self.raw_script_input.read(cx).text().to_string(),
            segments: self.segments.clone(),
            glossary: self.glossary.clone(),
            settings_snapshot: serde_json::to_value(&self.settings).ok(),
        };
        match save_project(&path, proj) {
            Ok(()) => self.set_toast(format!("Proyek disimpan: {}", path.display()), false),
            Err(e) => self.set_toast(e, true),
        }
        cx.notify();
    }

    fn is_disallowed_system_path(p: &Path) -> bool {
        let s = p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
        let stripped = s.strip_prefix("\\\\?\\").unwrap_or(&s);
        stripped.contains(":\\windows\\")
            || stripped.ends_with(":\\windows")
            || stripped.contains(":\\program files\\")
            || stripped.contains(":\\program files (x86)\\")
            || stripped.contains("\\system32\\")
    }

    pub fn load_project_from(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match load_project(&path) {
            Ok(proj) => {
                if !proj.output_dir.is_empty() {
                    let candidate_out = PathBuf::from(&proj.output_dir);
                    if Self::is_disallowed_system_path(&candidate_out) {
                        self.set_toast(
                            format!(
                                "Ditolak: output_dir proyek mengarah ke folder sistem ({}).",
                                candidate_out.display()
                            ),
                            true,
                        );
                        cx.notify();
                        return;
                    }
                    self.output_dir = candidate_out;
                }
                self.cut_parts.clear();
                self.cut_progress = None;
                self.cut_summary = None;
                self.voice_parts.clear();
                self.part_audio_statuses.clear();
                self.selected_voice_part = None;

                if let Some(snap) = proj.settings_snapshot
                    && let Ok(mut restored) = serde_json::from_value::<AppSettings>(snap)
                {
                    restored.last_output_dir = self.output_dir.to_string_lossy().to_string();
                    self.settings = restored;
                }
                if !proj.script_path.is_empty() {
                    self.script_path = Some(PathBuf::from(&proj.script_path));
                }
                if !proj.video_path.is_empty() {
                    let vp = PathBuf::from(&proj.video_path);
                    self.video_path = Some(vp.clone());
                    self.spawn_video_probe(vp);
                }
                if !proj.ref_audio_path.is_empty() {
                    self.ref_audio_path = Some(PathBuf::from(&proj.ref_audio_path));
                }
                if !proj.raw_script_text.is_empty() {
                    self.raw_script_input
                        .update(cx, |t, cx| t.set_text(proj.raw_script_text, cx));
                }
                self.segments = proj.segments;
                if !proj.glossary.is_empty() {
                    self.glossary = proj.glossary;
                    let _ = save_glossary(&self.project_root, &self.glossary);
                }
                self.selected_seg_idx = if self.segments.is_empty() { None } else { Some(0) };
                self.revalidate_and_sync_selection(cx);
                self.persist_settings(cx);
                self.spawn_hardware_probe(false);
                self.set_toast(format!("Proyek dimuat: {}", proj.name), false);
            }
            Err(e) => self.set_toast(e, true),
        }
        cx.notify();
    }

    pub fn drain_worker_events(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        while let Ok(ev) = self.worker_rx.try_recv() {
            dirty = true;
            match ev {
                WorkerEvent::GpuDetected {
                    profile,
                    effective_encoder,
                    effective_hwaccel,
                    healed_notice,
                    ffmpeg_ok,
                } => {
                    self.adapters = profile.gpus.clone();
                    self.available_encoders = profile.available.clone();
                    self.encoder_profile = Some(profile);
                    self.best_encoder = effective_encoder;
                    self.effective_hwaccel = effective_hwaccel;
                    self.ffmpeg_ok = ffmpeg_ok;
                    if let Some(msg) = healed_notice {
                        self.settings.video_encoder = "auto".to_string();
                        self.persist_settings(cx);
                        self.set_toast(msg, false);
                    }
                }
                WorkerEvent::InitialScriptLoaded { path, result } => {
                    match result {
                        Ok(doc) => {
                            self.script_path = Some(path);
                            self.source_format = doc.format;
                            self.raw_script_input
                                .update(cx, |ti, cx| ti.set_text(doc.text, cx));
                            self.extract_current_script(cx);
                        }
                        Err(e) => {
                            self.set_toast(format!("Gagal membaca naskah awal: {e}"), true);
                        }
                    }
                }
                WorkerEvent::VideoProbed { path, info } => {
                    if self.video_path.as_ref() == Some(&path) {
                        self.video_info = info;
                        self.rebuild_cut_plan_cache();
                    }
                }
                WorkerEvent::CropDetected {
                    video_path,
                    crop_box,
                } => {
                    if self.video_path.as_ref() == Some(&video_path) {
                        self.detected_crop = crop_box;
                    }
                }
                WorkerEvent::ThumbnailsReady {
                    request_id,
                    start_img,
                    end_img,
                    note,
                } => {
                    if request_id == self.thumb_req_id {
                        self.start_thumb = start_img;
                        self.end_thumb = end_img;
                        self.thumb_note = note;
                    }
                }
                WorkerEvent::CutProgress(p) => {
                    if matches!(p.state, CutPartState::Done | CutPartState::Skipped) {
                        self.cached_video_exists.insert(p.file_stem.clone());
                    }
                    self.cut_parts.insert(
                        p.file_stem.clone(),
                        CutPartLive {
                            pct: p.part_pct,
                            chunk_done: p.chunk_done,
                            chunk_total: p.chunk_total,
                            state: p.state,
                            label: p.message.clone(),
                            encoder: p.active_encoder.clone(),
                        },
                    );
                    self.cut_progress = Some(p);
                }
                WorkerEvent::CutFinished(res) => {
                    self.cut_running = false;
                    self.rebuild_cut_plan_cache();
                    match res {
                        Ok(summary) => {
                            let msg = format!(
                                "Potong video selesai: {} dirender, {} skip, {} gagal ({:.1}s, {}).",
                                summary.rendered,
                                summary.skipped,
                                summary.failed.len(),
                                summary.elapsed_sec,
                                summary.active_encoder
                            );
                            self.set_toast(msg, !summary.failed.is_empty());
                            self.cut_summary = Some(summary);
                            self.refresh_capcut_rows_fast();
                        }
                        Err(e) => self.set_toast(format!("Potong video gagal: {e}"), true),
                    }
                }
                WorkerEvent::VoiceStatus(msg) => {
                    self.voice_status = msg;
                }
                WorkerEvent::VoicePartProgress {
                    part_number,
                    pct,
                    message,
                } => {
                    self.voice_parts.insert(
                        part_number,
                        VoicePartLive {
                            pct,
                            running: true,
                            label: message.clone(),
                        },
                    );
                    self.part_audio_statuses.insert(part_number, message.clone());
                    self.voice_status = format!("Part_{part_number:03}: {message}");
                }
                WorkerEvent::VoicePartDone {
                    part_number,
                    result,
                } => {
                    self.voice_done += 1;
                    match result {
                        Ok(p) => {
                            self.cached_audio_exists.insert(part_number);
                            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("wav");
                            self.voice_parts.insert(
                                part_number,
                                VoicePartLive {
                                    pct: 100.0,
                                    running: false,
                                    label: format!("Selesai ({fname})"),
                                },
                            );
                            self.part_audio_statuses
                                .insert(part_number, format!("Selesai ({fname})"));
                        }
                        Err(e) => {
                            self.voice_parts.insert(
                                part_number,
                                VoicePartLive {
                                    pct: 0.0,
                                    running: false,
                                    label: format!("Gagal: {e}"),
                                },
                            );
                            self.part_audio_statuses
                                .insert(part_number, format!("Gagal: {e}"));
                        }
                    }
                }
                WorkerEvent::VoiceBatchFinished {
                    generated,
                    skipped,
                    failed,
                    stopped,
                } => {
                    self.voice_running = false;
                    let msg = if stopped {
                        format!("Generate VO dihentikan ({generated} selesai).")
                    } else {
                        format!(
                            "Generate VO selesai: {generated} dibuat, {skipped} skip, {} gagal.",
                            failed.len()
                        )
                    };
                    self.voice_status = msg.clone();
                    self.set_toast(msg, !failed.is_empty());
                    self.refresh_audio_exists_cache();
                    self.refresh_capcut_rows_fast();
                }
                WorkerEvent::VoiceTestFinished(res) => {
                    self.voice_running = false;
                    match res {
                        Ok(wav) => {
                            self.voice_status = "Test suara siap diputar.".to_string();
                            self.audio_player.play_file(&wav);
                            self.set_toast("Test suara selesai, memutar preview...", false);
                        }
                        Err(e) => {
                            self.voice_status = format!("Test suara gagal: {e}");
                            self.set_toast(format!("Test suara gagal: {e}"), true);
                        }
                    }
                }
                WorkerEvent::CapCutRowsReady(rows) => {
                    self.capcut_busy = false;
                    self.capcut_rows = rows;
                    self.set_toast("Tabel sinkronisasi CapCut diperbarui.", false);
                }
                WorkerEvent::MasterVoFinished(res) => {
                    self.capcut_busy = false;
                    match res {
                        Ok(p) => {
                            self.last_master_vo = Some(p.clone());
                            self.set_toast(format!("CAPCUT_MASTER_VO.wav tersimpan: {}", p.display()), false);
                        }
                        Err(e) => self.set_toast(format!("Master VO gagal: {e}"), true),
                    }
                }
                WorkerEvent::RoughCutFinished(res) => {
                    self.capcut_busy = false;
                    match res {
                        Ok(p) => {
                            self.last_rough_cut = Some(p.clone());
                            self.set_toast(format!("Rough Cut selesai: {}", p.display()), false);
                        }
                        Err(e) => self.set_toast(format!("Rough Cut gagal: {e}"), true),
                    }
                }
                WorkerEvent::FilePicked { target, path } => {
                    if let Some(p) = path {
                        match target {
                            PickTarget::ScriptFile => self.load_script_file(p, cx),
                            PickTarget::VideoFile => {
                                self.video_path = Some(p.clone());
                                self.spawn_video_probe(p);
                                self.persist_settings(cx);
                            }
                            PickTarget::RefAudioFile => {
                                self.ref_audio_path = Some(p);
                                self.persist_settings(cx);
                            }
                            PickTarget::OutputDir => {
                                self.output_dir = p;
                                self.persist_settings(cx);
                                self.rebuild_cut_plan_cache();
                                self.refresh_audio_exists_cache();
                                self.refresh_capcut_rows_fast();
                            }
                            PickTarget::ProjectOpen => self.load_project_from(p, cx),
                            PickTarget::ProjectSave => self.save_current_project_to(p, cx),
                        }
                    }
                }
                WorkerEvent::Toast { message, is_error } => {
                    self.set_toast(message, is_error);
                }
            }
        }
        let now_playing = self.audio_player.snapshot().is_playing;
        if now_playing != self.last_audio_playing {
            self.last_audio_playing = now_playing;
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }

    fn on_tab_timestamp(&mut self, _: &TabTimestamp, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(TabId::Timestamp);
        cx.notify();
    }
    fn on_tab_video(&mut self, _: &TabVideo, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(TabId::Video);
        cx.notify();
    }
    fn on_tab_voice(&mut self, _: &TabVoice, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(TabId::Voice);
        cx.notify();
    }
    fn on_tab_capcut(&mut self, _: &TabCapCut, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab(TabId::CapCut);
        cx.notify();
    }
    fn on_save_action(&mut self, _: &SaveAction, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.output_dir.join("TIMESTAMPS_MANIFEST.txt");
        match save_manifest(&p, &self.segments) {
            Ok(()) => self.set_toast(format!("Manifest tersimpan: {}", p.display()), false),
            Err(e) => self.set_toast(e, true),
        }
        self.persist_settings(cx);
        cx.notify();
    }
    fn on_undo_action(&mut self, _: &UndoAction, _: &mut Window, cx: &mut Context<Self>) {
        self.undo(cx);
    }
    fn on_refresh_action(&mut self, _: &RefreshAction, _: &mut Window, cx: &mut Context<Self>) {
        self.auto_scan_assets(cx);
    }

    fn file_label(path: &Option<PathBuf>, empty: &str) -> String {
        path.as_ref()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| empty.to_string())
    }
}

impl Focusable for JimatStudioApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for JimatStudioApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let script_name = Self::file_label(&self.script_path, "Belum ada skrip");
        let video_name = Self::file_label(&self.video_path, "Belum ada video");
        let audio_name = Self::file_label(&self.ref_audio_path, "Belum ada ref suara");
        let out_name = self.output_dir.to_string_lossy().to_string();

        let vid_meta_badge = if let Some(ref vi) = self.video_info {
            format!(
                "{}x{} @ {:.1}fps ({:.0}s)",
                vi.width,
                vi.height,
                vi.fps,
                vi.duration.unwrap_or(0.0)
            )
        } else {
            "Video belum diprobe".to_string()
        };

        let stage_tab = |id: &'static str, tab: TabId, num: &str, title: &str, active: TabId, cx: &mut Context<Self>| {
            let is_active = tab == active;
            div()
                .id(id)
                .flex_1()
                .px_3()
                .py_2()
                .rounded(px(7.0))
                .border_1()
                .border_color(if is_active {
                    theme::accent()
                } else {
                    theme::border()
                })
                .bg(if is_active {
                    theme::control_hover()
                } else {
                    theme::surface_alt()
                })
                .cursor_pointer()
                .hover(|s| s.bg(theme::control()))
                .flex()
                .items_center()
                .gap_2()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_tab(tab);
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(22.0))
                        .h(px(22.0))
                        .rounded(px(11.0))
                        .bg(if is_active {
                            theme::accent()
                        } else {
                            theme::control()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme::text())
                        .child(num.to_string()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(if is_active {
                            gpui::FontWeight::BOLD
                        } else {
                            gpui::FontWeight::SEMIBOLD
                        })
                        .text_color(if is_active {
                            theme::text()
                        } else {
                            theme::text_muted()
                        })
                        .child(title.to_string()),
                )
        };

        let active_body = match self.active_tab {
            TabId::Timestamp => self.render_timestamp_tab(window, cx),
            TabId::Video => self.render_video_tab(window, cx),
            TabId::Voice => self.render_voice_tab(window, cx),
            TabId::CapCut => self.render_capcut_tab(window, cx),
        };

        div()
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::on_tab_timestamp))
            .on_action(cx.listener(Self::on_tab_video))
            .on_action(cx.listener(Self::on_tab_voice))
            .on_action(cx.listener(Self::on_tab_capcut))
            .on_action(cx.listener(Self::on_save_action))
            .on_action(cx.listener(Self::on_undo_action))
            .on_action(cx.listener(Self::on_refresh_action))
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .flex()
            .flex_col()
            .p_3()
            .gap_2p5()
            // 1. Header Bar
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .rounded(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .children(self.logo_img.clone().map(|logo| {
                                img(ImageSource::Image(logo)).w(px(28.0)).h(px(28.0))
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .child("JIMAT STUDIO v4.7 (Rust Desktop)"),
                                    )
                                    .child(muted_label(
                                        "Recap Workflow: Timestamp -> Potong Video -> AI Voiceover -> CapCut",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge(
                                format!("FFmpeg: {}", if self.ffmpeg_ok { "Siap" } else { "Hilang" }),
                                if self.ffmpeg_ok { theme::success() } else { theme::danger() },
                                if self.ffmpeg_ok { theme::success_bg() } else { theme::danger_bg() },
                                if self.ffmpeg_ok { theme::success_border() } else { theme::danger_border() },
                            ))
                            .child(badge(
                                if !self.effective_hwaccel.is_empty() && self.best_encoder != "libx264" {
                                    format!("GPU: {} ({})", self.best_encoder, self.effective_hwaccel)
                                } else if self.best_encoder == "libx264" {
                                    "CPU: libx264".to_string()
                                } else {
                                    format!("GPU: {}", self.best_encoder)
                                },
                                theme::text(),
                                theme::surface_alt(),
                                theme::border_strong(),
                            ))
                            .child(
                                button("btn-auto-scan", "Auto-Scan 01_INPUT", BtnVariant::Secondary, false)
                                    .on_click(cx.listener(|this, _, _, cx| this.auto_scan_assets(cx))),
                            )
                            .child(
                                button("btn-load-proj", "Muat Proyek", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.spawn_file_picker(PickTarget::ProjectOpen);
                                    })),
                            )
                            .child(
                                button("btn-save-proj", "Simpan Proyek", BtnVariant::Primary, false)
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.spawn_file_picker(PickTarget::ProjectSave);
                                    })),
                            ),
                    ),
            )
            // 2. Media Strip
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .rounded(px(8.0))
                    .child(
                        button("pick-script", format!("Skrip: {script_name}"), BtnVariant::Secondary, false)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.spawn_file_picker(PickTarget::ScriptFile);
                            })),
                    )
                    .child(
                        button("pick-video", format!("Video: {video_name}"), BtnVariant::Secondary, false)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.spawn_file_picker(PickTarget::VideoFile);
                            })),
                    )
                    .child(
                        button("pick-ref", format!("Ref Suara: {audio_name}"), BtnVariant::Secondary, false)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.spawn_file_picker(PickTarget::RefAudioFile);
                            })),
                    )
                    .child(
                        button("pick-out", format!("Output: {out_name}"), BtnVariant::Ghost, false)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.spawn_file_picker(PickTarget::OutputDir);
                            })),
                    )
                    .child(
                        button("open-out", "Buka Folder", BtnVariant::Ghost, false).on_click(
                            cx.listener(|this, _, _, cx| {
                                let _ = fs::create_dir_all(&this.output_dir);
                                if let Err(e) = safe_open_path(&this.output_dir) {
                                    this.set_toast(e, true);
                                    cx.notify();
                                }
                            }),
                        ),
                    )
                    .child(div().flex_1())
                    .child(badge(
                        SharedString::from(vid_meta_badge),
                        theme::text_muted(),
                        theme::surface_row(),
                        theme::border(),
                    )),
            )
            // 3. Stage Stepper Bar
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(stage_tab("tab-1", TabId::Timestamp, "1", "JIMAT TIMESTAMP (Ctrl+1)", self.active_tab, cx))
                    .child(stage_tab("tab-2", TabId::Video, "2", "JIMAT 310 VIDEO (Ctrl+2)", self.active_tab, cx))
                    .child(stage_tab("tab-3", TabId::Voice, "3", "JIMAT VOICE AI (Ctrl+3)", self.active_tab, cx))
                    .child(stage_tab("tab-4", TabId::CapCut, "4", "OUTPUT CAPCUT (Ctrl+4)", self.active_tab, cx)),
            )
            // 4. Tab Content
            .child(div().flex_1().min_h_0().flex().child(active_body))
            // 5. Status Footer
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1p5()
                    .bg(if self.toast_is_error {
                        theme::danger_bg()
                    } else {
                        theme::surface()
                    })
                    .border_1()
                    .border_color(if self.toast_is_error {
                        theme::danger_border()
                    } else {
                        theme::border()
                    })
                    .rounded(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(if self.toast_is_error {
                                theme::danger()
                            } else {
                                theme::text()
                            })
                            .child(self.toast_msg.clone()),
                    )
                    .child(muted_label(format!(
                        "Segmen aktif: {} | Tekan Ctrl+S simpan manifest, F5 auto-scan",
                        self.validation.total_active
                    ))),
            )
    }
}
