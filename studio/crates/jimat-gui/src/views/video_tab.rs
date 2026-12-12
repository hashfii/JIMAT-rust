//! Tab 2: JIMAT 310 VIDEO — Potong video paralel FFmpeg + GPU/CPU hybrid + progress realtime per-part.

use crate::app::JimatStudioApp;
use crate::components::widgets::{
    BtnVariant, badge, button, checkbox, cycle_chip, empty_state, muted_label, panel,
    progress_bar, section_title, stepper,
};
use crate::state::TabId;
use crate::theme;
use gpui::{Context, Div, SharedString, Window, div, prelude::*, px};
use jimat_core::crash_guard::safe_open_path;
use jimat_core::video_cutter::{CutPartState, detect_crop_box, get_recommended_workers};
use std::fs;
use std::sync::atomic::Ordering;

fn fmt_sec_short(sec: f64) -> String {
    let total = sec.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

impl JimatStudioApp {
    pub fn render_video_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let gate_ok = self.validation.ok && self.video_path.is_some();
        let crop_label = self
            .settings
            .video_crop_box
            .clone()
            .or_else(|| self.detected_crop.clone())
            .unwrap_or_else(|| "Full (tanpa crop)".to_string());

        let plan_len = self.cached_cut_plan.len();

        let rec_workers = get_recommended_workers(
            &self.best_encoder,
            self.settings.video_workers,
            self.settings.video_max_performance,
            self.settings.video_hybrid_gpu_cpu,
        );

        let (prog_ratio, prog_caption) = if let Some(ref p) = self.cut_progress {
            let r = (p.overall_pct / 100.0).clamp(0.0, 1.0);
            let eta_str = p
                .eta_sec
                .map(|e| format!(" | ETA {}", fmt_sec_short(e)))
                .unwrap_or_default();
            (
                r,
                format!(
                    "{:.1}% | {}/{} part | {} worker aktif | {}{} | {} [{}]",
                    p.overall_pct,
                    p.completed,
                    p.total,
                    p.active_workers.max(1),
                    fmt_sec_short(p.elapsed_sec),
                    eta_str,
                    p.file_stem,
                    p.active_encoder
                ),
            )
        } else if let Some(ref sum) = self.cut_summary {
            (
                1.0,
                format!(
                    "100% | Selesai: {} dirender, {} skip, {} gagal ({:.1}s, {})",
                    sum.rendered,
                    sum.skipped,
                    sum.failed.len(),
                    sum.elapsed_sec,
                    sum.active_encoder
                ),
            )
        } else {
            (
                0.0,
                format!(
                    "{} klip siap dipotong ke 01_VIDEO_CLIPS ({} worker paralel).",
                    plan_len,
                    rec_workers
                ),
            )
        };

        let hw_summary = if let Some(ref prof) = self.encoder_profile {
            let dec_lbl = if !self.settings.video_hw_decode || self.effective_hwaccel.is_empty() {
                "CPU decode".to_string()
            } else {
                format!("HW decode: {}", self.effective_hwaccel)
            };
            let gpus = if prof.gpus.is_empty() {
                "Tidak ada adapter GPU terdeteksi".to_string()
            } else {
                prof.gpus
                    .iter()
                    .map(|a| format!("{} [{}]", a.name, a.encoder))
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            format!(
                "CPU: {} Thread | {} | {} ({dec_lbl}) | Target: {} worker paralel",
                self.cpu_threads, gpus, prof.reason, rec_workers
            )
        } else if self.adapters.is_empty() {
            format!(
                "CPU: {} Thread | Encoder aktif: {} ({} worker)",
                self.cpu_threads, self.best_encoder, rec_workers
            )
        } else {
            let gpus = self
                .adapters
                .iter()
                .map(|a| format!("{} [{}]", a.name, a.encoder))
                .collect::<Vec<_>>()
                .join(" | ");
            format!(
                "CPU: {} Thread | GPU: {} | Target: {} worker paralel",
                self.cpu_threads, gpus, rec_workers
            )
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            // Validation & Hardware Gate Banner
            .child(
                div()
                    .px_3()
                    .py_2()
                    .bg(if gate_ok { theme::success_bg() } else { theme::warning_bg() })
                    .border_1()
                    .border_color(if gate_ok {
                        theme::success_border()
                    } else {
                        theme::warning_border()
                    })
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(if gate_ok {
                                        format!("SIAP POTONG — {} segmen video", plan_len)
                                    } else if self.video_path.is_none() {
                                        "Pilih video sumber di Media Strip terlebih dahulu.".to_string()
                                    } else {
                                        "Validasi timestamp belum lolos. Kembali perbaiki di Tab 1.".to_string()
                                    }),
                            )
                            .child(muted_label(hw_summary)),
                    )
                    .child(
                        button("v-back-ts", "<- Kembali ke Timestamp", BtnVariant::Ghost, false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_tab = TabId::Timestamp;
                                cx.notify();
                            })),
                    ),
            )
            // Control Deck
            .child(
                panel()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(stepper(
                                "take",
                                "Take (s):",
                                format!("{:.1}", self.take_sec),
                                cx.listener(|this, _, _, cx| {
                                    this.take_sec = (this.take_sec - 0.5).clamp(1.0, 60.0);
                                    this.rebuild_cut_plan_cache();
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.take_sec = (this.take_sec + 0.5).clamp(1.0, 60.0);
                                    this.rebuild_cut_plan_cache();
                                    cx.notify();
                                }),
                            ))
                            .child(stepper(
                                "skip",
                                "Skip (s):",
                                format!("{:.1}", self.skip_sec),
                                cx.listener(|this, _, _, cx| {
                                    this.skip_sec = (this.skip_sec - 1.0).clamp(0.0, 120.0);
                                    this.rebuild_cut_plan_cache();
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.skip_sec = (this.skip_sec + 1.0).clamp(0.0, 120.0);
                                    this.rebuild_cut_plan_cache();
                                    cx.notify();
                                }),
                            ))
                            .child(stepper(
                                "crf",
                                "CRF:",
                                format!("{}", self.settings.video_crf),
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_crf = (this.settings.video_crf - 1).clamp(14, 32);
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_crf = (this.settings.video_crf + 1).clamp(14, 32);
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(stepper(
                                "workers",
                                "Workers:",
                                if self.settings.video_workers == 0 {
                                    format!("Auto ({rec_workers})")
                                } else {
                                    format!("{}", self.settings.video_workers)
                                },
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_workers = this.settings.video_workers.saturating_sub(1);
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_workers = (this.settings.video_workers + 1).min(16);
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(cycle_chip(
                                "v-enc",
                                "Encoder:",
                                if self.settings.video_encoder == "auto" {
                                    format!("auto ({})", self.best_encoder)
                                } else {
                                    self.settings.video_encoder.clone()
                                },
                                cx.listener(|this, _, _, cx| {
                                    let mut opts_enc = vec!["auto".to_string()];
                                    for e in &this.available_encoders {
                                        if !opts_enc.contains(e) {
                                            opts_enc.push(e.clone());
                                        }
                                    }
                                    if !opts_enc.contains(&"libx264".to_string()) {
                                        opts_enc.push("libx264".to_string());
                                    }
                                    let idx = opts_enc
                                        .iter()
                                        .position(|e| e == &this.settings.video_encoder)
                                        .unwrap_or(0);
                                    this.settings.video_encoder =
                                        opts_enc[(idx + 1) % opts_enc.len()].clone();
                                    this.persist_settings(cx);
                                    this.spawn_hardware_probe(false);
                                    cx.notify();
                                }),
                            ))
                            .child(cycle_chip(
                                "v-preset",
                                "Preset:",
                                self.settings.video_preset.clone(),
                                cx.listener(|this, _, _, cx| {
                                    const PRESETS: &[&str] = &["ultrafast", "veryfast", "fast", "medium"];
                                    let idx = PRESETS.iter().position(|p| *p == this.settings.video_preset).unwrap_or(2);
                                    this.settings.video_preset = PRESETS[(idx + 1) % PRESETS.len()].to_string();
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(cycle_chip(
                                "v-aspect",
                                "Rasio:",
                                self.settings.video_aspect_mode.clone(),
                                cx.listener(|this, _, _, cx| {
                                    const ASPECTS: &[&str] = &["original", "9:16", "16:9", "1:1", "4:5"];
                                    let idx = ASPECTS.iter().position(|a| *a == this.settings.video_aspect_mode).unwrap_or(0);
                                    this.settings.video_aspect_mode = ASPECTS[(idx + 1) % ASPECTS.len()].to_string();
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(stepper(
                                "v-speed",
                                "Speed:",
                                format!("{:.2}x", self.settings.video_speed),
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_speed = (this.settings.video_speed - 0.05).clamp(0.5, 2.0);
                                    this.rebuild_cut_plan_cache();
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_speed = (this.settings.video_speed + 0.05).clamp(0.5, 2.0);
                                    this.rebuild_cut_plan_cache();
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(checkbox(
                                "v-chk-maxperf",
                                "Mode Maksimal (Full CPU/GPU)",
                                self.settings.video_max_performance,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_max_performance = !this.settings.video_max_performance;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-hybrid",
                                "Hybrid GPU + CPU Paralel",
                                self.settings.video_hybrid_gpu_cpu,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_hybrid_gpu_cpu = !this.settings.video_hybrid_gpu_cpu;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-crop",
                                format!("Auto-Crop ({crop_label})"),
                                self.settings.video_auto_crop,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_auto_crop = !this.settings.video_auto_crop;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-hw",
                                "HW Decode",
                                self.settings.video_hw_decode,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_hw_decode = !this.settings.video_hw_decode;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-blur",
                                "Blur Background",
                                self.settings.video_blur_bg,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_blur_bg = !this.settings.video_blur_bg;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-mirror",
                                "Mirror (H-Flip)",
                                self.settings.video_mirror,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_mirror = !this.settings.video_mirror;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-autofit",
                                "Auto-Fit Durasi VO",
                                self.settings.video_auto_fit,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.video_auto_fit = !this.settings.video_auto_fit;
                                    this.rebuild_cut_plan_cache();
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-audio",
                                "Simpan Audio Asli",
                                self.keep_audio,
                                cx.listener(|this, _, _, cx| {
                                    this.keep_audio = !this.keep_audio;
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "v-chk-skip",
                                "Skip Klip yang Sudah Ada",
                                self.skip_existing_clips,
                                cx.listener(|this, _, _, cx| {
                                    this.skip_existing_clips = !this.skip_existing_clips;
                                    this.rebuild_cut_plan_cache();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button(
                                    "v-start",
                                    if self.cut_running { "Sedang Memotong..." } else { "Mulai Potong Semua Klip" },
                                    BtnVariant::Primary,
                                    self.cut_running || !gate_ok,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_video_cutting(cx);
                                })),
                            )
                            .child(
                                button("v-stop", "Stop", BtnVariant::Danger, !self.cut_running)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cut_stop_flag.store(true, Ordering::Relaxed);
                                        this.set_toast("Menghentikan pemotongan video...", false);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("v-detect-crop", "Deteksi Crop Ulang", BtnVariant::Secondary, self.video_path.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(vp) = this.video_path.clone() {
                                            let tx = this.worker_tx.clone();
                                            let root = this.project_root.clone();
                                            std::thread::spawn(move || {
                                                let crop = detect_crop_box(&vp, Some(&root));
                                                let _ = tx.send(crate::state::WorkerEvent::CropDetected {
                                                    video_path: vp,
                                                    crop_box: crop,
                                                });
                                            });
                                            this.set_toast("Mendeteksi batas blackbar video...", false);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("v-redetect-gpu", "Deteksi Ulang GPU", BtnVariant::Secondary, self.cut_running)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spawn_hardware_probe(true);
                                        this.set_toast("Mendeteksi ulang GPU, benchmark encoder & HW decoder...", false);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("v-open-dir", "Buka 01_VIDEO_CLIPS", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let d = this.video_clips_dir();
                                        let _ = fs::create_dir_all(&d);
                                        if let Err(e) = safe_open_path(&d) {
                                            this.set_toast(e, true);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                button("v-next-voice", "Lanjut ke JIMAT VOICE ->", BtnVariant::Secondary, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_tab(TabId::Voice);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(progress_bar(prog_ratio, prog_caption)),
            )
            // Clips Plan Table with Per-Part Realtime Progress Bars
            .child(
                panel()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_title(format!("Rencana & Progress Realtime per Part ({})", plan_len)))
                    .child(
                        div()
                            .id("v-plan-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(if self.cached_cut_plan.is_empty() {
                                empty_state(
                                    "Belum Ada Rencana Klip",
                                    "Ekstrak timestamp di Tab 1 terlebih dahulu.",
                                )
                            } else {
                                let mut col = div().flex().flex_col().gap_1();
                                for item in &self.cached_cut_plan {
                                    let exists = self.cached_video_exists.contains(&item.file_stem);
                                    let live = self.cut_parts.get(&item.file_stem);
                                    let (pct, state, label) = if let Some(l) = live {
                                        (l.pct.clamp(0.0, 100.0), l.state, l.label.clone())
                                    } else if exists {
                                        (100.0, CutPartState::Done, "File ada di disk".to_string())
                                    } else {
                                        (0.0, CutPartState::Queued, "Menunggu".to_string())
                                    };

                                    let is_active = matches!(
                                        state,
                                        CutPartState::Running | CutPartState::Concatenating
                                    );
                                    let is_done = matches!(
                                        state,
                                        CutPartState::Done | CutPartState::Skipped
                                    ) || (live.is_none() && exists);
                                    let is_failed = matches!(state, CutPartState::Failed);

                                    let border_col = if is_active {
                                        theme::accent()
                                    } else if is_failed {
                                        theme::danger_border()
                                    } else if is_done {
                                        theme::success_border()
                                    } else {
                                        theme::border()
                                    };

                                    let bar_fill_col = if is_failed {
                                        theme::danger()
                                    } else if is_done {
                                        theme::success()
                                    } else {
                                        theme::accent()
                                    };

                                    let (badge_fg, badge_bg, badge_border) = if is_active {
                                        (theme::accent(), theme::warning_bg(), theme::accent())
                                    } else if is_failed {
                                        (theme::danger(), theme::danger_bg(), theme::danger_border())
                                    } else if is_done {
                                        (theme::success(), theme::success_bg(), theme::success_border())
                                    } else {
                                        (theme::text_muted(), theme::surface(), theme::border())
                                    };

                                    col = col.child(
                                        div()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded(px(6.0))
                                            .bg(if is_active {
                                                theme::surface_alt()
                                            } else {
                                                theme::surface_row()
                                            })
                                            .border_1()
                                            .border_color(border_col)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(badge(
                                                        SharedString::from(item.file_stem.clone()),
                                                        theme::text(),
                                                        theme::surface_alt(),
                                                        theme::border_strong(),
                                                    ))
                                                    .child(muted_label(format!(
                                                        "Mode {} | {} chunk | Est {:.1}s",
                                                        item.cut_mode.to_ascii_uppercase(),
                                                        item.chunks.len(),
                                                        item.estimated_output_sec
                                                    ))),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2p5()
                                                    .child(
                                                        div()
                                                            .w(px(150.0))
                                                            .h(px(8.0))
                                                            .rounded(px(4.0))
                                                            .bg(theme::bg())
                                                            .border_1()
                                                            .border_color(theme::border())
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(gpui::relative((pct / 100.0).clamp(0.0, 1.0)))
                                                                    .bg(bar_fill_col),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(42.0))
                                                            .text_size(px(12.0))
                                                            .font_weight(gpui::FontWeight::BOLD)
                                                            .text_color(if is_active {
                                                                theme::accent()
                                                            } else if is_done {
                                                                theme::success()
                                                            } else if is_failed {
                                                                theme::danger()
                                                            } else {
                                                                theme::text_muted()
                                                            })
                                                            .child(format!("{pct:.0}%")),
                                                    )
                                                    .child(badge(
                                                        SharedString::from(label),
                                                        badge_fg,
                                                        badge_bg,
                                                        badge_border,
                                                    )),
                                            ),
                                    );
                                }
                                col.into_any_element()
                            }),
                    ),
            )
    }
}
