//! Shared state dan event saluran worker-ke-UI untuk JIMAT Studio GPUI.

use gpui::{Image, ImageFormat};
use jimat_core::capcut_packager::CapCutRow;
use jimat_core::document_reader::DocumentReadResult;
use jimat_core::video_cutter::{
    CutBatchSummary, CutPartState, CutProgress, EncoderProfile, VideoInfo,
};
use std::path::PathBuf;
use std::sync::Arc;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct CutPartLive {
    pub pct: f32,
    pub chunk_done: usize,
    pub chunk_total: usize,
    pub state: CutPartState,
    pub label: String,
    pub encoder: String,
}

#[derive(Debug, Clone)]
pub struct VoicePartLive {
    pub pct: f32,
    pub running: bool,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabId {
    Timestamp,
    Video,
    Voice,
    CapCut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickTarget {
    ScriptFile,
    VideoFile,
    RefAudioFile,
    OutputDir,
    ProjectOpen,
    ProjectSave,
}

pub enum WorkerEvent {
    GpuDetected {
        profile: EncoderProfile,
        effective_encoder: String,
        effective_hwaccel: String,
        healed_notice: Option<String>,
        ffmpeg_ok: bool,
    },
    InitialScriptLoaded {
        path: PathBuf,
        result: Result<DocumentReadResult, String>,
    },
    VideoProbed {
        path: PathBuf,
        info: Option<VideoInfo>,
    },
    CropDetected {
        video_path: PathBuf,
        crop_box: Option<String>,
    },
    ThumbnailsReady {
        request_id: u64,
        start_img: Option<Arc<Image>>,
        end_img: Option<Arc<Image>>,
        note: String,
    },
    CutProgress(CutProgress),
    CutFinished(Result<CutBatchSummary, String>),
    VoiceStatus(String),
    VoicePartProgress {
        part_number: usize,
        pct: f32,
        message: String,
    },
    VoicePartDone {
        part_number: usize,
        result: Result<PathBuf, String>,
    },
    VoiceBatchFinished {
        generated: usize,
        skipped: usize,
        failed: Vec<String>,
        stopped: bool,
    },
    VoiceTestFinished(Result<PathBuf, String>),
    CapCutRowsReady(Vec<CapCutRow>),
    MasterVoFinished(Result<PathBuf, String>),
    RoughCutFinished(Result<PathBuf, String>),
    FilePicked {
        target: PickTarget,
        path: Option<PathBuf>,
    },
    #[allow(dead_code)]
    Toast {
        message: String,
        is_error: bool,
    },
}

pub fn png_bytes_to_image(bytes: Vec<u8>) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
}
