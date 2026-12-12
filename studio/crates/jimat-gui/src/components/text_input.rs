//! Komponen TextInput GPUI 0.3.0 yang mendukung single-line dan multi-line,
//! seleksi mouse/keyboard, copy/cut/paste, serta IME via `EntityInputHandler`.

use crate::theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill,
    point, prelude::*, px, relative, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Enter,
        TextUndo,
    ]
);

pub fn bind_text_input_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("TextInput")),
        KeyBinding::new("delete", Delete, Some("TextInput")),
        KeyBinding::new("left", Left, Some("TextInput")),
        KeyBinding::new("right", Right, Some("TextInput")),
        KeyBinding::new("up", Up, Some("TextInput")),
        KeyBinding::new("down", Down, Some("TextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("TextInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("TextInput")),
        KeyBinding::new("ctrl-v", Paste, Some("TextInput")),
        KeyBinding::new("ctrl-c", Copy, Some("TextInput")),
        KeyBinding::new("ctrl-x", Cut, Some("TextInput")),
        KeyBinding::new("ctrl-z", TextUndo, Some("TextInput")),
        KeyBinding::new("home", Home, Some("TextInput")),
        KeyBinding::new("end", End, Some("TextInput")),
        KeyBinding::new("enter", Enter, Some("TextInput")),
    ]);
}

#[derive(Clone)]
struct LineLayoutInfo {
    byte_range: Range<usize>,
    shaped: ShapedLine,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    multiline: bool,
    height_px: f32,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<LineLayoutInfo>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    is_selecting: bool,
    undo_history: Vec<String>,
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>, multiline: bool) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: placeholder.into(),
            multiline,
            height_px: if multiline { 150.0 } else { 30.0 },
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_bounds: None,
            last_line_height: px(20.0),
            is_selecting: false,
            undo_history: Vec::new(),
        }
    }

    pub fn with_height(mut self, height_px: f32) -> Self {
        self.height_px = height_px;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.content = value.into();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_lines.clear();
        self.undo_history.clear();
        cx.notify();
    }

    fn clamp_boundary(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.content.len());
        while idx > 0 && !self.content.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn safe_range(&self, range: Range<usize>) -> Range<usize> {
        let s = self.clamp_boundary(range.start);
        let e = self.clamp_boundary(range.end).max(s);
        s..e
    }

    fn push_undo_snapshot(&mut self) {
        if self.undo_history.last().is_some_and(|prev| prev == &self.content) {
            return;
        }
        if self.undo_history.len() >= 50 {
            self.undo_history.remove(0);
        }
        self.undo_history.push(self.content.clone());
    }

    fn undo(&mut self, _: &TextUndo, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo_history.pop() {
            self.content = prev;
            let len = self.content.len();
            self.selected_range = len..len;
            self.selection_reversed = false;
            self.marked_range = None;
            self.last_lines.clear();
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = self.clamp_boundary(offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = self.clamp_boundary(offset);
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.selected_range = self.safe_range(self.selected_range.clone());
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline || self.last_lines.is_empty() {
            self.move_to(0, window, cx);
            return;
        }
        let cur = self.cursor_offset();
        let line_idx = self
            .last_lines
            .iter()
            .position(|l| cur >= l.byte_range.start && cur <= l.byte_range.end)
            .unwrap_or(0);
        if line_idx == 0 {
            self.move_to(0, window, cx);
        } else {
            let x = self.last_lines[line_idx]
                .shaped
                .x_for_index(cur.saturating_sub(self.last_lines[line_idx].byte_range.start));
            let target_line = &self.last_lines[line_idx - 1];
            let local_idx = target_line.shaped.closest_index_for_x(x);
            self.move_to(target_line.byte_range.start + local_idx, window, cx);
        }
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline || self.last_lines.is_empty() {
            self.move_to(self.content.len(), window, cx);
            return;
        }
        let cur = self.cursor_offset();
        let line_idx = self
            .last_lines
            .iter()
            .position(|l| cur >= l.byte_range.start && cur <= l.byte_range.end)
            .unwrap_or(0);
        if line_idx + 1 >= self.last_lines.len() {
            self.move_to(self.content.len(), window, cx);
        } else {
            let x = self.last_lines[line_idx]
                .shaped
                .x_for_index(cur.saturating_sub(self.last_lines[line_idx].byte_range.start));
            let target_line = &self.last_lines[line_idx + 1];
            let local_idx = target_line.shaped.closest_index_for_x(x);
            self.move_to(target_line.byte_range.start + local_idx, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.clamp_boundary(self.cursor_offset());
        let line_start = self.content[..cur].rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.move_to(line_start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.clamp_boundary(self.cursor_offset());
        let line_end = self.content[cur..]
            .find('\n')
            .map(|i| cur + i)
            .unwrap_or(self.content.len());
        self.move_to(line_end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let clean = if self.multiline {
                text.replace("\r\n", "\n")
            } else {
                text.replace(['\r', '\n'], " ")
            };
            self.replace_text_in_range(None, &clean, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.safe_range(self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.safe_range(self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        if self.last_lines.is_empty() {
            return 0;
        }
        let rel_y = (position.y - bounds.top()).max(px(0.0));
        let lh = self.last_line_height.max(px(12.0));
        let row = ((rel_y / lh).floor() as usize).min(self.last_lines.len() - 1);
        let line = &self.last_lines[row];
        let local_idx = line.shaped.closest_index_for_x(position.x - bounds.left());
        (line.byte_range.start + local_idx).min(self.content.len())
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.is_selecting = true;
        let idx = self.index_for_mouse_position(ev.position);
        if ev.modifiers.shift {
            self.select_to(idx, window, cx);
        } else {
            self.move_to(idx, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(ev.position), window, cx);
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.content.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.safe_range(self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.safe_range(raw_range);

        let sanitized = if self.multiline {
            new_text.replace("\r\n", "\n")
        } else {
            new_text.replace(['\r', '\n'], " ")
        };

        self.push_undo_snapshot();
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            sanitized,
            &self.content[range.end..]
        );
        self.marked_range = None;
        let new_cursor = range.start + sanitized.len();
        self.selected_range = new_cursor..new_cursor;
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.safe_range(raw_range);

        self.push_undo_snapshot();
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            new_text,
            &self.content[range.end..]
        );
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_len_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let line = self
            .last_lines
            .iter()
            .enumerate()
            .find(|(_, l)| range.start >= l.byte_range.start && range.start <= l.byte_range.end)?;
        let y = bounds.top() + self.last_line_height * (line.0 as f32);
        let x1 = line
            .1
            .shaped
            .x_for_index(range.start.saturating_sub(line.1.byte_range.start));
        let x2 = line
            .1
            .shaped
            .x_for_index(range.end.min(line.1.byte_range.end).saturating_sub(line.1.byte_range.start));
        Some(Bounds::from_corners(
            point(bounds.left() + x1, y),
            point(bounds.left() + x2, y + self.last_line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.index_for_mouse_position(pt);
        Some(self.offset_to_utf16(idx))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<LineLayoutInfo>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        if input.multiline {
            let max_cols = input
                .content
                .split('\n')
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(1)
                .max(1);
            let min_w = relative(1.0);
            style.min_size.width = min_w.into();
            style.size.width = px((max_cols as f32) * 8.2 + 36.0).into();
        } else {
            style.size.width = relative(1.0).into();
        }
        let line_count = if input.multiline {
            input.content.split('\n').count().max(1) as f32
        } else {
            1.0
        };
        let min_h = px(input.height_px);
        let calc_h = window.line_height() * line_count;
        style.size.height = if input.multiline {
            calc_h.max(min_h).into()
        } else {
            window.line_height().into()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let selected = input.safe_range(input.selected_range.clone());
        let cursor_idx = input.clamp_boundary(input.cursor_offset());

        let mut lines_out = Vec::new();
        let mut selections = Vec::new();
        let mut cursor_quad = None;

        if input.content.is_empty() {
            let ph = input.placeholder.clone();
            let run = TextRun {
                len: ph.len(),
                font: style.font(),
                color: theme::text_dim().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(ph, font_size, &[run], None);
            lines_out.push(LineLayoutInfo {
                byte_range: 0..0,
                shaped,
            });
            cursor_quad = Some(fill(
                Bounds::new(bounds.origin, size(px(2.0), line_height)),
                theme::accent(),
            ));
        } else {
            let raw = &input.content;
            let mut offset = 0usize;
            for (row_idx, seg) in raw.split('\n').enumerate() {
                let start_b = offset;
                let end_b = start_b + seg.len();
                let y = bounds.top() + line_height * (row_idx as f32);
                let display: SharedString = seg.to_string().into();

                let runs = if let Some(ref mr) = input.marked_range
                    && mr.start < end_b
                    && mr.end > start_b
                {
                    let ls = mr.start.saturating_sub(start_b).min(display.len());
                    let le = mr.end.min(end_b).saturating_sub(start_b).min(display.len());
                    let le = le.max(ls);
                    vec![
                        TextRun {
                            len: ls,
                            font: style.font(),
                            color: theme::text().into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        },
                        TextRun {
                            len: le.saturating_sub(ls),
                            font: style.font(),
                            color: theme::text().into(),
                            background_color: None,
                            underline: Some(UnderlineStyle {
                                color: Some(theme::accent().into()),
                                thickness: px(1.0),
                                wavy: false,
                            }),
                            strikethrough: None,
                        },
                        TextRun {
                            len: display.len().saturating_sub(le),
                            font: style.font(),
                            color: theme::text().into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        },
                    ]
                    .into_iter()
                    .filter(|r| r.len > 0)
                    .collect()
                } else if !display.is_empty() {
                    vec![TextRun {
                        len: display.len(),
                        font: style.font(),
                        color: theme::text().into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }]
                } else {
                    Vec::new()
                };

                let shaped = window
                    .text_system()
                    .shape_line(display, font_size, &runs, None);

                if !selected.is_empty() && selected.end > start_b && selected.start < end_b {
                    let s0 = selected.start.saturating_sub(start_b);
                    let s1 = selected.end.min(end_b) - start_b;
                    let x0 = shaped.x_for_index(s0);
                    let x1 = shaped.x_for_index(s1);
                    if x1 > x0 {
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left() + x0, y),
                                point(bounds.left() + x1, y + line_height),
                            ),
                            theme::selection_bg(),
                        ));
                    }
                }

                if selected.is_empty() && cursor_idx >= start_b && cursor_idx <= end_b {
                    let x = shaped.x_for_index(cursor_idx - start_b);
                    cursor_quad = Some(fill(
                        Bounds::new(
                            point(bounds.left() + x, y),
                            size(px(2.0), line_height),
                        ),
                        theme::accent(),
                    ));
                }

                lines_out.push(LineLayoutInfo {
                    byte_range: start_b..end_b,
                    shaped,
                });
                offset = end_b + 1;
            }
        }

        PrepaintState {
            lines: lines_out,
            selections,
            cursor: cursor_quad,
            line_height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        for sel in prepaint.selections.drain(..) {
            window.paint_quad(sel);
        }

        let lh = prepaint.line_height;
        for (idx, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + lh * (idx as f32));
            let _ = line
                .shaped
                .paint(origin, lh, gpui::TextAlign::Left, None, window, cx);
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _| {
            input.last_lines = lines;
            input.last_bounds = Some(bounds);
            input.last_line_height = lh;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let h = self.height_px;
        let multiline = self.multiline;

        let inner = div()
            .w_full()
            .px_2()
            .py_1()
            .child(TextElement { input: cx.entity() });

        let box_el = div()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .bg(theme::surface_row())
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .rounded(px(6.0))
            .text_size(px(13.0))
            .line_height(px(20.0))
            .overflow_hidden();

        if multiline {
            let scroll_id: SharedString = format!("multiline-text-{}", cx.entity_id().as_u64()).into();
            let inner_multi = div()
                .min_w_full()
                .px_2()
                .py_1()
                .child(TextElement { input: cx.entity() });
            box_el
                .id(scroll_id)
                .h(px(h))
                .overflow_scroll()
                .child(inner_multi)
                .into_any_element()
        } else {
            box_el
                .h(px(h))
                .flex()
                .items_center()
                .child(inner)
                .into_any_element()
        }
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
