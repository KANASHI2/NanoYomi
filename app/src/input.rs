//! A one-line text field, since GPUI doesn't come with one.

use crate::u;
use crate::{ACCENT, FAINT, LINE, TEXT};
use crate::theme::rgb;
use gpui::{
    App, Bounds, ClickEvent, Context, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render, ShapedLine, SharedString, StatefulInteractiveElement,
    Style, Styled, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, canvas, div, fill, point, px, relative, size,
};
use std::ops::Range;
use std::time::Duration;

pub enum InputEvent {
    Submit,
}

fn clamp_char_boundary(text: &str, byte_offset: usize) -> usize {
    let mut i = byte_offset.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn offset_from_utf16(text: &str, offset_utf16: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in text.chars() {
        if utf16_count >= offset_utf16 {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

fn offset_to_utf16(text: &str, offset_utf8: usize) -> usize {
    let target = clamp_char_boundary(text, offset_utf8);
    let mut utf16_offset = 0;
    let mut utf8_count = 0;
    for ch in text.chars() {
        if utf8_count >= target {
            break;
        }
        utf8_count += ch.len_utf8();
        utf16_offset += ch.len_utf16();
    }
    utf16_offset
}

fn range_to_utf16(text: &str, range: &Range<usize>) -> Range<usize> {
    offset_to_utf16(text, range.start)..offset_to_utf16(text, range.end)
}

fn range_from_utf16(text: &str, range_utf16: &Range<usize>) -> Range<usize> {
    let a = offset_from_utf16(text, range_utf16.start);
    let b = offset_from_utf16(text, range_utf16.end);
    a.min(b)..a.max(b)
}

fn sanitize_single_line(s: &str) -> String {
    s.split(['\r', '\n']).next().unwrap_or("").chars().filter(|c| !c.is_control()).collect()
}

fn valid_range(text: &str, range: &Option<Range<usize>>) -> Option<Range<usize>> {
    range
        .clone()
        .filter(|r| r.start <= r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
}

fn normalize_numeric_char(c: char) -> char {
    match c {
        '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
        _ => c,
    }
}

struct InputBuf<'a> {
    text: &'a mut String,
    back: &'a mut usize,
    anchor: &'a mut Option<usize>,
    marked_range: &'a mut Option<Range<usize>>,
    numeric: bool,
    decimal: bool,
    secret: bool,
}

impl InputBuf<'_> {
    fn byte_at(&self, back: usize) -> usize {
        let n = self.text.chars().count();
        self.text.char_indices().nth(n - back.min(n)).map_or(self.text.len(), |(i, _)| i)
    }

    fn caret(&self) -> usize {
        self.byte_at(*self.back)
    }

    fn selection(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.byte_at((*self.anchor)?), self.caret());
        (a != b).then_some((a.min(b), a.max(b)))
    }

    fn selected_range(&self) -> Range<usize> {
        match self.selection() {
            Some((a, b)) => a..b,
            None => {
                let c = self.caret();
                c..c
            }
        }
    }

    fn selection_reversed(&self) -> bool {
        self.anchor.is_some_and(|a| self.byte_at(a) > self.caret())
    }

    fn valid_marked_range(&self) -> Option<Range<usize>> {
        valid_range(self.text, self.marked_range)
    }

    fn set_selected_byte_range(&mut self, range: Range<usize>, reversed: bool) {
        let a = clamp_char_boundary(self.text, range.start);
        let b = clamp_char_boundary(self.text, range.end);
        let (start, end) = (a.min(b), a.max(b));
        if start == end {
            *self.back = self.text[start..].chars().count();
            *self.anchor = None;
        } else if reversed {
            *self.anchor = Some(self.text[end..].chars().count());
            *self.back = self.text[start..].chars().count();
        } else {
            *self.anchor = Some(self.text[start..].chars().count());
            *self.back = self.text[end..].chars().count();
        }
    }

    fn filter_numeric(&self, s: &str, replace_range: &Range<usize>) -> String {
        if self.decimal {
            let mut has_dot = self.text[..replace_range.start].contains('.') || self.text[replace_range.end..].contains('.');
            s.chars()
                .map(|c| match normalize_numeric_char(c) {
                    ',' | '，' | '．' | '。' => '.',
                    other => other,
                })
                .filter(|&c| {
                    if c.is_ascii_digit() {
                        true
                    } else if c == '.' && !has_dot {
                        has_dot = true;
                        true
                    } else {
                        false
                    }
                })
                .collect()
        } else if self.numeric {
            s.chars().map(normalize_numeric_char).filter(char::is_ascii_digit).collect()
        } else {
            s.to_string()
        }
    }

    fn text_for_range(&self, range_utf16: Range<usize>, adjusted_range: &mut Option<Range<usize>>) -> Option<String> {
        if self.secret {
            return None;
        }
        let range = range_from_utf16(self.text, &range_utf16);
        *adjusted_range = Some(range_to_utf16(self.text, &range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(&self) -> UTF16Selection {
        UTF16Selection {
            range: range_to_utf16(self.text, &self.selected_range()),
            reversed: self.selection_reversed(),
        }
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>) {
        let r = range_from_utf16(self.text, &range_utf16);
        self.set_selected_byte_range(r, false);
    }

    #[cfg(test)]
    fn marked_text_range(&self) -> Option<Range<usize>> {
        self.valid_marked_range().map(|r| range_to_utf16(self.text, &r))
    }

    fn unmark_text(&mut self) -> bool {
        let marked = self.valid_marked_range();
        *self.marked_range = None;
        let Some(m) = marked else { return false };
        if self.numeric || self.decimal {
            let raw = self.text[m.clone()].to_string();
            let filtered = self.filter_numeric(&raw, &m);
            if filtered != raw {
                self.text.replace_range(m.clone(), &filtered);
                let cursor = m.start + filtered.len();
                self.set_selected_byte_range(cursor..cursor, false);
            }
        }
        true
    }

    fn replace_text_in_range(&mut self, range_utf16: Option<Range<usize>>, text: &str) -> bool {
        let had_marked = self.valid_marked_range();
        let clean = sanitize_single_line(text);
        if !text.is_empty() && clean.is_empty() {
            return false;
        }
        let range = range_utf16
            .as_ref()
            .map(|r| range_from_utf16(self.text, r))
            .or_else(|| had_marked.clone())
            .unwrap_or_else(|| self.selected_range());
        let inserted = if self.numeric || self.decimal { self.filter_numeric(&clean, &range) } else { clean };
        if (self.numeric || self.decimal) && !text.is_empty() && inserted.is_empty() && had_marked.is_none() && range_utf16.is_none() {
            return false;
        }
        self.text.replace_range(range.clone(), &inserted);
        *self.marked_range = None;
        let cursor = range.start + inserted.len();
        self.set_selected_byte_range(cursor..cursor, false);
        true
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) -> bool {
        let had_marked = self.valid_marked_range();
        let clean = sanitize_single_line(new_text);
        if !new_text.is_empty() && clean.is_empty() {
            return false;
        }
        let range = range_utf16
            .as_ref()
            .map(|r| range_from_utf16(self.text, r))
            .or(had_marked)
            .unwrap_or_else(|| self.selected_range());
        self.text.replace_range(range.clone(), &clean);
        if !clean.is_empty() {
            *self.marked_range = Some(range.start..range.start + clean.len());
        } else {
            *self.marked_range = None;
        }
        let sel = if let Some(rel) = new_selected_range_utf16 {
            let insertion_start_utf16 = offset_to_utf16(self.text, range.start);
            let inserted_len_utf16 = clean.encode_utf16().count();
            let rel_start = rel.start.min(inserted_len_utf16);
            let rel_end = rel.end.min(inserted_len_utf16);
            let (a, b) = (rel_start.min(rel_end), rel_start.max(rel_end));
            range_from_utf16(self.text, &(insertion_start_utf16 + a..insertion_start_utf16 + b))
        } else {
            let end = range.start + clean.len();
            end..end
        };
        self.set_selected_byte_range(sel, false);
        true
    }
}

pub struct TextInput {
    focus: FocusHandle,
    pub text: String,
    pub placeholder: SharedString,
    pub icon: bool,
    pub numeric: bool,
    pub decimal: bool,
    pub compact: bool,
    /// Shows dots instead of the text, for passwords.
    pub secret: bool,
    /// Never drawn, so it has no cursor to blink
    unseen: bool,
    back: usize,
    anchor: Option<usize>,
    marked_range: Option<Range<usize>>,
    dragging: bool,
    blink_on: bool,
    blink_gen: u64,
    blink_task: Option<gpui::Task<()>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    last_font: Option<(gpui::Font, Pixels)>,
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        TextInput {
            focus: cx.focus_handle(),
            text: String::new(),
            placeholder: placeholder.into(),
            icon: true,
            numeric: false,
            decimal: false,
            compact: false,
            secret: false,
            unseen: false,
            back: 0,
            anchor: None,
            marked_range: None,
            dragging: false,
            blink_on: true,
            blink_gen: 0,
            blink_task: None,
            last_layout: None,
            last_bounds: None,
            last_font: None,
        }
    }

    /// Holds what is typed into a list that has no field of its own, while `focus` has the keyboard
    pub fn unseen(focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        TextInput { focus, unseen: true, ..Self::new("", cx) }
    }

    /// The text with what's still being composed underlined, for a list that draws it itself
    pub fn composed(&self) -> gpui::Div {
        let marked = valid_range(&self.text, &self.marked_range).unwrap_or(0..0);
        let part = |range: Range<usize>| div().flex_none().child(self.text[range].to_string());
        div()
            .flex()
            .child(part(0..marked.start))
            .child(part(marked.clone()).border_b_1().border_color(rgb(TEXT)))
            .child(part(marked.end..self.text.len()))
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.reset_blink(cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.back = 0;
        self.anchor = None;
        self.marked_range = None;
        cx.notify();
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.back = 0;
        self.anchor = None;
        self.marked_range = None;
        cx.notify();
    }

    pub fn is_composing(&self) -> bool {
        valid_range(&self.text, &self.marked_range).is_some()
    }

    fn buf(&mut self) -> InputBuf<'_> {
        InputBuf {
            text: &mut self.text,
            back: &mut self.back,
            anchor: &mut self.anchor,
            marked_range: &mut self.marked_range,
            numeric: self.numeric,
            decimal: self.decimal,
            secret: self.secret,
        }
    }

    /// Drives the 2 Hz cursor blink with a timer instead of a per-frame display animation.
    fn reset_blink(&mut self, cx: &mut Context<Self>) {
        if self.unseen {
            return;
        }
        self.blink_on = true;
        self.blink_gen = self.blink_gen.wrapping_add(1);
        let stamp = self.blink_gen;
        self.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let keep = this
                    .update(cx, |this, cx| {
                        if this.blink_gen != stamp {
                            return false;
                        }
                        this.blink_on = !this.blink_on;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn byte_at(&self, back: usize) -> usize {
        let n = self.text.chars().count();
        self.text.char_indices().nth(n - back.min(n)).map_or(self.text.len(), |(i, _)| i)
    }

    fn caret(&self) -> usize {
        self.byte_at(self.back)
    }

    fn selection(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.byte_at(self.anchor?), self.caret());
        (a != b).then_some((a.min(b), a.max(b)))
    }

    /// What's drawn, which is dots for a secret.
    fn shown(&self) -> String {
        if self.secret { "•".repeat(self.text.chars().count()) } else { self.text.clone() }
    }

    fn text_byte_to_shown_byte(&self, byte_offset: usize) -> usize {
        let clamped = clamp_char_boundary(&self.text, byte_offset);
        if self.secret {
            self.text[..clamped].chars().count() * '•'.len_utf8()
        } else {
            clamped
        }
    }

    fn shown_byte_to_text_byte(&self, shown: &str, shown_byte: usize) -> usize {
        let clamped = clamp_char_boundary(shown, shown_byte);
        if self.secret {
            let chars = shown[..clamped].chars().count();
            self.text.char_indices().nth(chars).map_or(self.text.len(), |(i, _)| i)
        } else {
            clamp_char_boundary(&self.text, clamped)
        }
    }

    fn back_at(&self, x: Pixels) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else {
            return 0;
        };
        let shown = self.shown();
        let shown_idx = line.closest_index_for_x(x - bounds.left());
        let text_idx = self.shown_byte_to_text_byte(&shown, shown_idx);
        self.text[text_idx..].chars().count()
    }

    fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return false };
        self.text.replace_range(a..b, "");
        self.back = self.text[a..].chars().count();
        self.anchor = None;
        true
    }

    pub fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let cmd = k.modifiers.platform || k.modifiers.control;
        if let Some(marked) = valid_range(&self.text, &self.marked_range) {
            if !cmd {
                if k.key == "escape" {
                    let range_utf16 = range_to_utf16(&self.text, &marked);
                    self.replace_text_in_range(Some(range_utf16), "", window, cx);
                    cx.stop_propagation();
                }
                return;
            }
            if self.buf().unmark_text() {
                window.notify_text_input_changed(&self.focus);
            }
        }
        let len = self.text.chars().count();
        self.back = self.back.min(len);
        if let Some((a, b)) = self.selection() {
            let (collapsed, edited) = match k.key.as_str() {
                "backspace" | "delete" => (self.delete_selection().then_some(self.back), true),
                "left" => (Some(self.text[a..].chars().count()), false),
                "home" => (Some(len), false),
                "right" => (Some(self.text[b..].chars().count()), false),
                "end" => (Some(0), false),
                _ => (None, false),
            };
            if let Some(back) = collapsed {
                (self.back, self.anchor) = (back, None);
                if edited {
                    window.notify_text_input_changed(&self.focus);
                } else {
                    window.notify_text_selection_changed(&self.focus);
                }
                self.reset_blink(cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let mut keep_selection = false;
        let mut edited = false;
        match (k.key.as_str(), cmd) {
            ("backspace", true) | ("escape", _) => {
                self.text.clear();
                self.back = 0;
                edited = true;
            }
            ("backspace", false) => {
                let at = self.caret();
                if let Some(c) = self.text[..at].chars().next_back() {
                    self.text.remove(at - c.len_utf8());
                    edited = true;
                }
            }
            ("delete", _) => {
                let at = self.caret();
                if at < self.text.len() {
                    self.text.remove(at);
                    self.back -= 1;
                    edited = true;
                }
            }
            ("left", false) => self.back = (self.back + 1).min(len),
            ("right", false) => self.back = self.back.saturating_sub(1),
            ("left", true) | ("home", _) => self.back = len,
            ("right", true) | ("end", _) => self.back = 0,
            ("enter", _) => cx.emit(InputEvent::Submit),
            ("a", true) => {
                keep_selection = len > 0;
                (self.anchor, self.back) = (keep_selection.then_some(len), 0);
            }
            ("v", true) => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.replace_text_in_range(None, &t, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        if !keep_selection {
            self.anchor = None;
        }
        if edited {
            window.notify_text_input_changed(&self.focus);
        } else {
            window.notify_text_selection_changed(&self.focus);
        }
        self.reset_blink(cx);
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        self.buf().text_for_range(range, adjusted_range)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(self.buf().selected_text_range())
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.buf().set_selected_text_range(range_utf16);
        window.notify_text_selection_changed(&self.focus);
        self.reset_blink(cx);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        valid_range(&self.text, &self.marked_range).map(|r| range_to_utf16(&self.text, &r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buf().unmark_text();
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn paste(&mut self, item: gpui::ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.buf().replace_text_in_range(range, text) {
            self.reset_blink(cx);
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buf().replace_and_mark_text_in_range(range, new_text, new_selected_range) {
            self.reset_blink(cx);
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.text.is_empty() {
            return Some(Bounds::new(element_bounds.origin, size(px(0.), element_bounds.size.height)));
        }
        let range_utf8 = range_from_utf16(&self.text, &range_utf16);
        let shown_start = self.text_byte_to_shown_byte(range_utf8.start);
        let shown_end = self.text_byte_to_shown_byte(range_utf8.end);
        let shown = self.shown();
        let (x0, x1) = if let Some(line) = self.last_layout.as_ref().filter(|l| l.text.as_ref() == shown.as_str()) {
            (line.x_for_index(shown_start), line.x_for_index(shown_end))
        } else {
            let (font, font_size) = self
                .last_font
                .clone()
                .unwrap_or_else(|| {
                    let style = window.text_style();
                    (style.font(), style.font_size.to_pixels(window.rem_size()))
                });
            let run = TextRun {
                len: shown.len(),
                font,
                color: rgb(TEXT).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(SharedString::from(shown), font_size, &[run], None);
            (line.x_for_index(shown_start), line.x_for_index(shown_end))
        };
        Some(Bounds::from_corners(
            point(element_bounds.left() + x0, element_bounds.top()),
            point(element_bounds.left() + x1, element_bounds.bottom()),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, element_bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        if self.text.is_empty() {
            return Some(0);
        }
        let line = self.last_layout.as_ref()?;
        let shown = self.shown();
        if line.text.as_ref() != shown.as_str() {
            return None;
        }
        let shown_idx = line.closest_index_for_x(line_point.x);
        let text_idx = self.shown_byte_to_text_byte(&shown, shown_idx);
        Some(offset_to_utf16(&self.text, text_idx))
    }
}

/// Lets the input method type into an unseen `input`, showing its candidates here
pub fn ime_hook(input: Entity<TextInput>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let focus = input.read(cx).focus.clone();
            window.handle_input(&focus, ElementInputHandler::new(bounds, input), cx);
        },
    )
    .absolute()
    .size_full()
}

struct TextFieldElement {
    input: Entity<TextInput>,
}

struct TextPrepaint {
    line: Option<ShapedLine>,
    empty: bool,
    font: gpui::Font,
    font_size: Pixels,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextFieldElement {
    type RequestLayoutState = ();
    type PrepaintState = TextPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let focused = input.focus.is_focused(window);
        let empty = input.text.is_empty();
        let shown = input.shown();
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());

        let (display_text, color) = if empty {
            (input.placeholder.clone(), Hsla::from(rgb(FAINT)))
        } else {
            (SharedString::from(shown.clone()), Hsla::from(rgb(TEXT)))
        };

        let line = if display_text.is_empty() {
            None
        } else {
            let base = TextRun {
                len: display_text.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = if !empty {
                if let Some(m) = valid_range(&input.text, &input.marked_range) {
                    let ms = input.text_byte_to_shown_byte(m.start);
                    let me = input.text_byte_to_shown_byte(m.end);
                    if ms < me {
                        vec![
                            TextRun { len: ms, ..base.clone() },
                            TextRun {
                                len: me - ms,
                                underline: Some(UnderlineStyle {
                                    color: Some(base.color),
                                    thickness: px(1.),
                                    wavy: false,
                                }),
                                ..base.clone()
                            },
                            TextRun { len: display_text.len() - me, ..base },
                        ]
                        .into_iter()
                        .filter(|r| r.len > 0)
                        .collect()
                    } else {
                        vec![base]
                    }
                } else {
                    vec![base]
                }
            } else {
                vec![base]
            };
            Some(window.text_system().shape_line(display_text, font_size, &runs, None))
        };

        let caret_h = u(18.).min(bounds.size.height);
        let caret_top = bounds.top() + (bounds.size.height - caret_h) / 2.;
        let highlight: Hsla = rgb(ACCENT).into();
        let (selection, cursor) = if empty {
            let caret = (focused && input.blink_on).then(|| {
                fill(Bounds::new(point(bounds.left(), caret_top), size(u(2.), caret_h)), highlight)
            });
            (None, caret)
        } else if let Some((a, b)) = input.selection() {
            let sel_s = input.text_byte_to_shown_byte(a);
            let sel_e = input.text_byte_to_shown_byte(b);
            let quad = line.as_ref().map(|l| {
                fill(
                    Bounds::from_corners(
                        point(bounds.left() + l.x_for_index(sel_s), bounds.top()),
                        point(bounds.left() + l.x_for_index(sel_e), bounds.bottom()),
                    ),
                    highlight.opacity(0.35),
                )
            });
            (quad, None)
        } else {
            let caret = (focused && input.blink_on).then(|| {
                let x = line
                    .as_ref()
                    .map_or(px(0.), |l| l.x_for_index(input.text_byte_to_shown_byte(input.caret())));
                fill(Bounds::new(point(bounds.left() + x, caret_top), size(u(2.), caret_h)), highlight)
            });
            (None, caret)
        };

        TextPrepaint { line, empty, font, font_size, cursor, selection }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }
        let layout = if let Some(line) = prepaint.line.take() {
            let _ = line.paint(bounds.origin, window.line_height(), TextAlign::Left, None, window, cx);
            (!prepaint.empty).then_some(line)
        } else {
            None
        };
        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
        let font = prepaint.font.clone();
        let font_size = prepaint.font_size;
        self.input.update(cx, |input, _| {
            input.last_layout = layout;
            input.last_bounds = Some(bounds);
            input.last_font = Some((font, font_size));
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        if focused && self.blink_task.is_none() {
            self.reset_blink(cx);
        } else if !focused {
            if self.blink_task.is_some() {
                self.blink_task = None;
                self.blink_on = true;
                self.blink_gen = self.blink_gen.wrapping_add(1);
            }
            if self.marked_range.is_some() {
                self.buf().unmark_text();
            }
        }
        div()
            .id("input")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.focus(window, cx);
                if this.buf().unmark_text() {
                    window.notify_text_input_changed(&this.focus);
                }
                this.back = this.back_at(ev.position.x);
                (this.anchor, this.dragging) = (Some(this.back), true);
                window.notify_text_selection_changed(&this.focus);
                this.reset_blink(cx);
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.dragging && ev.pressed_button == Some(MouseButton::Left) {
                    this.back = this.back_at(ev.position.x);
                    window.notify_text_selection_changed(&this.focus);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.dragging = false;
                if this.anchor == Some(this.back) {
                    this.anchor = None;
                }
                cx.notify();
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.dragging = false;
                if this.anchor == Some(this.back) {
                    this.anchor = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.focus(window, cx)))
            .h(u(if self.compact { 30. } else { 40. }))
            .px(u(if self.compact { 12. } else { 16. }))
            .rounded(u(if self.compact { 15. } else { 20. }))
            .border_1()
            .border_color(rgb(if focused { crate::theme::FIELD_FOCUS } else { LINE }))
            .bg(rgb(crate::theme::FIELD))
            .flex()
            .items_center()
            .gap_2()
            .cursor_text()
            .children(self.icon.then(crate::search_icon))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(TextFieldElement { input: cx.entity() }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestState {
        text: String,
        back: usize,
        anchor: Option<usize>,
        marked_range: Option<Range<usize>>,
        numeric: bool,
        decimal: bool,
        secret: bool,
    }

    impl TestState {
        fn new(text: &str) -> Self {
            TestState {
                text: text.to_string(),
                back: 0,
                anchor: None,
                marked_range: None,
                numeric: false,
                decimal: false,
                secret: false,
            }
        }

        fn buf(&mut self) -> InputBuf<'_> {
            InputBuf {
                text: &mut self.text,
                back: &mut self.back,
                anchor: &mut self.anchor,
                marked_range: &mut self.marked_range,
                numeric: self.numeric,
                decimal: self.decimal,
                secret: self.secret,
            }
        }
    }

    #[test]
    fn utf16_utf8_roundtrip_ascii_cjk_emoji() {
        let s = "a漢🙂z";
        assert_eq!(s.encode_utf16().count(), 5);
        assert_eq!(offset_from_utf16(s, 0), 0);
        assert_eq!(offset_from_utf16(s, 1), 1);
        assert_eq!(offset_from_utf16(s, 2), 4);
        assert_eq!(offset_from_utf16(s, 4), 8);
        assert_eq!(offset_from_utf16(s, 5), 9);
        assert_eq!(offset_from_utf16(s, 99), 9);

        assert_eq!(offset_to_utf16(s, 0), 0);
        assert_eq!(offset_to_utf16(s, 1), 1);
        assert_eq!(offset_to_utf16(s, 4), 2);
        assert_eq!(offset_to_utf16(s, 8), 4);
        assert_eq!(offset_to_utf16(s, 9), 5);
        assert_eq!(offset_to_utf16(s, 6), 2);
        assert_eq!(range_from_utf16(s, &(4..1)), 1..8);
        assert_eq!(range_to_utf16(s, &(1..8)), 1..4);
    }

    #[test]
    fn marked_text_lifecycle_and_relative_selection() {
        let mut st = TestState::new("A🙂Z");
        assert!(st.buf().replace_and_mark_text_in_range(Some(1..3), "é🙂", Some(1..3)));
        assert_eq!(st.text, "Aé🙂Z");
        assert_eq!(st.marked_range, Some(1..7));
        assert_eq!(st.buf().selected_text_range().range, 2..4);
        assert_eq!(st.buf().marked_text_range(), Some(1..4));

        assert!(st.buf().replace_and_mark_text_in_range(None, "漢", Some(1..1)));
        assert_eq!(st.text, "A漢Z");
        assert_eq!(st.marked_range, Some(1..4));
        assert_eq!(st.buf().selected_text_range().range, 2..2);

        assert!(st.buf().replace_text_in_range(None, "漢字"));
        assert_eq!(st.text, "A漢字Z");
        assert_eq!(st.marked_range, None);
        assert_eq!(st.buf().selected_text_range().range, 3..3);

        assert!(st.buf().replace_and_mark_text_in_range(None, "か", Some(1..1)));
        assert_eq!(st.text, "A漢字かZ");
        assert!(st.buf().replace_and_mark_text_in_range(None, "", Some(0..0)));
        assert_eq!(st.text, "A漢字Z");
        assert_eq!(st.marked_range, None);

        assert!(st.buf().replace_and_mark_text_in_range(None, "き", Some(1..1)));
        assert!(st.buf().replace_text_in_range(None, ""));
        assert_eq!(st.text, "A漢字Z");
        assert_eq!(st.marked_range, None);
    }

    #[test]
    fn explicit_replacement_range() {
        let mut st = TestState::new("cafe");
        assert!(st.buf().replace_text_in_range(Some(3..4), "é"));
        assert_eq!(st.text, "café");
        assert_eq!(st.buf().selected_text_range().range, 4..4);
    }

    #[test]
    fn control_chars_do_not_wipe_selection() {
        let mut st = TestState::new("hello");
        st.buf().set_selected_text_range(1..4);
        assert!(!st.buf().replace_text_in_range(None, "\t"));
        assert!(!st.buf().replace_text_in_range(None, "\n"));
        assert_eq!(st.text, "hello");
        assert_eq!(st.buf().selected_text_range().range, 1..4);

        assert!(st.buf().replace_text_in_range(None, ""));
        assert_eq!(st.text, "ho");
    }

    #[test]
    fn numeric_and_decimal_ime_fullwidth_and_preedit() {
        let mut st = TestState::new("");
        st.decimal = true;
        assert!(st.buf().replace_and_mark_text_in_range(None, "１２．５", None));
        assert_eq!(st.text, "１２．５");
        assert!(st.buf().marked_text_range().is_some());

        assert!(st.buf().replace_text_in_range(None, "１２．５"));
        assert_eq!(st.text, "12.5");
        assert!(st.buf().marked_text_range().is_none());

        assert!(!st.buf().replace_text_in_range(None, "．"));
        assert_eq!(st.text, "12.5");

        assert!(st.buf().replace_and_mark_text_in_range(None, "あ", None));
        assert_eq!(st.text, "12.5あ");
        assert!(st.buf().replace_text_in_range(None, "あ"));
        assert_eq!(st.text, "12.5");
        assert_eq!(st.marked_range, None);

        assert!(st.buf().replace_and_mark_text_in_range(None, "い", None));
        assert!(st.buf().unmark_text());
        assert_eq!(st.text, "12.5");
        assert_eq!(st.marked_range, None);

        st.buf().set_selected_text_range(0..4);
        assert!(!st.buf().replace_text_in_range(None, "a"));
        assert_eq!(st.text, "12.5");
    }

    #[test]
    fn secret_hides_text_for_range() {
        let mut st = TestState::new("hunter2");
        st.secret = true;
        let mut adjusted = None;
        assert_eq!(st.buf().text_for_range(0..7, &mut adjusted), None);
        assert_eq!(adjusted, None);
    }

    #[test]
    fn external_text_mutation_does_not_panic() {
        let mut st = TestState::new("あいうえお");
        st.buf().replace_and_mark_text_in_range(Some(0..5), "かきく", None);
        st.text = "x".to_string();
        assert_eq!(st.buf().marked_text_range(), None);
        assert!(st.buf().replace_text_in_range(None, "y"));
        assert_eq!(st.text, "xy");
    }
}
