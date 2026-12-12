//! Komponen UI reusable bergaya JIMAT Studio (dark charcoal + terracotta accent).

use crate::theme;
use gpui::{
    AnyElement, App, ClickEvent, Div, Rgba, SharedString, Stateful, Window, div, prelude::*, px,
};

pub fn panel() -> Div {
    div()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .rounded(px(8.0))
        .p_3()
}

pub fn sub_panel() -> Div {
    div()
        .bg(theme::surface_alt())
        .border_1()
        .border_color(theme::border())
        .rounded(px(6.0))
        .p_2()
}

pub fn section_title(title: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.0))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(theme::text())
        .child(title.into())
}

pub fn muted_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(text.into())
}

#[derive(Clone, Copy)]
pub enum BtnVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    variant: BtnVariant,
    disabled: bool,
) -> Stateful<Div> {
    let (bg, hover_bg, border_c, fg) = if disabled {
        (
            theme::surface_row(),
            theme::surface_row(),
            theme::border(),
            theme::text_dim(),
        )
    } else {
        match variant {
            BtnVariant::Primary => (
                theme::accent(),
                theme::accent_hover(),
                theme::accent_hover(),
                theme::text(),
            ),
            BtnVariant::Secondary => (
                theme::control(),
                theme::control_hover(),
                theme::border_strong(),
                theme::text(),
            ),
            BtnVariant::Ghost => (
                theme::surface_alt(),
                theme::control(),
                theme::border(),
                theme::text_muted(),
            ),
            BtnVariant::Danger => (
                theme::danger_bg(),
                theme::danger_border(),
                theme::danger_border(),
                theme::danger(),
            ),
        }
    };

    let base = div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded(px(6.0))
        .border_1()
        .border_color(border_c)
        .bg(bg)
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .child(label.into());

    if disabled {
        base
    } else {
        base.cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
    }
}

pub fn badge(
    label: impl Into<SharedString>,
    fg: Rgba,
    bg: Rgba,
    border_col: Rgba,
) -> Div {
    div()
        .px_2()
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(border_col)
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(label.into())
}

pub fn checkbox(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .px_1p5()
        .py_1()
        .rounded(px(5.0))
        .hover(|s| s.bg(theme::control()))
        .on_click(on_toggle)
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if checked {
                    theme::accent()
                } else {
                    theme::border_strong()
                })
                .bg(if checked {
                    theme::accent()
                } else {
                    theme::surface_row()
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(theme::text())
                .child(if checked { "v" } else { "" }),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme::text())
                .child(label.into()),
        )
}

pub fn stepper(
    id_prefix: &str,
    label: impl Into<SharedString>,
    value_display: impl Into<SharedString>,
    on_dec: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_inc: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let dec_id: SharedString = format!("{id_prefix}-dec").into();
    let inc_id: SharedString = format!("{id_prefix}-inc").into();

    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(muted_label(label))
        .child(
            div()
                .flex()
                .items_center()
                .bg(theme::surface_row())
                .border_1()
                .border_color(theme::border())
                .rounded(px(6.0))
                .child(
                    div()
                        .id(dec_id)
                        .px_2()
                        .py_0p5()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::control_hover()))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme::text())
                        .on_click(on_dec)
                        .child("-"),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_0p5()
                        .text_size(px(12.0))
                        .text_color(theme::text())
                        .child(value_display.into()),
                )
                .child(
                    div()
                        .id(inc_id)
                        .px_2()
                        .py_0p5()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::control_hover()))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme::text())
                        .on_click(on_inc)
                        .child("+"),
                ),
        )
}

pub fn cycle_chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(muted_label(label))
        .child(
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .rounded(px(6.0))
                .bg(theme::control())
                .border_1()
                .border_color(theme::border_strong())
                .cursor_pointer()
                .hover(|s| s.bg(theme::control_hover()))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .on_click(on_click)
                .child(value.into()),
        )
}

pub fn progress_bar(ratio: f32, caption: impl Into<SharedString>) -> Div {
    let clamped = ratio.clamp(0.0, 1.0);
    let pct_width = gpui::relative(clamped);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .w_full()
                .h(px(8.0))
                .rounded(px(4.0))
                .bg(theme::surface_row())
                .border_1()
                .border_color(theme::border())
                .overflow_hidden()
                .child(div().h_full().w(pct_width).bg(theme::accent())),
        )
        .child(muted_label(caption))
}

pub fn empty_state(title: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> AnyElement {
    panel()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .py_6()
        .gap_1p5()
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(theme::text())
                .child(title.into()),
        )
        .child(muted_label(subtitle))
        .into_any_element()
}
