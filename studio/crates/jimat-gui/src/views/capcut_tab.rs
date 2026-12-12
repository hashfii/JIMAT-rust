//! Tab 4: OUTPUT CAPCUT — Tabel sinkronisasi kronologis, ekspor MD/CSV/SRT,
//! penggabungan CAPCUT_MASTER_VO.wav, dan render ROUGH_CUT_PREVIEW.mp4.

use crate::app::JimatStudioApp;
use crate::components::widgets::{
    BtnVariant, badge, button, empty_state, muted_label, panel, section_title,
};
use crate::theme;
use gpui::{Context, Div, SharedString, Window, div, prelude::*, px};
use jimat_core::crash_guard::safe_open_path;
use std::fs;
use std::sync::atomic::Ordering;

impl JimatStudioApp {
    pub fn render_capcut_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let total = self.capcut_rows.len();
        let ready_vid = self.capcut_rows.iter().filter(|r| r.video_exists).count();
        let narr_rows: Vec<_> = self
            .capcut_rows
            .iter()
            .filter(|r| r.kind != "visual_gap")
            .collect();
        let ready_vo = narr_rows.iter().filter(|r| r.vo_exists).count();
        let total_vid_sec: f64 = self.capcut_rows.iter().map(|r| r.video_duration).sum();
        let total_vo_sec: f64 = narr_rows.iter().map(|r| r.vo_duration).sum();

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            // Top Export & Summary Panel
            .child(
                panel()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(section_title(format!(
                                        "Ringkasan Output CapCut: {total} segmen | Video siap: {ready_vid}/{total} ({total_vid_sec:.1}s) | VO siap: {ready_vo}/{} ({total_vo_sec:.1}s)",
                                        narr_rows.len()
                                    )))
                                    .child(muted_label(format!(
                                        "Folder proyek: {}",
                                        self.output_dir.display()
                                    ))),
                            )
                            .child(
                                button("cc-refresh", "Refresh + Probe Durasi", BtnVariant::Secondary, self.capcut_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_capcut_rows_probed();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                button("cc-md", "Generate CAPCUT_SUMMARY.md", BtnVariant::Primary, total == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_capcut_summary(cx);
                                    })),
                            )
                            .child(
                                button("cc-csv", "Export CSV", BtnVariant::Secondary, total == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_capcut_csv(cx);
                                    })),
                            )
                            .child(
                                button("cc-srt", "Export Subtitle .SRT", BtnVariant::Secondary, total == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_capcut_srt(cx);
                                    })),
                            )
                            .child(
                                button("cc-master-vo", "Export Master VO (.WAV)", BtnVariant::Secondary, self.capcut_busy || ready_vo == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_capcut_master_vo(cx);
                                    })),
                            )
                            .child(
                                button("cc-rough", if self.capcut_busy { "Memproses..." } else { "Render Rough Cut (.MP4)" }, BtnVariant::Primary, self.capcut_busy || ready_vid == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_rough_cut_render(cx);
                                    })),
                            )
                            .children(self.capcut_busy.then(|| {
                                button("cc-stop", "Stop", BtnVariant::Danger, false).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.capcut_stop_flag.store(true, Ordering::Relaxed);
                                        cx.notify();
                                    }),
                                )
                            }))
                            .child(div().flex_1())
                            .child(
                                button("cc-open-vid", "Buka 01_VIDEO_CLIPS", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let d = this.video_clips_dir();
                                        let _ = fs::create_dir_all(&d);
                                        if let Err(e) = safe_open_path(&d) {
                                            this.set_toast(e, true);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("cc-open-vo", "Buka 02_AUDIO_VO", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let d = this.audio_vo_dir();
                                        let _ = fs::create_dir_all(&d);
                                        if let Err(e) = safe_open_path(&d) {
                                            this.set_toast(e, true);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("cc-open-root", "Buka Folder CapCut", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = fs::create_dir_all(&this.output_dir);
                                        if let Err(e) = safe_open_path(&this.output_dir) {
                                            this.set_toast(e, true);
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            )
            // Chronological Alignment Table
            .child(
                panel()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(section_title("Tabel Sinkronisasi Kronologis Video & Voiceover"))
                    .child(
                        div()
                            .id("cc-table-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(if self.capcut_rows.is_empty() {
                                empty_state(
                                    "Belum Ada Data Timeline",
                                    "Ekstrak skrip pada Tab 1 dan potong klip / sintesis suara terlebih dahulu.",
                                )
                            } else {
                                let mut col = div().flex().flex_col().gap_1();
                                for r in &self.capcut_rows {
                                    let ready = r.sync_status.starts_with("Siap");
                                    let warn = r.sync_status.contains("Video < VO");
                                    col = col.child(
                                        div()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded(px(6.0))
                                            .bg(theme::surface_row())
                                            .border_1()
                                            .border_color(if ready {
                                                theme::success_border()
                                            } else if warn {
                                                theme::warning_border()
                                            } else {
                                                theme::border()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(badge(
                                                        SharedString::from(r.file_stem.clone()),
                                                        theme::text(),
                                                        theme::surface_alt(),
                                                        theme::border_strong(),
                                                    ))
                                                    .child(muted_label(format!("{} - {}", r.start, r.end)))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .text_color(if r.video_exists {
                                                                theme::success()
                                                            } else {
                                                                theme::text_dim()
                                                            })
                                                            .child(format!("Video: {} ({:.1}s)", r.video_file, r.video_duration)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .text_color(if r.vo_exists {
                                                                theme::success()
                                                            } else {
                                                                theme::text_dim()
                                                            })
                                                            .child(format!("VO: {} ({:.1}s)", r.audio_display, r.vo_duration)),
                                                    ),
                                            )
                                            .child(badge(
                                                SharedString::from(r.sync_status.clone()),
                                                if ready {
                                                    theme::success()
                                                } else if warn {
                                                    theme::warning()
                                                } else {
                                                    theme::text_muted()
                                                },
                                                if ready {
                                                    theme::success_bg()
                                                } else if warn {
                                                    theme::warning_bg()
                                                } else {
                                                    theme::surface()
                                                },
                                                if ready {
                                                    theme::success_border()
                                                } else if warn {
                                                    theme::warning_border()
                                                } else {
                                                    theme::border()
                                                },
                                            )),
                                    );
                                }
                                col.into_any_element()
                            }),
                    ),
            )
    }
}
