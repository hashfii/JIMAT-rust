//! Tab 1: JIMAT TIMESTAMP — Ekstraksi, validasi, edit segmen, preview frame, dan naskah mentah.

use crate::app::JimatStudioApp;
use crate::components::widgets::{
    BtnVariant, badge, button, checkbox, empty_state, muted_label, panel, section_title,
    sub_panel,
};
use crate::state::TabId;
use crate::theme;
use gpui::{Context, Div, ImageSource, SharedString, Window, div, img, prelude::*, px};
use jimat_core::gated_ports::{format_timestamp_sec, parse_timestamp_sec};
use jimat_core::timestamp_engine::{
    TimestampSegment, auto_fix_segments, export_segments_csv, export_segments_srt, save_manifest,
};

impl JimatStudioApp {
    pub fn render_timestamp_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let val_ok = self.validation.ok;
        let banner_bg = if val_ok {
            theme::success_bg()
        } else if self.segments.is_empty() {
            theme::surface()
        } else {
            theme::warning_bg()
        };
        let banner_border = if val_ok {
            theme::success_border()
        } else if self.segments.is_empty() {
            theme::border()
        } else {
            theme::warning_border()
        };

        let banner_title = if self.segments.is_empty() {
            "Belum ada segmen timestamp diekstrak.".to_string()
        } else if val_ok {
            format!(
                "VALID — {} segmen aktif ({} narasi, {} visual/dialog) siap dipotong.",
                self.validation.total_active,
                self.validation.total_narration,
                self.validation.total_visual_gaps
            )
        } else {
            format!(
                "PERLU PERBAIKAN — {} error, {} warning ditemukan.",
                self.validation.errors, self.validation.warnings
            )
        };

        let selected_idx = self.selected_seg_idx;
        let seg_count = self.segments.len();

        let seg_list = if self.segments.is_empty() {
            div().child(empty_state(
                "Belum Ada Segmen",
                "Pilih file skrip atau tempel teks skrip di bawah lalu klik 'Ekstrak Otomatis'.",
            ))
        } else {
            let mut list_col = div().flex().flex_col().gap_1();
            for (idx, seg) in self.segments.iter().enumerate() {
                let is_sel = selected_idx == Some(idx);
                let is_gap = seg.kind == "visual_gap";
                let is_active = seg.is_active();
                let preview: String = if is_gap {
                    format!("[Visual/Dialog] {}", seg.editor_note)
                } else {
                    seg.narration.chars().take(72).collect()
                };
                let row_id: SharedString = format!("seg-row-{idx}").into();

                list_col = list_col.child(
                    div()
                        .id(row_id)
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(if is_sel {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .bg(if is_sel {
                            theme::control()
                        } else if is_active {
                            theme::surface_row()
                        } else {
                            theme::bg()
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::control_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_seg_idx = Some(idx);
                            this.load_selected_segment_to_inputs(cx);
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
                                    if is_gap {
                                        theme::warning()
                                    } else {
                                        theme::text()
                                    },
                                    theme::surface_alt(),
                                    theme::border_strong(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme::text())
                                        .child(format!("{} -> {}", seg.start, seg.end)),
                                )
                                .child(badge(
                                    SharedString::from(seg.cut_mode.to_ascii_uppercase()),
                                    theme::text_muted(),
                                    theme::surface(),
                                    theme::border(),
                                ))
                                .child(muted_label(preview)),
                        )
                        .child(muted_label(if is_active {
                            format!("{:.1}s", seg.duration_seconds())
                        } else {
                            "NONAKTIF".to_string()
                        })),
                );
            }
            list_col
        };

        let selected_seg = selected_idx.and_then(|i| self.segments.get(i).cloned());

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            // Toolbar
            .child(
                panel().flex().items_center().justify_between().gap_2().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            button("ts-extract", "Ekstrak Otomatis", BtnVariant::Primary, false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.extract_current_script(cx);
                                })),
                        )
                        .child(
                            button("ts-paste", "Tempel Clipboard", BtnVariant::Secondary, false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(txt) = cx.read_from_clipboard().and_then(|c| c.text()) {
                                        this.raw_script_input.update(cx, |t, cx| t.set_text(txt, cx));
                                        this.extract_current_script(cx);
                                    }
                                })),
                        )
                        .child(
                            button("ts-autofix", "Auto-Perbaiki", BtnVariant::Secondary, seg_count == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.push_undo();
                                    let (fixed, logs) = auto_fix_segments(&this.segments);
                                    this.segments = fixed;
                                    this.revalidate_and_sync_selection(cx);
                                    let msg = if logs.is_empty() {
                                        "Semua segmen sudah rapi.".to_string()
                                    } else {
                                        logs.join("; ")
                                    };
                                    this.set_toast(msg, false);
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("ts-undo", "Undo", BtnVariant::Ghost, self.undo_stack.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                        )
                        .child(checkbox(
                            "ts-gaps-chk",
                            "Sertakan klip visual/dialog",
                            self.include_visual_gaps,
                            cx.listener(|this, _, _, cx| {
                                this.include_visual_gaps = !this.include_visual_gaps;
                                this.push_undo();
                                for s in &mut this.segments {
                                    if s.kind == "visual_gap" {
                                        s.status = if this.include_visual_gaps {
                                            "active"
                                        } else {
                                            "ignored"
                                        }
                                        .to_string();
                                    }
                                }
                                this.revalidate_and_sync_selection(cx);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            button("ts-exp-srt", "Export SRT", BtnVariant::Ghost, seg_count == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let p = this.output_dir.join("SCRIPT_EXPORT.srt");
                                    match export_segments_srt(&p, &this.segments) {
                                        Ok(()) => this.set_toast(format!("SRT diekspor: {}", p.display()), false),
                                        Err(e) => this.set_toast(e, true),
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("ts-exp-csv", "Export CSV", BtnVariant::Ghost, seg_count == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let p = this.output_dir.join("SCRIPT_EXPORT.csv");
                                    match export_segments_csv(&p, &this.segments) {
                                        Ok(()) => this.set_toast(format!("CSV diekspor: {}", p.display()), false),
                                        Err(e) => this.set_toast(e, true),
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            button("ts-save-man", "Simpan Manifest", BtnVariant::Secondary, seg_count == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let p = this.output_dir.join("TIMESTAMPS_MANIFEST.txt");
                                    match save_manifest(&p, &this.segments) {
                                        Ok(()) => this.set_toast(format!("Manifest tersimpan: {}", p.display()), false),
                                        Err(e) => this.set_toast(e, true),
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
            )
            // Validation Gate Banner
            .child(
                div()
                    .px_3()
                    .py_2()
                    .bg(banner_bg)
                    .border_1()
                    .border_color(banner_border)
                    .rounded(px(8.0))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(banner_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(badge(
                                        format!("Format: {}", self.source_format),
                                        theme::text_muted(),
                                        theme::surface(),
                                        theme::border(),
                                    ))
                                    .child(
                                        button("ts-next-310", "Lanjut ke JIMAT 310 ->", BtnVariant::Primary, !val_ok)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.active_tab = TabId::Video;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .children(
                        (!self.validation.issues.is_empty()).then(|| {
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(self.validation.issues.iter().take(4).map(|iss| {
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(if iss.severity == "error" {
                                            theme::danger()
                                        } else {
                                            theme::warning()
                                        })
                                        .child(format!("- [{}] {}", iss.severity.to_ascii_uppercase(), iss.message))
                                }))
                        }),
                    ),
            )
            // Main Split Area: Left Segments List + Right Segment Editor & Frame Preview
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_2p5()
                    // Left: Segments + Raw Script
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                panel()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(section_title(format!("Daftar Segmen ({seg_count})")))
                                            .child(
                                                button("ts-add-seg", "+ Tambah Segmen", BtnVariant::Ghost, false)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.push_undo();
                                                        let next_start = this
                                                            .segments
                                                            .last()
                                                            .map(|s| s.end_sec)
                                                            .unwrap_or(0.0);
                                                        let next_end = next_start + 5.0;
                                                        let n = this.segments.len() + 1;
                                                        this.segments.push(TimestampSegment {
                                                            index: n,
                                                            part_number: n,
                                                            start: format_timestamp_sec(next_start),
                                                            end: format_timestamp_sec(next_end),
                                                            start_sec: next_start,
                                                            end_sec: next_end,
                                                            narration: "Narasi segmen baru.".to_string(),
                                                            kind: "narration".to_string(),
                                                            cut_mode: "310".to_string(),
                                                            editor_note: String::new(),
                                                            status: "active".to_string(),
                                                            source_line: 0,
                                                            raw_line: String::new(),
                                                        });
                                                        this.selected_seg_idx = Some(this.segments.len() - 1);
                                                        this.revalidate_and_sync_selection(cx);
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("ts-seg-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .child(seg_list),
                                    ),
                            )
                            .child(
                                panel()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(section_title("Naskah Mentah (Editable)"))
                                    .child(self.raw_script_input.clone()),
                            ),
                    )
                    // Right: Selected Segment Editor & Thumbnails
                    .child(
                        panel()
                            .w(px(430.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(section_title(
                                selected_seg
                                    .as_ref()
                                    .map(|s| format!("Editor Segmen: {}", s.file_stem()))
                                    .unwrap_or_else(|| "Editor Segmen".to_string()),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().child(muted_label("Mulai")).child(self.seg_start_input.clone()))
                                    .child(div().flex_1().child(muted_label("Selesai")).child(self.seg_end_input.clone())),
                            )
                            .children(selected_seg.as_ref().map(|seg| {
                                let is_gap = seg.kind == "visual_gap";
                                let is_310 = seg.cut_mode == "310";
                                let is_active = seg.is_active();
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        button(
                                            "seg-toggle-kind",
                                            if is_gap { "Jenis: Visual" } else { "Jenis: Narasi" },
                                            BtnVariant::Secondary,
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(i) = this.selected_seg_idx {
                                                this.push_undo();
                                                if let Some(s) = this.segments.get_mut(i) {
                                                    if s.kind == "visual_gap" {
                                                        s.kind = "narration".to_string();
                                                    } else {
                                                        s.kind = "visual_gap".to_string();
                                                        s.cut_mode = "full".to_string();
                                                    }
                                                }
                                                this.revalidate_and_sync_selection(cx);
                                                cx.notify();
                                            }
                                        })),
                                    )
                                    .child(
                                        button(
                                            "seg-toggle-mode",
                                            if is_310 { "Mode: 3-10" } else { "Mode: UTUH" },
                                            BtnVariant::Secondary,
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(i) = this.selected_seg_idx {
                                                this.push_undo();
                                                if let Some(s) = this.segments.get_mut(i) {
                                                    s.cut_mode = if s.cut_mode == "310" {
                                                        "full"
                                                    } else {
                                                        "310"
                                                    }
                                                    .to_string();
                                                }
                                                this.revalidate_and_sync_selection(cx);
                                                cx.notify();
                                            }
                                        })),
                                    )
                                    .child(
                                        button(
                                            "seg-toggle-active",
                                            if is_active { "Status: Aktif" } else { "Status: Nonaktif" },
                                            BtnVariant::Ghost,
                                            false,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(i) = this.selected_seg_idx {
                                                this.push_undo();
                                                if let Some(s) = this.segments.get_mut(i) {
                                                    s.status = if s.is_active() {
                                                        "ignored"
                                                    } else {
                                                        "active"
                                                    }
                                                    .to_string();
                                                }
                                                this.revalidate_and_sync_selection(cx);
                                                cx.notify();
                                            }
                                        })),
                                    )
                            }))
                            .child(muted_label("Narasi segmen"))
                            .child(self.seg_narration_input.clone())
                            .child(muted_label("Catatan editor / visual"))
                            .child(self.seg_note_input.clone())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        button("seg-apply", "Terapkan Edit", BtnVariant::Primary, selected_idx.is_none())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(i) = this.selected_seg_idx {
                                                    let s_txt = this.seg_start_input.read(cx).text().trim().to_string();
                                                    let e_txt = this.seg_end_input.read(cx).text().trim().to_string();
                                                    let nar = this.seg_narration_input.read(cx).text().to_string();
                                                    let note = this.seg_note_input.read(cx).text().trim().to_string();
                                                    this.push_undo();
                                                    if let Some(seg) = this.segments.get_mut(i) {
                                                        if let Some(sec) = parse_timestamp_sec(&s_txt, true, false, 30.0) {
                                                            seg.start_sec = sec;
                                                            seg.start = format_timestamp_sec(sec);
                                                        }
                                                        if let Some(sec) = parse_timestamp_sec(&e_txt, true, false, 30.0) {
                                                            seg.end_sec = sec;
                                                            seg.end = format_timestamp_sec(sec);
                                                        }
                                                        seg.narration = nar;
                                                        seg.editor_note = note;
                                                    }
                                                    this.revalidate_and_sync_selection(cx);
                                                    this.set_toast("Perubahan segmen diterapkan.", false);
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(
                                        button("seg-delete", "Hapus Segmen", BtnVariant::Danger, selected_idx.is_none())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(i) = this.selected_seg_idx
                                                    && i < this.segments.len()
                                                {
                                                    this.push_undo();
                                                    this.segments.remove(i);
                                                    this.revalidate_and_sync_selection(cx);
                                                    this.set_toast("Segmen dihapus.", false);
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            )
                            // Frame Thumbnails
                            .child(
                                sub_panel()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(section_title("Preview Frame Video (Start / End)"))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .h(px(110.0))
                                                    .bg(theme::bg())
                                                    .border_1()
                                                    .border_color(theme::border())
                                                    .rounded(px(5.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .overflow_hidden()
                                                    .child(if let Some(ref im) = self.start_thumb {
                                                        img(ImageSource::Image(im.clone()))
                                                            .w_full()
                                                            .h_full()
                                                            .into_any_element()
                                                    } else {
                                                        muted_label("Frame Awal").into_any_element()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .h(px(110.0))
                                                    .bg(theme::bg())
                                                    .border_1()
                                                    .border_color(theme::border())
                                                    .rounded(px(5.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .overflow_hidden()
                                                    .child(if let Some(ref im) = self.end_thumb {
                                                        img(ImageSource::Image(im.clone()))
                                                            .w_full()
                                                            .h_full()
                                                            .into_any_element()
                                                    } else {
                                                        muted_label("Frame Akhir").into_any_element()
                                                    }),
                                            ),
                                    )
                                    .children((!self.thumb_note.is_empty()).then(|| muted_label(self.thumb_note.clone()))),
                            ),
                    ),
            )
    }
}
