#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod components;
mod state;
mod theme;
mod views;

use crate::app::{JimatStudioApp, bind_app_keys};
use crate::components::text_input::bind_text_input_keys;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_platform::application;
use jimat_core::crash_guard::{init_log_dir, install_panic_hook};
use jimat_core::settings::{detect_project_root, load_settings};
use jimat_core::tts_bridge::TtsBridge;
use jimat_core::video_cutter::{detect_gpu_adapters, find_ffmpeg};

use std::io::Write;

fn run_smoke_check() -> i32 {
    let root = detect_project_root();
    init_log_dir(&root);
    let settings = load_settings(&root);
    let ffmpeg = find_ffmpeg(Some(&root));
    let gpus = detect_gpu_adapters(false);
    let bridge = TtsBridge::new(root.clone());
    let (tts_ok, tts_msg) = bridge.is_available();
    let _ = writeln!(
        std::io::stdout(),
        "JIMAT_SMOKE_OK root={} ffmpeg={} gpus={} tts_ok={} ({}) crf={} max_perf={} hybrid={}",
        root.display(),
        ffmpeg.is_some(),
        gpus.len(),
        tts_ok,
        tts_msg,
        settings.video_crf,
        settings.video_max_performance,
        settings.video_hybrid_gpu_cpu
    );
    0
}

fn main() {
    let root = detect_project_root();
    init_log_dir(&root);
    install_panic_hook();

    if std::env::args().any(|a| a == "--smoke-check") {
        std::process::exit(run_smoke_check());
    }

    application().run(|cx: &mut App| {
        bind_text_input_keys(cx);
        bind_app_keys(cx);

        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("JIMAT Studio v4.7 (Rust Desktop)".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_window, cx| cx.new(JimatStudioApp::new),
        )
        .detach();
        cx.activate(true);
    });
}
