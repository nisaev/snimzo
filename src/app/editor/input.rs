//! Text entry for an annotation. Internally all offsets are UTF-8 byte boundaries.
//! Only the platform input handler exchanges UTF-16 offsets with the OS.
use gpui::{
    canvas, div, fill, font, point, prelude::*, px, rgb, size, App, Bounds, ClipboardItem,
    ContentMask, CursorStyle, ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ShapedLine, TextRun, UTF16Selection, Window,
};
use std::{collections::VecDeque, ops::Range};

const LIMIT: usize = 2048;
const HISTORY: usize = 64;
const HEIGHT: Pixels = px(20.);
const ACCENT: u32 = 0x53e1ca;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum EditEvent {
    Changed,
    Accept,
    Cancel,
    Save,
    SaveAs,
    CopyImage,
}

fn normalized(source: &str, room: usize) -> String {
    let mut chars = source.chars().peekable();
    let mut out = String::new();
    let mut left = room;
    while left > 0 {
        let Some(ch) = chars.next() else { break };
        out.push(match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                '\n'
            }
            '\n' => '\n',
            '\t' => ' ',
            c if c.is_control() => continue,
            c => c,
        });
        left -= 1;
    }
    out
}

fn from_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let byte = |mut units: usize| {
        for (i, ch) in text.char_indices() {
            if units < ch.len_utf16() {
                return i;
            }
            units -= ch.len_utf16();
        }
        text.len()
    };
    byte(range.start)..byte(range.end.max(range.start))
}

fn to_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text[..range.start].encode_utf16().count();
    start..start + text[range].encode_utf16().count()
}

#[derive(Clone, Default)]
struct Buffer {
    text: String,
    anchor: usize,
    head: usize,
}

impl Buffer {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn select(&mut self, pos: usize, extend: bool) {
        self.head = pos;
        if !extend {
            self.anchor = pos;
        }
    }

    fn line(&self, pos: usize) -> Range<usize> {
        let start = self.text[..pos].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[pos..]
            .find('\n')
            .map_or(self.text.len(), |i| pos + i);
        start..end
    }

    fn step(&self, right: bool) -> usize {
        if right {
            self.text[self.head..]
                .chars()
                .next()
                .map_or(self.head, |c| self.head + c.len_utf8())
        } else {
            self.text[..self.head]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        }
    }

    fn vertical(&self, down: bool, column: &mut Option<usize>) -> usize {
        let line = self.line(self.head);
        let goal = *column.get_or_insert_with(|| self.text[line.start..self.head].chars().count());
        let next = if down {
            if line.end == self.text.len() {
                return line.end;
            }
            self.line(line.end + 1)
        } else {
            if line.start == 0 {
                return 0;
            }
            self.line(line.start - 1)
        };
        self.text[next.clone()]
            .char_indices()
            .nth(goal)
            .map_or(next.end, |(i, _)| next.start + i)
    }

    fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        ime_selection: Option<Range<usize>>,
    ) -> Range<usize> {
        let kept =
            self.text[..range.start].chars().count() + self.text[range.end..].chars().count();
        let inserted = normalized(text, LIMIT.saturating_sub(kept));
        let selected = ime_selection
            .map(|r| from_utf16(&inserted, r))
            .unwrap_or(inserted.len()..inserted.len());
        self.anchor = range.start + selected.start;
        self.head = range.start + selected.end;
        let span = range.start..range.start + inserted.len();
        self.text.replace_range(range, &inserted);
        span
    }
}

struct Row {
    bytes: Range<usize>,
    origin: Point<Pixels>,
    line: ShapedLine,
}

impl Row {
    fn x(&self, byte: usize) -> Pixels {
        self.origin.x
            + self
                .line
                .x_for_index(byte.clamp(self.bytes.start, self.bytes.end) - self.bytes.start)
    }

    fn bounds(&self, range: &Range<usize>) -> Bounds<Pixels> {
        let start = self.x(range.start);
        let end = self.x(range.end);
        Bounds::new(
            point(start, self.origin.y),
            size((end - start).max(px(1.)), HEIGHT),
        )
    }

    fn nearest(&self, text: &str, x: Pixels) -> usize {
        let Some(index) = self.line.index_for_x(x - self.origin.x) else {
            return self.bytes.end;
        };
        let start = self.bytes.start + index.min(self.bytes.len());
        let Some(ch) = text
            .get(start..self.bytes.end)
            .and_then(|s| s.chars().next())
        else {
            return self.bytes.end;
        };
        let end = start + ch.len_utf8();
        if x < (self.x(start) + self.x(end)) / 2. {
            start
        } else {
            end
        }
    }
}

pub(super) struct TextInput {
    focus: FocusHandle,
    buffer: Buffer,
    marked: Option<Range<usize>>,
    before_composition: Option<Buffer>,
    undo: VecDeque<Buffer>,
    redo: Vec<Buffer>,
    column: Option<usize>,
    dragging: bool,
    top: usize,
    left: Pixels,
    rows: Vec<Row>,
}

impl EventEmitter<EditEvent> for TextInput {}

impl TextInput {
    pub(super) fn new(value: String, cx: &mut Context<Self>) -> Self {
        let mut buffer = Buffer::default();
        buffer.replace(0..0, &value, None);
        Self {
            focus: cx.focus_handle(),
            buffer,
            marked: None,
            before_composition: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            column: None,
            dragging: false,
            top: 0,
            left: px(0.),
            rows: Vec::new(),
        }
    }

    pub(super) fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn value(&self) -> &str {
        &self.buffer.text
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        cx.emit(EditEvent::Changed);
        cx.notify();
    }

    fn remember(&mut self, before: Buffer) {
        if before.text == self.buffer.text {
            return;
        }
        if self.undo.len() == HISTORY {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
        self.redo.clear();
    }

    fn edit(
        &mut self,
        target: Option<Range<usize>>,
        text: &str,
        composing: bool,
        selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let range = target
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.buffer.selection());
        let before = self.buffer.clone();
        let inserted = self.buffer.replace(range, text, selection);
        let changed = before.text != self.buffer.text;
        // Intermediate IME updates and their final commit form one undo step.
        self.marked = (composing && !inserted.is_empty()).then_some(inserted);
        self.column = None;
        if self.marked.is_some() {
            self.before_composition.get_or_insert(before);
        } else {
            let original = self.before_composition.take().unwrap_or(before);
            self.remember(original);
        }
        if changed {
            self.changed(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(super) fn history(&mut self, redo: bool, cx: &mut Context<Self>) {
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        if let Some(next) = next {
            let old = std::mem::replace(&mut self.buffer, next);
            if redo {
                self.undo.push_back(old);
            } else {
                self.redo.push(old);
            }
            self.column = None;
            self.marked = None;
            self.changed(cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mods = event.keystroke.modifiers;
        let Some(command) = super::shortcut_modifier(mods) else {
            return;
        };
        if self.marked.is_some() {
            return;
        }
        let key = event.keystroke.key.to_lowercase();
        let key = key.as_str();
        let selection = self.buffer.selection();
        if !matches!(key, "up" | "down") {
            self.column = None;
        }
        match (command, key) {
            (true, "a" | "ф") => {
                self.buffer.anchor = 0;
                self.buffer.head = self.value().len();
            }
            (true, "s" | "ы") => {
                if !event.is_held {
                    cx.emit(if mods.shift {
                        EditEvent::SaveAs
                    } else {
                        EditEvent::Save
                    });
                }
            }
            (true, "c" | "с") if mods.shift => {
                if !event.is_held {
                    cx.emit(EditEvent::CopyImage);
                }
            }
            (true, "c" | "с" | "x" | "ч") if !mods.shift => {
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.value()[selection].to_owned(),
                    ));
                    if matches!(key, "x" | "ч") {
                        self.edit(None, "", false, None, cx);
                    }
                }
            }
            (true, "v" | "м") if !mods.shift => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.edit(None, &text, false, None, cx);
                }
            }
            (true, "z" | "я" | "y" | "н") => {
                self.history(mods.shift || matches!(key, "y" | "н"), cx);
            }
            (false, "enter") if mods.shift => self.edit(None, "\n", false, None, cx),
            (false, "enter" | "escape") => {
                if !event.is_held {
                    cx.emit(if key == "enter" {
                        EditEvent::Accept
                    } else {
                        EditEvent::Cancel
                    });
                }
            }
            (_, "backspace" | "delete") => {
                let mut target = selection;
                if target.is_empty() {
                    let neighbor = self.buffer.step(key == "delete");
                    target = neighbor.min(target.start)..neighbor.max(target.end);
                }
                self.edit(Some(target), "", false, None, cx);
            }
            (_, "left" | "right" | "up" | "down" | "home" | "end") => {
                let b = &self.buffer;
                let pos = match key {
                    "left" if mods.platform => b.line(b.head).start,
                    "right" if mods.platform => b.line(b.head).end,
                    "up" if mods.platform => 0,
                    "down" if mods.platform => b.text.len(),
                    "left" if !mods.shift && !selection.is_empty() => selection.start,
                    "right" if !mods.shift && !selection.is_empty() => selection.end,
                    "left" | "right" => b.step(key == "right"),
                    "home" if command => 0,
                    "end" if command => b.text.len(),
                    "home" => b.line(b.head).start,
                    "end" => b.line(b.head).end,
                    _ => b.vertical(key == "down", &mut self.column),
                };
                self.buffer.select(pos, mods.shift);
            }
            // GPUI/Windows only calls TranslateMessage for unhandled keys.
            // The editor also leaves these alone while this input is active.
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn hit(&self, position: Point<Pixels>) -> Option<usize> {
        let first = self.rows.first()?;
        let last = self.rows.last()?;
        if position.y < first.origin.y && first.bytes.start > 0 {
            return Some(first.bytes.start - 1);
        }
        if position.y >= last.origin.y + HEIGHT && last.bytes.end < self.value().len() {
            return Some(last.bytes.end + 1);
        }
        let row = self
            .rows
            .iter()
            .find(|row| position.y < row.origin.y + HEIGHT)
            .unwrap_or(last);
        Some(row.nearest(self.value(), position.x))
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window);
        self.column = None;
        self.dragging = true;
        if let Some(pos) = self.hit(e.position) {
            self.buffer.select(pos, e.modifiers.shift);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(index) = self.hit(pos) {
            if self.buffer.head != index {
                self.buffer.select(index, true);
                cx.notify();
            }
        }
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        let capacity = ((f32::from(bounds.size.height) / f32::from(HEIGHT)) as usize).max(1);
        let caret = self.buffer.head;
        let current = self.value()[..caret].matches('\n').count();
        let count = self.value().matches('\n').count() + 1;
        self.top = self
            .top
            .min(current)
            .min(count.saturating_sub(capacity))
            .max((current + 1).saturating_sub(capacity));
        self.rows.clear();
        let placeholder = self.buffer.text.is_empty();
        let mut start = 0;
        let mut y =
            bounds.top() + ((bounds.size.height - HEIGHT * capacity as f32) / 2.).max(px(0.));
        for (index, text) in self
            .buffer
            .text
            .split('\n')
            .enumerate()
            .take(self.top + capacity)
        {
            let bytes = start..start + text.len();
            start = bytes.end + 1;
            if index < self.top {
                continue;
            }
            let display = if placeholder {
                if bounds.size.width >= px(305.) {
                    tr!(
                        "Введите текст…  Shift+Enter — новая строка",
                        "Type here…  Shift+Enter for a new line"
                    )
                } else {
                    tr!("Введите текст…", "Type here…")
                }
            } else {
                text
            };
            let line = if display.is_empty() {
                ShapedLine::default()
            } else {
                let run = TextRun {
                    len: display.len(),
                    font: font(super::UI_FONT),
                    color: rgb(if placeholder { 0x8296ae } else { 0xf3f7fe }).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(display.to_owned().into(), px(14.), &[run], None)
            };
            if index == current {
                let x = line.x_for_index(caret - bytes.start);
                let visible = (bounds.size.width - px(2.)).max(px(0.));
                self.left = self
                    .left
                    .min(x)
                    .min((line.width - visible).max(px(0.)))
                    .max(x - visible);
            }
            self.rows.push(Row {
                bytes,
                origin: point(bounds.left(), y),
                line,
            });
            y += HEIGHT;
        }
        for row in &mut self.rows {
            row.origin.x -= self.left;
        }
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let selected = self.buffer.selection();
        for row in &self.rows {
            if !selected.is_empty()
                && selected.start <= row.bytes.end
                && selected.end > row.bytes.start
            {
                let mut area = row.bounds(&selected);
                if selected.end > row.bytes.end {
                    area.size.width += px(4.);
                }
                window.paint_quad(fill(area, rgb(0x23546a)));
            }
            let _ = row.line.paint(row.origin, HEIGHT, window, cx);
            if let Some(mark) = &self.marked {
                if mark.start < row.bytes.end && mark.end > row.bytes.start {
                    let mut area = row.bounds(mark);
                    area.origin.y += HEIGHT - px(1.);
                    area.size.height = px(1.);
                    window.paint_quad(fill(area, rgb(ACCENT)));
                }
            }
            if self.is_focused(window)
                && selected.is_empty()
                && (row.bytes.start..=row.bytes.end).contains(&self.buffer.head)
            {
                let mut area = row.bounds(&selected);
                area.size.width = px(2.);
                window.paint_quad(fill(area, rgb(ACCENT)));
            }
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = cx.entity();
        let focus = self.focus.clone();
        div()
            .size_full()
            .rounded(px(7.))
            .bg(rgb(0x0b1420))
            .border_1()
            .border_color(rgb(if self.is_focused(window) {
                0x287a76
            } else {
                0x324359
            }))
            .px(px(8.))
            .py(px(4.))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input.clone()),
                            cx,
                        );
                        input.update(cx, |field, cx| {
                            field.layout(bounds, window);
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                field.paint(window, cx)
                            });
                        });
                        // Track the initiating press through a release outside the field.
                        let moving = input.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase.bubble() && moving.read(cx).dragging {
                                moving.update(cx, |field, cx| {
                                    field.dragging = e.pressed_button == Some(MouseButton::Left);
                                    if field.dragging {
                                        field.drag(e.position, cx);
                                    }
                                });
                            }
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase.capture()
                                && e.button == MouseButton::Left
                                && input.read(cx).dragging
                            {
                                input.update(cx, |field, cx| {
                                    field.dragging = false;
                                    field.drag(e.position, cx);
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = from_utf16(self.value(), range);
        *actual = Some(to_utf16(self.value(), bytes.clone()));
        Some(self.value()[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: to_utf16(self.value(), self.buffer.selection()),
            reversed: self.buffer.head < self.buffer.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|r| to_utf16(self.value(), r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if let Some(before) = self.before_composition.take() {
            self.remember(before);
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = range.map(|r| from_utf16(self.value(), r));
        self.edit(target, text, false, None, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = range.map(|r| from_utf16(self.value(), r));
        self.edit(target, text, true, selected, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.rows.is_empty() {
            self.layout(bounds, window);
        }
        let bytes = from_utf16(self.value(), range);
        let pos = if bytes == self.buffer.selection() {
            self.buffer.head
        } else {
            bytes.start
        };
        let row = self
            .rows
            .iter()
            .find(|row| (row.bytes.start..=row.bytes.end).contains(&pos))?;
        let mut rect = row.bounds(&bytes);
        rect.origin.x = rect.origin.x.max(bounds.left()).min(bounds.right());
        Some(rect)
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let pos = self.hit(position)?;
        Some(self.value()[..pos].encode_utf16().count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_ranges_stay_on_scalar_boundaries() {
        let text = "Я😀\n字";
        assert_eq!(to_utf16(text, 2..6), 1..3);
        assert_eq!(from_utf16(text, 1..3), 2..6);
        assert_eq!(from_utf16(text, 2..2), 2..2);
        assert_eq!(from_utf16(text, 4..usize::MAX), 7..10);
    }

    #[test]
    fn ime_selection_is_relative_to_replacement() {
        let mut b = Buffer::default();
        b.replace(0..0, "Привет!", None);
        let mark = b.replace(12..12, "😀漢字", Some(2..3));
        assert_eq!(&b.text[b.selection()], "漢");
        b.replace(mark, " мир", None);
        assert_eq!(b.text, "Привет мир!");
        assert_eq!(b.head, b.text.len() - 1);
    }

    #[test]
    fn selection_and_vertical_motion_keep_unicode_columns() {
        let mut b = Buffer::default();
        b.replace(0..0, "🙂а\r\n\rёжя", None);
        assert_eq!(b.text, "🙂а\n\nёжя");
        b.select(0, false);
        b.select(b.step(true), true);
        b.select(b.step(true), true);
        assert_eq!(&b.text[b.selection()], "🙂а");
        let mut goal = None;
        b.select(b.vertical(true, &mut goal), false);
        assert_eq!(b.head, "🙂а\n".len());
        b.select(b.vertical(true, &mut goal), false);
        assert_eq!(&b.text[b.head..], "я");
        b.select(b.step(false), true);
        assert_eq!(&b.text[b.selection()], "ж");
    }

    #[test]
    fn limit_counts_scalars_after_selection_is_removed() {
        let mut b = Buffer::default();
        b.replace(0..0, &"🚀".repeat(LIMIT + 5), None);
        assert_eq!(b.text.chars().count(), LIMIT);
        b.replace(4..12, "абв", None);
        assert!(b.text.starts_with("🚀аб🚀"));
        assert_eq!(b.text.chars().count(), LIMIT);
    }
}
