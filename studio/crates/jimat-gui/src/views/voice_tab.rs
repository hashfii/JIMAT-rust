//! Tab 3: JIMAT VOICE AI — Sidecar VoxCPM2 & Draft TTS, pemutar WAV in-memory (rodio),
//! preview normalisasi teks Indonesia, serta editor kamus pelafalan (.jimat_glossary.json).

use crate::app::JimatStudioApp;
use crate::components::widgets::{
    BtnVariant, badge, button, checkbox, cycle_chip, empty_state, muted_label, panel,
    progress_bar, section_title, stepper, sub_panel,
};
use crate::state::TabId;
use crate::theme;
use gpui::{Context, Div, SharedString, Window, div, prelude::*, px};
use jimat_core::crash_guard::safe_open_path;
use jimat_core::settings::save_glossary;
use jimat_core::tts_bridge::{default_draft_voices, recommended_voice_workers};
use std::fs;
use std::sync::atomic::Ordering;

impl JimatStudioApp {
    pub fn render_voice_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let narr_segments: Vec<_> = self
            .segments
            .iter()
            .filter(|s| s.is_active() && s.kind == "narration" && !s.narration.trim().is_empty())
            .cloned()
            .collect();

        if self.selected_voice_part.is_none()
            && let Some(first) = narr_segments.first()
        {
            self.selected_voice_part = Some(first.part_number);
            self.refresh_norm_preview_cache();
        }

        let player_state = self.audio_player.snapshot();
        let is_draft = self.settings.voice_engine == "draft";
        let audio_dir = self.audio_vo_dir();

        let desired_norm_key = (self.selected_voice_part, self.glossary.len());
        if self.cached_norm_key != desired_norm_key {
            self.refresh_norm_preview_cache();
        }
        let has_sel_part = self
            .selected_voice_part
            .is_some_and(|pn| narr_segments.iter().any(|s| s.part_number == pn));
        let normalized_preview = self.cached_norm_preview.clone();

        let rec_voice_workers = recommended_voice_workers(
            &self.settings.voice_engine,
            self.settings.voice_workers,
            self.settings.video_max_performance,
        );

        let prog_ratio = if self.voice_running && !self.voice_parts.is_empty() {
            let sum: f32 = self.voice_parts.values().map(|v| v.pct.clamp(0.0, 100.0)).sum();
            (sum / (self.voice_parts.len().max(1) as f32 * 100.0)).clamp(0.0, 1.0)
        } else if self.voice_total > 0 {
            self.voice_done as f32 / self.voice_total as f32
        } else {
            0.0
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            // Top Controls Panel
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
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(cycle_chip(
                                        "vo-engine",
                                        "Engine:",
                                        if is_draft { "Draft TTS (Edge)" } else { "VoxCPM2 (AI Clone)" },
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_engine = if this.settings.voice_engine == "draft" {
                                                "voxcpm2".to_string()
                                            } else {
                                                "draft".to_string()
                                            };
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(cycle_chip(
                                        "vo-draft-name",
                                        "Suara Draft:",
                                        self.settings.voice_draft_name.clone(),
                                        cx.listener(|this, _, _, cx| {
                                            let voices = default_draft_voices();
                                            let idx = voices
                                                .iter()
                                                .position(|(v, _)| *v == this.settings.voice_draft_name)
                                                .unwrap_or(0);
                                            this.settings.voice_draft_name =
                                                voices[(idx + 1) % voices.len()].0.to_string();
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(stepper(
                                        "vo-cfg",
                                        "CFG:",
                                        format!("{:.1}", self.settings.voice_cfg_value),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_cfg_value =
                                                (this.settings.voice_cfg_value - 0.2).clamp(1.0, 5.0);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_cfg_value =
                                                (this.settings.voice_cfg_value + 0.2).clamp(1.0, 5.0);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(stepper(
                                        "vo-steps",
                                        "Steps:",
                                        format!("{}", self.settings.voice_steps),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_steps =
                                                this.settings.voice_steps.saturating_sub(2).max(4);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_steps =
                                                (this.settings.voice_steps + 2).min(40);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(stepper(
                                        "vo-speed",
                                        "Speed:",
                                        format!("{:.2}x", self.settings.voice_speed),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_speed =
                                                (this.settings.voice_speed - 0.05).clamp(0.6, 1.8);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_speed =
                                                (this.settings.voice_speed + 0.05).clamp(0.6, 1.8);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(stepper(
                                        "vo-pause",
                                        "Jeda (ms):",
                                        format!("{}", self.settings.voice_pause_ms),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_pause_ms =
                                                this.settings.voice_pause_ms.saturating_sub(50);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_pause_ms =
                                                (this.settings.voice_pause_ms + 50).min(2000);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(stepper(
                                        "vo-workers",
                                        "Workers:",
                                        if self.settings.voice_workers == 0 {
                                            format!("Auto ({rec_voice_workers})")
                                        } else {
                                            format!("{}", self.settings.voice_workers)
                                        },
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_workers =
                                                this.settings.voice_workers.saturating_sub(1);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.settings.voice_workers =
                                                (this.settings.voice_workers + 1).min(8);
                                            this.persist_settings(cx);
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(badge(
                                        if self.tts_available {
                                            "Python TTS Siap".to_string()
                                        } else {
                                            "Python .venv Tidak Ditemukan".to_string()
                                        },
                                        if self.tts_available { theme::success() } else { theme::warning() },
                                        if self.tts_available { theme::success_bg() } else { theme::warning_bg() },
                                        if self.tts_available { theme::success_border() } else { theme::warning_border() },
                                    ))
                                    .children((!self.tts_available).then(|| {
                                        button("vo-run-setup", "Install Voice AI (Setup)", BtnVariant::Primary, self.voice_running)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.launch_voice_setup(cx);
                                            }))
                                    }))
                                    .child(
                                        button("vo-recheck-tts", "Cek Ulang", BtnVariant::Secondary, self.voice_running)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.refresh_tts_status();
                                                if this.tts_available {
                                                    this.set_toast(format!("Python TTS siap: {}", this.tts_info), false);
                                                } else {
                                                    this.set_toast(this.tts_info.clone(), true);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(checkbox(
                                "vo-chk-clone",
                                "Ultimate Clone Mode (pakai transkrip ref)",
                                self.settings.voice_clone_mode,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.voice_clone_mode = !this.settings.voice_clone_mode;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "vo-chk-norm",
                                "Normalisasi Loudness (-16 LUFS)",
                                self.settings.voice_normalize,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.voice_normalize = !this.settings.voice_normalize;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(checkbox(
                                "vo-chk-skip",
                                "Skip WAV yang sudah ada",
                                self.settings.voice_skip_existing,
                                cx.listener(|this, _, _, cx| {
                                    this.settings.voice_skip_existing = !this.settings.voice_skip_existing;
                                    this.persist_settings(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(div().flex_1().child(self.ref_text_input.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button(
                                    "vo-gen-all",
                                    if self.voice_running { "Sedang Sintesis..." } else { "Generate Semua VO" },
                                    BtnVariant::Primary,
                                    self.voice_running || narr_segments.is_empty(),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_voice_batch(None, cx);
                                })),
                            )
                            .child(
                                button(
                                    "vo-gen-one",
                                    "Generate Part Terpilih",
                                    BtnVariant::Secondary,
                                    self.voice_running || !has_sel_part,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(pn) = this.selected_voice_part {
                                        this.start_voice_batch(Some(pn), cx);
                                    }
                                })),
                            )
                            .child(
                                button(
                                    "vo-test",
                                    "Test Suara",
                                    BtnVariant::Secondary,
                                    self.voice_running,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_voice_test(cx);
                                })),
                            )
                            .child(
                                button("vo-stop", "Stop", BtnVariant::Danger, !self.voice_running)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.voice_stop_flag.store(true, Ordering::Relaxed);
                                        this.voice_status = "Menghentikan sintesis VO...".to_string();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("vo-open-dir", "Buka 02_AUDIO_VO", BtnVariant::Ghost, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let d = this.audio_vo_dir();
                                        let _ = fs::create_dir_all(&d);
                                        if let Err(e) = safe_open_path(&d) {
                                            this.set_toast(e, true);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                button("vo-next-cap", "Lanjut ke OUTPUT CAPCUT ->", BtnVariant::Secondary, false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_tab = TabId::CapCut;
                                        this.refresh_capcut_rows_fast();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(progress_bar(prog_ratio, self.voice_status.clone())),
            )
            // Main Split: Left Part Audio List + Right Preview/Player & Glossary
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_2p5()
                    .child(
                        panel()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(section_title(format!("Antrean Voiceover ({} part)", narr_segments.len())))
                            .child(
                                div()
                                    .id("vo-list-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(if narr_segments.is_empty() {
                                        empty_state(
                                            "Belum Ada Segmen Narasi",
                                            "Ekstrak skrip pada Tab 1 terlebih dahulu.",
                                        )
                                    } else {
                                        let mut col = div().flex().flex_col().gap_1();
                                        for seg in &narr_segments {
                                            let pn = seg.part_number;
                                            let is_sel = self.selected_voice_part == Some(pn);
                                            let wav_path = audio_dir.join(format!("{}.wav", seg.file_stem()));
                                            let exists = self.cached_audio_exists.contains(&pn);
                                            let live = self.voice_parts.get(&pn);
                                            let pct = if let Some(l) = live {
                                                l.pct.clamp(0.0, 100.0)
                                            } else if exists {
                                                100.0
                                            } else {
                                                0.0
                                            };
                                            let is_running_part = live.map(|l| l.running).unwrap_or(false);
                                            let st = live
                                                .map(|l| l.label.clone())
                                                .or_else(|| self.part_audio_statuses.get(&pn).cloned())
                                                .unwrap_or_else(|| {
                                                    if exists {
                                                        "WAV tersedia".to_string()
                                                    } else {
                                                        "Menunggu".to_string()
                                                    }
                                                });
                                            let row_id: SharedString = format!("vo-row-{pn}").into();
                                            let play_id: SharedString = format!("vo-play-{pn}").into();
                                            let preview: String = seg.narration.chars().take(60).collect();
                                            let wav_clone = wav_path.clone();

                                            col = col.child(
                                                div()
                                                    .id(row_id)
                                                    .px_2p5()
                                                    .py_1p5()
                                                    .rounded(px(6.0))
                                                    .bg(if is_sel || is_running_part { theme::control() } else { theme::surface_row() })
                                                    .border_1()
                                                    .border_color(if is_sel || is_running_part {
                                                        theme::accent()
                                                    } else if exists {
                                                        theme::success_border()
                                                    } else {
                                                        theme::border()
                                                    })
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme::control_hover()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.selected_voice_part = Some(pn);
                                                        this.refresh_norm_preview_cache();
                                                        cx.notify();
                                                    }))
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
                                                                SharedString::from(seg.file_stem()),
                                                                theme::text(),
                                                                theme::surface_alt(),
                                                                theme::border_strong(),
                                                            ))
                                                            .child(muted_label(preview)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .w(px(110.0))
                                                                    .h(px(7.0))
                                                                    .rounded(px(4.0))
                                                                    .bg(theme::bg())
                                                                    .border_1()
                                                                    .border_color(theme::border())
                                                                    .overflow_hidden()
                                                                    .child(
                                                                        div()
                                                                            .h_full()
                                                                            .w(gpui::relative((pct / 100.0).clamp(0.0, 1.0)))
                                                                            .bg(if exists {
                                                                                theme::success()
                                                                            } else {
                                                                                theme::accent()
                                                                            }),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w(px(36.0))
                                                                    .text_size(px(11.5))
                                                                    .font_weight(gpui::FontWeight::BOLD)
                                                                    .text_color(if is_running_part {
                                                                        theme::accent()
                                                                    } else if exists {
                                                                        theme::success()
                                                                    } else {
                                                                        theme::text_muted()
                                                                    })
                                                                    .child(format!("{pct:.0}%")),
                                                            )
                                                            .child(badge(
                                                                SharedString::from(st),
                                                                if is_running_part {
                                                                    theme::accent()
                                                                } else if exists {
                                                                    theme::success()
                                                                } else {
                                                                    theme::text_muted()
                                                                },
                                                                if is_running_part {
                                                                    theme::warning_bg()
                                                                } else if exists {
                                                                    theme::success_bg()
                                                                } else {
                                                                    theme::surface()
                                                                },
                                                                if is_running_part {
                                                                    theme::accent()
                                                                } else if exists {
                                                                    theme::success_border()
                                                                } else {
                                                                    theme::border()
                                                                },
                                                            ))
                                                            .child(
                                                                button(play_id, "Putar", BtnVariant::Secondary, !exists)
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        this.audio_player.play_file(&wav_clone);
                                                                        cx.notify();
                                                                    })),
                                                            ),
                                                    ),
                                            );
                                        }
                                        col.into_any_element()
                                    }),
                            ),
                    )
                    // Right: Audio Player + Indonesian Normalization Preview + Glossary
                    .child(
                        panel()
                            .w(px(430.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                sub_panel()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(section_title("Pemutar Audio VO"))
                                    .child(muted_label(
                                        player_state
                                            .current_file
                                            .as_ref()
                                            .and_then(|p| p.file_name())
                                            .and_then(|s| s.to_str())
                                            .map(|n| {
                                                if player_state.is_playing {
                                                    if player_state.is_paused {
                                                        format!("Dijeda: {n}")
                                                    } else {
                                                        format!("Memutar: {n}")
                                                    }
                                                } else {
                                                    format!("Terakhir: {n}")
                                                }
                                            })
                                            .unwrap_or_else(|| "Tidak ada audio diputar.".to_string()),
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                button("ply-toggle", if player_state.is_paused { "Lanjutkan" } else { "Pause" }, BtnVariant::Secondary, !player_state.is_playing)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.audio_player.toggle_pause();
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                button("ply-stop", "Stop", BtnVariant::Ghost, !player_state.is_playing)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.audio_player.stop();
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                sub_panel()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(section_title("Preview Normalisasi Teks Indonesia"))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme::text())
                                            .child(normalized_preview),
                                    ),
                            )
                            .child(
                                sub_panel()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(section_title(format!("Kamus Pelafalan ({})", self.glossary.len())))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(div().flex_1().child(self.glossary_key_input.clone()))
                                            .child(div().flex_1().child(self.glossary_val_input.clone()))
                                            .child(
                                                button("gl-add", "Simpan", BtnVariant::Primary, false)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        let k = this.glossary_key_input.read(cx).text().trim().to_string();
                                                        let v = this.glossary_val_input.read(cx).text().trim().to_string();
                                                        if !k.is_empty() && !v.is_empty() {
                                                            this.glossary.insert(k.clone(), v);
                                                            let _ = save_glossary(&this.project_root, &this.glossary);
                                                            this.refresh_norm_preview_cache();
                                                            this.glossary_key_input.update(cx, |t, cx| t.set_text("", cx));
                                                            this.glossary_val_input.update(cx, |t, cx| t.set_text("", cx));
                                                            this.set_toast(format!("Istilah '{k}' ditambahkan ke kamus."), false);
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("gl-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .children(self.glossary.iter().map(|(k, v)| {
                                                let key_del = k.clone();
                                                let del_id: SharedString = format!("gl-del-{k}").into();
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded(px(5.0))
                                                    .bg(theme::surface_row())
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .child(format!("{k}  ->  {v}")),
                                                    )
                                                    .child(
                                                        button(del_id, "x", BtnVariant::Ghost, false)
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                this.glossary.remove(&key_del);
                                                                let _ = save_glossary(&this.project_root, &this.glossary);
                                                                this.refresh_norm_preview_cache();
                                                                cx.notify();
                                                            })),
                                                    )
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}
