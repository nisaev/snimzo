use super::{Action, Editor, Layout, Scrub, FOOTER, HEADER, MARGIN, NARROW, UI_FONT};
use crate::{
    app::paint::{draft, icon, Icon},
    document::COLORS,
    geometry,
    ink::Tool,
};
use gpui::{
    div, img, prelude::*, px, rgb, rgba, ClickEvent, CursorStyle, Div, FontWeight, MouseButton,
    ObjectFit, Stateful, Window, WindowControlArea,
};

const BACKGROUND: u32 = 0x121b29;
const PANEL: u32 = 0x202d3f;
const HOVER: u32 = 0x324359;
const ACCENT: u32 = 0x53e1ca;
const TEXT: u32 = 0xf3f7fe;
const MUTED: u32 = 0xa2b4cb;

struct Tip(&'static str);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        let label = self
            .0
            .replace("Ctrl+", "Cmd+")
            .replace("Cmd+Y", "Cmd+Shift+Z");
        #[cfg(not(target_os = "macos"))]
        let label = self.0;
        div()
            .rounded(px(7.))
            .px(px(10.))
            .py(px(6.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(HOVER))
            .text_color(rgb(TEXT))
            .font_family(UI_FONT)
            .text_size(px(12.))
            .whitespace_nowrap()
            .child(label)
    }
}

fn line() -> Div {
    div().h(px(21.)).w(px(1.)).bg(rgb(0x334155)).flex_none()
}

fn row() -> Div {
    div().flex().flex_row().items_center()
}

// On Linux the compositor can require client decorations even when the
// application requested a native title bar. Never draw both sets of controls.
fn client_frame(window: &Window) -> bool {
    cfg!(windows)
        || (cfg!(target_os = "linux")
            && matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            ))
}

fn strip(top: f32, height: f32) -> Div {
    let panel = row()
        .absolute()
        .left(px(MARGIN))
        .right(px(MARGIN))
        .top(px(top))
        .h(px(height));
    #[cfg(all(windows, test))]
    let panel = panel.on_children_prepainted(move |items, window, _| {
        super::checks::check_strip(items, top, height, window);
    });
    panel
}

impl Editor {
    fn button(
        &self,
        cx: &Context<Self>,
        action: Action,
        picture: Icon,
        hint: &'static str,
        label: &'static str,
    ) -> Stateful<Div> {
        let active = match action {
            Action::Tool(t) => self.document.tool == t,
            Action::Plate => self.document.plate,
            Action::Bold => self.document.bold,
            Action::Filled => self.document.filled,
            _ => false,
        };
        let primary = matches!(action, Action::Copy | Action::Accept);
        let enabled = match action {
            Action::Copy | Action::Save | Action::SaveAs => self.image.is_some(),
            Action::Undo => self.input.as_ref().map_or_else(
                || self.document.can_undo() || self.crop.is_some(),
                |entry| entry.field.read(cx).can_undo(),
            ),
            Action::Delete | Action::Duplicate => self.selection.is_some() && self.input.is_none(),
            Action::Order(delta) => self.selection.is_some_and(|i| {
                if delta > 0 {
                    i + 1 < self.document.count()
                } else {
                    i > 0
                }
            }),
            Action::Adjust(delta) => self.active().sized().is_some_and(|(lo, hi)| {
                let v = self.document.sizes.get(self.active());
                if delta > 0 {
                    v < hi
                } else {
                    v > lo
                }
            }),
            Action::Redo => self.input.as_ref().map_or_else(
                || self.document.can_redo() && self.crop.is_none(),
                |entry| entry.field.read(cx).can_redo(),
            ),
            Action::Out => self.zoom > 1.0,
            Action::In => self.zoom < 12.,
            _ => true,
        };
        let large = matches!(
            action,
            Action::Copy | Action::Save | Action::SaveAs | Action::Edit | Action::Accept
        );
        let text = if !enabled {
            0x526278
        } else if primary {
            0x092e2c
        } else if active {
            ACCENT
        } else if large {
            TEXT
        } else {
            0xc3d0e0
        };
        let background = if primary {
            rgb(ACCENT)
        } else if active {
            rgb(0x194743)
        } else if large {
            rgb(PANEL)
        } else {
            rgba(0)
        };
        let hover = if action == Action::Close {
            0x943642
        } else if primary {
            0x81f1dc
        } else if active {
            0x225753
        } else {
            HOVER
        };
        let side = if large { 36. } else { 31. };
        // A translated tooltip is not an element ID. Several controls reuse
        // the same icon (e.g. stroke width and zoom both have +/- buttons).
        let group = match action {
            Action::Tool(_) => "editor-tool",
            Action::Adjust(_) => "editor-size",
            Action::Accept | Action::Cancel if self.input.is_some() => "editor-text",
            Action::Accept | Action::Cancel => "editor-crop",
            Action::RetryPreview => "editor-preview",
            _ => "editor-button",
        };
        let mut button = row()
            .id((group, picture as usize))
            .justify_center()
            .rounded(px(7.))
            .h(px(side))
            .flex_none()
            .gap(px(7.))
            .bg(background)
            .text_color(rgb(text))
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(13.))
            .whitespace_nowrap()
            .child(icon(
                picture,
                text,
                if matches!(action, Action::Tool(_)) {
                    19.
                } else {
                    17.
                },
            ))
            .tooltip(move |_, cx| cx.new(|_| Tip(hint)).into());
        button = if label.is_empty() {
            button.w(px(side))
        } else {
            button.px(px(if large { 12. } else { 8. })).child(label)
        };
        if enabled {
            button = button
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(hover)))
                .active(|style| style.opacity(0.76))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.action(action, window, cx)
                }));
        }
        button
    }

    fn header(&self, layout: &Layout, window: &Window, cx: &Context<Self>) -> Div {
        let image = self.document.image();
        let size_label = format!("{} × {} px", image.width, image.height);
        let local_controls = client_frame(window);
        let mut header = strip(0., HEADER).gap(px(5.));
        #[cfg(windows)]
        {
            let session = self.session.clone();
            let editing = self.editing;
            header = header.on_children_prepainted(move |items, _window, _| {
                // The spacer follows either Back or the logo and app name.
                // In preview the logo can also be dragged. Always exclude
                // the selection controls and the caption buttons on the right.
                if let Some(bounds) = items.get(if editing { 1 } else { 2 }) {
                    let left = if editing {
                        bounds.origin.x
                    } else {
                        items[0].origin.x
                    };
                    crate::platform::window::drag_area(
                        session.hwnd(),
                        left.into(),
                        bounds.origin.y.into(),
                        (bounds.origin.x + bounds.size.width - left).into(),
                        bounds.size.height.into(),
                    );
                }
                // GPUI stores one prepaint listener per div, replacing the
                // generic one from strip(). Keep header layout checks active.
                #[cfg(test)]
                super::checks::check_strip(items, 0., HEADER, _window);
            });
        }
        if self.editing {
            header = header.child(self.button(
                cx,
                Action::Back,
                Icon::Back,
                tr!("К снимку   Esc", "Back to screenshot   Esc"),
                tr!("Готово", "Done"),
            ));
        } else {
            header = header.child(crate::brand::logo(19.)).child(
                div()
                    .ml(px(3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Snimzo"),
            );
        }
        header
            .child(
                row()
                    .flex_1()
                    .min_w(px(48.))
                    .h_full()
                    .gap(px(10.))
                    .pl(px(8.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(cfg!(windows), |row| {
                        row.window_control_area(WindowControlArea::Drag)
                    })
                    .when(cfg!(target_os = "linux"), |row| {
                        row.on_mouse_down(MouseButton::Left, |event, window, _| {
                            if event.click_count == 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                    })
                    .when(layout.width > 330., |row| {
                        row.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(size_label),
                        )
                    }),
            )
            .when(
                self.editing && self.selection.is_some() && self.input.is_none(),
                |mut r| {
                    if self.active() == Tool::Text && layout.width >= 500. {
                        r = r.child(self.button(
                            cx,
                            Action::EditText,
                            Icon::Text,
                            tr!("Изменить подпись   F2", "Edit text   F2"),
                            if layout.width >= 720. {
                                tr!("Изменить текст", "Edit text")
                            } else {
                                ""
                            },
                        ));
                    }
                    if layout.width >= 620. {
                        r = r
                            .child(self.button(
                                cx,
                                Action::Order(i32::MAX),
                                Icon::Up,
                                tr!("На передний план   Home", "Bring to front   Home"),
                                "",
                            ))
                            .child(self.button(
                                cx,
                                Action::Order(i32::MIN),
                                Icon::Down,
                                tr!("На задний план   End", "Send to back   End"),
                                "",
                            ))
                            .child(line());
                    }
                    if layout.width >= 440. {
                        r = r.child(self.button(
                            cx,
                            Action::Duplicate,
                            Icon::Duplicate,
                            tr!("Дублировать   Ctrl+D", "Duplicate   Ctrl+D"),
                            "",
                        ));
                    }
                    r.child(self.button(
                        cx,
                        Action::Delete,
                        Icon::Delete,
                        tr!("Удалить   Delete", "Delete   Del"),
                        "",
                    ))
                    .when(local_controls, |row| row.child(line()))
                },
            )
            .when(local_controls, |row| {
                row.child(self.button(
                    cx,
                    Action::Minimize,
                    Icon::Minimize,
                    tr!("Свернуть", "Minimize"),
                    "",
                ))
                .child(self.button(
                    cx,
                    Action::Close,
                    Icon::Close,
                    tr!("Закрыть", "Close"),
                    "",
                ))
            })
    }

    fn toolbar(&self, layout: &Layout, cx: &Context<Self>) -> Div {
        let w = layout.width;
        let tools = [
            (
                Tool::Select,
                tr!("Выбрать", "Select"),
                tr!("Выбрать и переместить   V", "Select and move   V"),
            ),
            (Tool::Pen, "", tr!("Перо   1 / F", "Pen   1 / F")),
            (Tool::Line, "", tr!("Линия   L", "Line   L")),
            (
                Tool::Arrow,
                tr!("Стрелка", "Arrow"),
                tr!("Стрелка   2 / A", "Arrow   2 / A"),
            ),
            (
                Tool::Rectangle,
                "",
                tr!("Прямоугольник   3 / R", "Rectangle   3 / R"),
            ),
            (Tool::Ellipse, "", tr!("Эллипс   4 / E", "Ellipse   4 / E")),
            (
                Tool::Text,
                tr!("Текст", "Text"),
                tr!("Текст   6 / T", "Text   6 / T"),
            ),
            (
                Tool::Step,
                tr!("Номер", "Number"),
                tr!("Нумерация   7 / N", "Numbered marker   7 / N"),
            ),
            (Tool::Highlight, "", tr!("Маркер   H", "Highlighter   H")),
            (Tool::Spotlight, "", tr!("Фокус   S", "Spotlight   S")),
            (Tool::Blur, "", tr!("Размытие   B", "Blur   B")),
            (Tool::Pixelate, "", tr!("Пикселизация   P", "Pixelate   P")),
            (
                Tool::Redact,
                tr!("Скрыть", "Redact"),
                tr!(
                    "Непрозрачная заливка   5 / X",
                    "Redact with a solid color   5 / X"
                ),
            ),
            (
                Tool::Crop,
                tr!("Обрезать", "Crop"),
                tr!("Обрезать   C", "Crop   C"),
            ),
        ];
        let group = |start: usize, end: usize| {
            let mut r = row().gap(px(if w < 670. { 2. } else { 4. }));
            for (i, (tool, label, hint)) in tools.iter().copied().enumerate().take(end).skip(start)
            {
                if w >= 670. && [1, 6, 8, 13].contains(&i) {
                    r = r.child(line().mx(px(3.)));
                }
                let words = w >= 1000.
                    || (w >= 825. && matches!(tool, Tool::Text | Tool::Step | Tool::Crop))
                    || (w >= 700. && tool == Tool::Text);
                r = r.child(self.button(
                    cx,
                    Action::Tool(tool),
                    tool.into(),
                    hint,
                    if words { label } else { "" },
                ));
            }
            r
        };
        let history = row()
            .gap(px(2.))
            .child(self.button(
                cx,
                Action::Undo,
                Icon::Undo,
                tr!("Отменить   Ctrl+Z", "Undo   Ctrl+Z"),
                "",
            ))
            .child(self.button(
                cx,
                Action::Redo,
                Icon::Redo,
                tr!("Повторить   Ctrl+Y", "Redo   Ctrl+Y"),
                "",
            ));
        let narrow = w < NARROW;
        let first = strip(HEADER, 34.)
            .justify_between()
            .child(group(0, if narrow { 7 } else { 14 }))
            .child(history);
        let mut block = div().child(first);
        if narrow {
            block = block.child(
                strip(HEADER + 34., 34.)
                    .justify_between()
                    .child(group(7, 14))
                    .child(
                        row()
                            .gap(px(2.))
                            .child(self.button(
                                cx,
                                Action::Out,
                                Icon::Minus,
                                tr!("Уменьшить", "Zoom out"),
                                "",
                            ))
                            .child(self.button(
                                cx,
                                Action::In,
                                Icon::Plus,
                                tr!("Увеличить", "Zoom in"),
                                "",
                            )),
                    ),
            );
        }
        let top = HEADER + if narrow { 69. } else { 35. };
        block.child(self.options(layout, top, cx))
    }

    fn palette(&self, w: f32, cx: &Context<Self>) -> Div {
        let side = if w < 430. {
            18.
        } else if w < 620. {
            21.
        } else {
            24.
        };
        let mut palette = row().gap(px(if w < 430. { 1. } else { 3. }));
        for (i, color) in COLORS.iter().copied().enumerate() {
            let selected = i == self.document.color;
            palette = palette.child(
                row()
                    .id(("color", i))
                    .size(px(side))
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if selected { rgb(TEXT) } else { rgba(0) })
                    .hover(|s| s.border_color(rgb(MUTED)))
                    .tooltip(move |_, cx| {
                        cx.new(|_| {
                            Tip([
                                tr!("Красный", "Red"),
                                tr!("Оранжевый", "Orange"),
                                tr!("Жёлтый", "Yellow"),
                                tr!("Зелёный", "Green"),
                                tr!("Синий", "Blue"),
                                tr!("Фиолетовый", "Purple"),
                                tr!("Белый", "White"),
                                tr!("Чёрный", "Black"),
                            ][i])
                        })
                        .into()
                    })
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.action(Action::Color(i), w, cx)),
                    )
                    .child(
                        div()
                            .size(px(side - 6.))
                            .rounded_full()
                            .bg(rgb(color))
                            .border_1()
                            .border_color(rgba(0xffffff29)),
                    ),
            );
        }
        palette
    }

    fn options(&self, layout: &Layout, top: f32, cx: &Context<Self>) -> Div {
        let t = self.active();
        let width = layout.width;
        let mut r = strip(top, 41.).gap(px(if width < 430. { 3. } else { 8. }));
        let name = match t {
            Tool::Select => tr!("Выберите пометку мышью", "Click an annotation to select it"),
            Tool::Pen | Tool::Arrow | Tool::Line | Tool::Ellipse | Tool::Rectangle => {
                tr!("Толщина", "Thickness")
            }
            Tool::Redact => tr!("Сплошная заливка", "Solid fill"),
            Tool::Text => tr!("Шрифт", "Font size"),
            Tool::Step => tr!("Диаметр", "Diameter"),
            Tool::Highlight => tr!("Насыщенность", "Opacity"),
            Tool::Spotlight => tr!("Затемнение", "Dimming"),
            Tool::Blur => tr!("Радиус", "Radius"),
            Tool::Pixelate => tr!("Блок", "Block size"),
            Tool::Crop => tr!("Выделите часть снимка", "Drag to select an area to crop"),
        };
        let label = |s: &'static str| {
            div()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(s)
        };
        if t == Tool::Crop {
            if let Some(area) = self.crop_area() {
                return r
                    .child(
                        div()
                            .text_size(px(12.))
                            .child(format!("{} × {} px", area.width, area.height)),
                    )
                    .child(div().flex_1())
                    .child(self.button(
                        cx,
                        Action::Cancel,
                        Icon::Close,
                        tr!("Отмена   Esc", "Cancel   Esc"),
                        "",
                    ))
                    .child(self.button(
                        cx,
                        Action::Accept,
                        Icon::Check,
                        tr!("Применить обрезку   Enter", "Apply crop   Enter"),
                        tr!("Обрезать", "Crop"),
                    ));
            }
            return r.child(label(name));
        }
        let filled_shape = matches!(t, Tool::Ellipse | Tool::Rectangle) && self.document.filled;
        if !filled_shape && (width >= 600. || !t.colored() || t == Tool::Redact) {
            r = r.child(label(name));
        }
        if t.sized().is_some() && !filled_shape {
            let value = self.document.sizes.get(t);
            let unit = if t.percent() { "%" } else { " px" };
            let field = row()
                .bg(rgb(PANEL))
                .rounded(px(7.))
                .on_scroll_wheel(cx.listener(Self::size_wheel))
                .child(self.button(
                    cx,
                    Action::Adjust(-1),
                    Icon::Minus,
                    tr!("Уменьшить размер   [", "Decrease size   ["),
                    "",
                ))
                .child(
                    row()
                        .id("edit-size")
                        .w(px(49.))
                        .h(px(30.))
                        .justify_center()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(|s| s.text_color(rgb(ACCENT)))
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                Tip(tr!(
                                    "Тяните влево или вправо либо крутите колесо",
                                    "Drag left or right, or use the scroll wheel"
                                ))
                            })
                            .into()
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                                this.scrub = Some(Scrub {
                                    start: e.position.x.into(),
                                    value,
                                    merged: false,
                                });
                                cx.stop_propagation();
                            }),
                        )
                        .child(format!("{value}{unit}")),
                )
                .child(self.button(
                    cx,
                    Action::Adjust(1),
                    Icon::Plus,
                    tr!("Увеличить размер   ]", "Increase size   ]"),
                    "",
                ));
            r = r.child(field);
            if width >= 825. && !t.percent() {
                let presets = &match t {
                    Tool::Text => [16, 24, 32, 48],
                    Tool::Step => [24, 36, 48, 64],
                    Tool::Blur | Tool::Pixelate => [4, 8, 16, 24],
                    _ => [1, 3, 6, 12],
                };
                let mut quick = row().gap(px(1.));
                for &n in presets {
                    let stamp = t.label() || matches!(t, Tool::Blur | Tool::Pixelate);
                    let mut cell = row()
                        .id(("preset", n as usize))
                        .w(px(28.))
                        .h(px(28.))
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .bg(if value == n { rgb(0x1d4849) } else { rgba(0) })
                        .text_color(rgb(if value == n { ACCENT } else { MUTED }))
                        .hover(|s| s.bg(rgb(HOVER)))
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.action(Action::Value(n), w, cx)),
                        );
                    if stamp {
                        cell = cell.child(n.to_string());
                    } else {
                        cell = cell.child(
                            div()
                                .rounded_full()
                                .size(px(n as f32 + 1.))
                                .bg(rgb(if value == n { ACCENT } else { TEXT })),
                        );
                    }
                    quick = quick.child(cell);
                }
                r = r.child(quick);
            }
        }
        match t {
            Tool::Text => {
                r = r.child(
                    row()
                        .gap(px(1.))
                        .child(self.button(
                            cx,
                            Action::Bold,
                            Icon::Bold,
                            tr!("Полужирный", "Bold"),
                            "",
                        ))
                        .child(self.button(
                            cx,
                            Action::Plate,
                            Icon::Plate,
                            tr!("Контрастная подложка", "Contrasting background"),
                            if width >= 970. {
                                tr!("Подложка", "Background")
                            } else {
                                ""
                            },
                        )),
                );
            }
            Tool::Rectangle | Tool::Ellipse => {
                r = r.child(self.button(
                    cx,
                    Action::Filled,
                    if self.document.filled {
                        Icon::Filled
                    } else {
                        Icon::Outline
                    },
                    tr!("Рамка или заливка", "Switch between outline and fill"),
                    if width >= 700. {
                        tr!("Заливка", "Fill")
                    } else {
                        ""
                    },
                ));
            }
            Tool::Step => {
                let next = self.document.next_step();
                // Never truncate the number to a different value when the
                // palette, step size and restart button share a narrow row.
                if width >= 480. || next < 1000 {
                    r = r.child(div().text_size(px(12.)).text_color(rgb(ACCENT)).child(
                        if width >= 635. {
                            trf!("Далее  {next}", "Next  {next}")
                        } else {
                            trf!("№{next}", "#{next}")
                        },
                    ));
                }
                r = r.child(self.button(
                    cx,
                    Action::Restart,
                    Icon::Reset,
                    tr!("Начать нумерацию с 1", "Restart numbering at 1"),
                    "",
                ));
            }
            _ => {}
        }
        if t.colored() {
            r = r.child(div().flex_1()).child(self.palette(width, cx));
        }
        r
    }

    fn footer(&self, layout: &Layout, cx: &Context<Self>) -> Div {
        let w = layout.width;
        let editing = self.editing;
        let input = self.input.as_ref();
        let mut footer =
            strip(layout.height - FOOTER, FOOTER).gap(px(if w < 460. { 4. } else { 7. }));
        if let Some(writing) = input {
            footer = footer
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(54.))
                        .child(writing.field.clone()),
                )
                .child(self.button(
                    cx,
                    Action::Cancel,
                    Icon::Close,
                    tr!("Отменить ввод   Esc", "Cancel text entry   Esc"),
                    "",
                ))
                .child(self.button(
                    cx,
                    Action::Accept,
                    Icon::Check,
                    tr!("Применить текст   Enter", "Apply text   Enter"),
                    if w > 650. {
                        tr!("Готово", "Done")
                    } else {
                        ""
                    },
                ))
                .child(line());
        } else if editing {
            let percent = layout.image.w * layout.dpi * 100. / self.document.image().width as f32;
            let mut zoom = row().gap(px(1.));
            if w >= NARROW {
                zoom = zoom.child(self.button(
                    cx,
                    Action::Out,
                    Icon::Minus,
                    tr!("Уменьшить   −", "Zoom out   −"),
                    "",
                ));
            }
            zoom = zoom.child(
                row()
                    .w(px(52.))
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .child(format!("{percent:.0}%")),
            );
            if w >= NARROW {
                zoom = zoom.child(self.button(
                    cx,
                    Action::In,
                    Icon::Plus,
                    tr!("Увеличить   +", "Zoom in   +"),
                    "",
                ));
            }
            zoom = zoom.child(self.button(
                cx,
                Action::Fit,
                Icon::Fit,
                tr!("Вписать в окно   0", "Fit to window   0"),
                "",
            ));
            footer = footer.child(zoom);
            if w >= 900. {
                let text = if self.zoom > 1. {
                    if cfg!(target_os = "macos") {
                        tr!("Cmd + перетаскивание для сдвига", "Cmd + drag to pan")
                    } else if cfg!(target_os = "linux") {
                        tr!("Ctrl + перетаскивание для сдвига", "Ctrl + drag to pan")
                    } else {
                        tr!(
                            "Сдвиг средней кнопкой мыши",
                            "Drag with the middle mouse button to pan"
                        )
                    }
                } else {
                    match self.active() {
                        Tool::Arrow | Tool::Line => {
                            tr!("Shift фиксирует угол", "Hold Shift to snap the angle")
                        }
                        Tool::Ellipse => tr!("Shift для круга", "Hold Shift for a circle"),
                        Tool::Rectangle => tr!("Shift для квадрата", "Hold Shift for a square"),
                        Tool::Step => {
                            tr!("Щелчок — следующий номер", "Click to add the next number")
                        }
                        Tool::Select => tr!(
                            "ПКМ выбирает любую пометку",
                            "Right-click to select an annotation"
                        ),
                        Tool::Text => tr!("Щёлкните для ввода текста", "Click to add text"),
                        Tool::Crop => tr!("Enter применяет обрезку", "Press Enter to crop"),
                        Tool::Redact => tr!(
                            "Заливка скроет выделенное",
                            "Cover the selection with a solid color"
                        ),
                        Tool::Blur | Tool::Pixelate => tr!(
                            "Для личных данных — «Скрыть»",
                            "Use Redact for sensitive data"
                        ),
                        _ => tr!(
                            "Shift + колесо меняет размер",
                            "Shift + scroll to adjust the size"
                        ),
                    }
                };
                footer = footer.child(
                    div()
                        .ml(px(6.))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(text),
                );
            }
            footer = footer.child(div().flex_1());
        }
        let copy_label = if input.is_some() && w < 760. {
            ""
        } else {
            tr!("Копировать", "Copy")
        };
        // The shorter English labels leave room for all actions even in a
        // compact preview. Keep the text field usable while entering a label.
        let english = crate::i18n::english();
        let save_label = if input.is_some() && w < 840. || editing && !english && w < 488. {
            ""
        } else {
            tr!("Сохранить", "Save")
        };
        let all_labels = if english {
            420.
        } else if editing {
            630.
        } else {
            552.
        };
        // A system font can be wider than Segoe UI. Keep the Save As icon
        // accessible before allowing the row to crowd the primary actions.
        let all_labels = if cfg!(windows) {
            all_labels
        } else {
            all_labels + 48.
        };
        let as_label = if input.is_some() && w < 950. || w < all_labels {
            ""
        } else {
            tr!("Сохранить как…", "Save as…")
        };
        let copy = self.button(
            cx,
            Action::Copy,
            Icon::Copy,
            if self.input.is_some() {
                tr!(
                    "Копировать снимок   Ctrl+Shift+C",
                    "Copy screenshot   Ctrl+Shift+C"
                )
            } else {
                tr!("Копировать снимок   Ctrl+C", "Copy screenshot   Ctrl+C")
            },
            copy_label,
        );
        let save = self.button(
            cx,
            Action::Save,
            Icon::Save,
            tr!(
                "Сохранить в папку снимков   Ctrl+S",
                "Save to the screenshots folder   Ctrl+S"
            ),
            save_label,
        );
        let choose = self.button(
            cx,
            Action::SaveAs,
            Icon::SaveAs,
            tr!("Сохранить как…   Ctrl+Shift+S", "Save as…   Ctrl+Shift+S"),
            as_label,
        );
        if editing {
            footer.child(save).child(choose).child(copy)
        } else {
            footer
                .justify_between()
                .child(copy)
                .child(save)
                .child(choose)
                .child(self.button(
                    cx,
                    Action::Edit,
                    Icon::Pen,
                    tr!("Разметить   E", "Annotate   E"),
                    if w < 448. && !english {
                        ""
                    } else {
                        tr!("Разметить", "Annotate")
                    },
                ))
        }
    }

    fn selection_overlay(&self, layout: &Layout) -> Div {
        let mut overlay = div().absolute().top_0().left_0().size_full();
        let current = if let Some(crop) = self.crop.as_ref() {
            Some(crop)
        } else if self.document.tool == Tool::Select && self.input.is_none() {
            self.gesture
                .as_ref()
                .map(|g| &g.current)
                .or_else(|| self.selected())
        } else {
            None
        };
        let image = self.document.image();
        let sx = layout.image.w / image.width as f32;
        let sy = layout.image.h / image.height as f32;
        if let Some(m) = current {
            let b = geometry::bounds(m);
            if m.tool != Tool::Crop {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .left(px(b.left as f32 * sx - 3.))
                        .top(px(b.top as f32 * sy - 3.))
                        .w(px((b.right - b.left + 1) as f32 * sx + 6.))
                        .h(px((b.bottom - b.top + 1) as f32 * sy + 6.))
                        .border_1()
                        .border_color(rgb(ACCENT))
                        .child(div().size_full().border_1().border_color(rgba(0x06211dcc))),
                );
            }
            for p in geometry::handles(m) {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .left(px((p.x as f32 + 0.5) * sx - 4.))
                        .top(px((p.y as f32 + 0.5) * sy - 4.))
                        .size(px(8.))
                        .rounded(px(1.5))
                        .bg(rgb(0xffffff))
                        .border_1()
                        .border_color(rgb(0x09635c)),
                );
            }
        }
        if let Some(entry) = &self.input {
            if entry.preview.is_none() {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .left(px(entry.anchor.x as f32 * sx))
                        .top(px(entry.anchor.y as f32 * sy))
                        .w(px(3.))
                        .h(px(
                            (self.document.sizes.get(Tool::Text) as f32 * sy).max(10.)
                        ))
                        .bg(rgb(ACCENT))
                        .border_1()
                        .border_color(rgb(0x134642)),
                );
            }
        }
        overlay
    }

    fn canvas(&self, layout: &Layout, cx: &Context<Self>) -> Div {
        let area = layout.area;
        let image = layout.image;
        let Some(texture) = self.image.clone() else {
            return row()
                .absolute()
                .left(px(area.x))
                .top(px(area.y))
                .w(px(area.w))
                .h(px(area.h))
                .justify_center()
                .bg(rgb(0x09111c))
                .child(self.button(
                    cx,
                    Action::RetryPreview,
                    Icon::Redo,
                    tr!("Повторить", "Retry"),
                    tr!("Обновить предпросмотр", "Refresh preview"),
                ));
        };
        let mut sheet = div()
            .absolute()
            .overflow_hidden()
            .left(px(image.x - area.x))
            .top(px(image.y - area.y))
            .w(px(image.w))
            .h(px(image.h))
            .child(
                img(texture)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );
        if let Some(mark) = self.document.draft.as_ref().or(self.crop.as_ref()) {
            let src = self.document.image();
            sheet = sheet.child(draft(mark.clone(), src.width, src.height));
        }
        sheet = sheet.child(self.selection_overlay(layout));
        let cursor = if self.pan.is_some() || self.gesture.is_some() {
            CursorStyle::ClosedHand
        } else if self.editing && self.document.tool == Tool::Select {
            CursorStyle::Arrow
        } else if self.editing && self.document.tool == Tool::Text {
            CursorStyle::IBeam
        } else if self.editing {
            CursorStyle::Crosshair
        } else {
            CursorStyle::Arrow
        };
        div()
            .absolute()
            .left(px(area.x))
            .top(px(area.y))
            .w(px(area.w))
            .h(px(area.h))
            .bg(rgb(0x09111c))
            .rounded(px(7.))
            .overflow_hidden()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pointer_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::pointer_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::pointer_down))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .child(sheet)
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.layout(window);
        let mut root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .font_family(UI_FONT)
            .text_size(px(14.))
            .track_focus(&self.focus)
            // Test for an active field at event time. The canvas can create
            // it during this very click, after the root was rendered.
            .on_any_mouse_down(cx.listener(|this, _: &gpui::MouseDownEvent, w, cx| {
                if this.session.busy.get() {
                    return;
                }
                if let Some(entry) = &this.input {
                    w.prevent_default();
                    entry.field.read(cx).focus(w);
                }
            }))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::pointer_move))
            .capture_any_mouse_up(cx.listener(Self::pointer_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::pointer_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::pointer_up))
            .child(self.header(&layout, window, cx));
        if self.editing {
            root = root.child(self.toolbar(&layout, cx));
        }
        root = root
            .child(self.canvas(&layout, cx))
            .child(self.footer(&layout, cx));
        if let Some(warning) = self.warning.as_deref().or(self.export_status) {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(FOOTER + 8.))
                    .left(px(24.))
                    .right(px(24.))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .bg(rgb(PANEL))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(rgb(if self.warning.is_some() {
                        0xffb3a5
                    } else {
                        ACCENT
                    }))
                    .child(warning.to_owned()),
            );
        }
        #[cfg(target_os = "linux")]
        {
            root = crate::app::unix::resize_edges(root, window);
        }
        root
    }
}
