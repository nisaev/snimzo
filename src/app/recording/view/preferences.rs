use super::*;
use crate::{
    i18n::Language,
    preferences::{ImageFormat, TrayClick},
};

fn label(text: &'static str) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn segments(
    cx: &Context<Panel>,
    id: &'static str,
    current: Action,
    items: impl IntoIterator<Item = (&'static str, Action)>,
) -> Div {
    let mut group = strip(id, 70.)
        .w_full()
        .h(px(38.))
        .p(px(3.))
        .flex_none()
        .gap(px(3.))
        .rounded(px(9.))
        .bg(rgb(CONTROL));
    for (i, (text, action)) in items.into_iter().enumerate() {
        let on = action == current;
        group = group.child(
            row()
                .id((id, i))
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .justify_center()
                .rounded(px(6.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .when(on, |r| r.bg(rgb(ACTIVE)).text_color(rgb(ACCENT)))
                .when(!on, |r| {
                    r.cursor_pointer()
                        .hover(|h| h.bg(rgb(HOVER)))
                        .on_click(click(cx, action))
                })
                .child(text),
        );
    }
    group
}

fn toggle(cx: &Context<Panel>, text: &'static str, on: bool, action: Action) -> Stateful<Div> {
    row()
        .id(text)
        .w_full()
        .min_h(px(45.))
        .py(px(6.))
        .gap(px(12.))
        .cursor_pointer()
        .on_click(click(cx, action))
        .child(div().flex_1().min_w(px(0.)).whitespace_normal().child(text))
        .child(
            row()
                .w(px(37.))
                .h(px(21.))
                .px(px(3.))
                .rounded_full()
                .bg(rgb(if on { ACCENT } else { HOVER }))
                .when(on, |r| r.justify_end())
                .child(dot(if on { 0x112f2d } else { TEXT }, 15.)),
        )
}

fn shortcut(title: &'static str, key: &'static str) -> Div {
    row()
        .h(px(26.))
        .gap(px(8.))
        .text_size(px(13.))
        .text_color(rgb(MUTED))
        .child(div().flex_1().child(title))
        .child(
            div()
                .rounded(px(4.))
                .px(px(8.))
                .py(px(2.))
                .bg(rgb(CONTROL))
                .text_size(px(12.))
                .text_color(rgb(TEXT))
                .child(key),
        )
}

impl Panel {
    pub(super) fn tabs(&self, cx: &Context<Self>, inset: f32) -> Div {
        let mut tabs = strip("settings-tabs", 86.)
            .h(px(45.))
            .px(px(inset))
            .flex_none()
            .mb(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(CONTROL));
        for (i, tab) in Tab::available().enumerate() {
            let active = self.tab == tab;
            tabs = tabs.child(
                row()
                    .id(("settings-tab", i))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .justify_center()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active { ACCENT } else { MUTED }))
                    .border_b_2()
                    .border_color(if active { rgb(ACCENT) } else { rgb(BACKGROUND) })
                    .when(!active, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(rgb(CONTROL)).text_color(rgb(TEXT)))
                            .on_click(click(cx, Action::Page(tab)))
                    })
                    .child(tab.title()),
            );
        }
        tabs
    }

    pub(super) fn general(&self, cx: &Context<Self>, narrow: bool) -> Div {
        let p = &self.prefs;
        let system = if narrow || cfg!(unix) {
            tr!("Система", "System")
        } else {
            tr!("Как в Windows", "Use Windows")
        };
        column()
            .w_full()
            .flex_none()
            .py(px(12.))
            .gap(px(12.))
            .child(label(tr!("Язык интерфейса", "Language")))
            .child(segments(
                cx,
                "language",
                Action::Language(p.language),
                [
                    (system, Action::Language(Language::System)),
                    ("Русский", Action::Language(Language::Russian)),
                    ("English", Action::Language(Language::English)),
                ],
            ))
            .when(cfg!(windows), |panel| {
                panel
                    .child(div().mt(px(7.)).child(label(tr!(
                        "Левый щелчок по значку в трее",
                        "Left-click the tray icon"
                    ))))
                    .child(segments(
                        cx,
                        "tray-click",
                        Action::TrayClick(p.tray_click),
                        [
                            (
                                tr!("Область", "Region"),
                                Action::TrayClick(TrayClick::Region),
                            ),
                            (
                                tr!("Весь экран", "Full screen"),
                                Action::TrayClick(TrayClick::Full),
                            ),
                            (tr!("Видео", "Video"), Action::TrayClick(TrayClick::Video)),
                        ],
                    ))
            })
            .child(
                column()
                    .border_y_1()
                    .border_color(rgb(CONTROL))
                    .py(px(5.))
                    .when(
                        cfg!(windows) || crate::app::recording::supports_snap(),
                        |c| {
                            c.child(toggle(
                                cx,
                                tr!(
                                    "Подсвечивать окна под курсором",
                                    "Highlight windows under the pointer"
                                ),
                                p.snap,
                                Action::ToggleSnap,
                            ))
                        },
                    )
                    .child(toggle(
                        cx,
                        tr!(
                            "Открывать снимок сразу в редакторе",
                            "Open screenshots in the editor"
                        ),
                        p.edit_immediately,
                        Action::ToggleEdit,
                    ))
                    .when(cfg!(windows), |panel| {
                        panel.child(toggle(
                            cx,
                            tr!(
                                "Проверять обновления на GitHub",
                                "Check GitHub for updates automatically"
                            ),
                            p.automatic_updates,
                            Action::ToggleUpdates,
                        ))
                    }),
            )
            .when(cfg!(windows), |panel| {
                panel.child(
                    column()
                        .mt(px(5.))
                        .gap(px(7.))
                        .child(label(tr!("Горячие клавиши", "Shortcuts")))
                        .child(shortcut(
                            tr!("Снимок области", "Capture region"),
                            "Print Screen",
                        ))
                        .child(shortcut(
                            tr!("Весь рабочий стол", "Capture desktop"),
                            "Ctrl+Print Screen",
                        ))
                        .child(shortcut(
                            tr!("Остановить запись", "Stop recording"),
                            "Ctrl+Shift+F11",
                        )),
                )
            })
            .when(cfg!(unix), |panel| {
                panel.child(
                    column()
                        .gap(px(7.))
                        .mt(px(5.))
                        .child(label(tr!("Клавиши окна запуска", "Launcher shortcuts")))
                        .child(shortcut(tr!("Снимок области", "Capture region"), "R"))
                        .child(shortcut(tr!("Весь экран", "Full screen"), "F"))
                        .child(shortcut(tr!("Настройки", "Settings"), "S")),
                )
            })
    }

    pub(super) fn saving(&self, cx: &Context<Self>, narrow: bool) -> Div {
        let p = &self.prefs;
        let q = p.jpeg_quality;
        let video_folder = self
            .video_path
            .as_deref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| tr!("Видео", "Videos"));
        let path = p
            .folder
            .as_ref()
            .or(self.default_folder.as_ref())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| tr!("Документы / Snimzo", "Documents / Snimzo").into());
        let target = match p.format {
            ImageFormat::Png => tr!(
                "Без потерь. Подходит для текста и интерфейсов.",
                "Lossless. Recommended for text and interfaces."
            ),
            ImageFormat::Jpeg => tr!(
                "Компактное изображение с потерями. Подходит для фотографий.",
                "Smaller, lossy images. Recommended for photographs."
            ),
            ImageFormat::Bmp => tr!(
                "Без сжатия. Занимает больше места на диске.",
                "Uncompressed. Uses more disk space."
            ),
        };
        column()
            .flex_none()
            .w_full()
            .py(px(12.))
            .gap(px(12.))
            .child(label(tr!("Папка снимков", "Screenshots folder")))
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(rgb(CONTROL))
                    .text_size(px(13.))
                    .whitespace_normal()
                    .overflow_hidden()
                    .child(path),
            )
            .child(
                strip("save-controls", 0.)
                    .gap(px(10.))
                    .child(button(cx, tr!("Выбрать…", "Choose…"), Action::Browse, true))
                    .child(button(
                        cx,
                        tr!("По умолчанию", "Use default"),
                        Action::DefaultPath,
                        p.folder.is_some(),
                    )),
            )
            .when(Tab::available().any(|tab| tab == Tab::Video), |view| {
                view.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(trf!(
                            "Видеозаписи хранятся во вложенной папке «{video_folder}».",
                            "Recordings go in the {video_folder} subfolder."
                        )),
                )
            })
            .child(
                div()
                    .mt(px(6.))
                    .border_t_1()
                    .border_color(rgb(CONTROL))
                    .pt(px(16.))
                    .child(label(tr!("Формат снимка", "Screenshot format"))),
            )
            .child(segments(
                cx,
                "still-format",
                Action::Format(p.format),
                [
                    ("PNG", Action::Format(ImageFormat::Png)),
                    ("JPEG", Action::Format(ImageFormat::Jpeg)),
                    ("BMP", Action::Format(ImageFormat::Bmp)),
                ],
            ))
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .text_size(px(13.))
                    .whitespace_normal()
                    .child(target),
            )
            .when(p.format == ImageFormat::Jpeg, |c| {
                c.child(
                    strip("jpeg-quality", 0.)
                        .h(px(38.))
                        .gap(px(if narrow { 8. } else { 12. }))
                        .child(div().flex_none().child(tr!("Качество", "Quality")))
                        .child(slider(cx, (q as f32 - 50.) / 50., |p, x| {
                            let value = 50 + (x * 50.).round() as u32;
                            (p.prefs.jpeg_quality != value).then_some(Action::Quality(value))
                        }))
                        .child(button(
                            cx,
                            "−",
                            Action::Quality(q.saturating_sub(1)),
                            q > 50,
                        ))
                        .child(div().w(px(32.)).text_center().child(q.to_string()))
                        .child(button(cx, "+", Action::Quality(q + 1), q < 100)),
                )
            })
            .child(
                column()
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(rgb(CONTROL))
                    .pt(px(12.))
                    .child(shortcut(
                        tr!("Сохранить", "Save"),
                        if cfg!(target_os = "macos") {
                            "⌘S"
                        } else {
                            "Ctrl+S"
                        },
                    ))
                    .child(shortcut(
                        tr!("Сохранить как…", "Save as…"),
                        if cfg!(target_os = "macos") {
                            "⇧⌘S"
                        } else {
                            "Ctrl+Shift+S"
                        },
                    )),
            )
    }
}
