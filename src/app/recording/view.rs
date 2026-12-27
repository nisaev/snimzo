mod about;
mod microphone;
mod preferences;
use super::{Action, Panel, Stage, Tab};
use crate::{
    app::paint::{icon, Icon},
    video::{Codec, Container, Settings},
};
use gpui::{
    canvas, div, fill, point, prelude::*, px, rgb, size, App, Bounds, ClickEvent, CursorStyle, Div,
    FontWeight, HitboxBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    SharedString, Stateful, Window, WindowControlArea,
};

const BACKGROUND: u32 = 0x121b29;
const CONTROL: u32 = 0x202d3f;
const HOVER: u32 = 0x324359;
const ACTIVE: u32 = 0x1d4947;
const ACCENT: u32 = 0x53e1ca;
const TEXT: u32 = 0xf3f7fe;
const MUTED: u32 = 0xa2b4cb;
const RED: u32 = 0xff727c;

fn row() -> Div {
    div().flex().flex_row().items_center()
}

fn column() -> Div {
    div().flex().flex_col()
}

fn dot(color: u32, side: f32) -> Div {
    div()
        .size(px(side))
        .flex_none()
        .bg(rgb(color))
        .rounded_full()
}

#[cfg(all(test, windows))]
thread_local! {
    static ERRORS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(test, windows))]
pub(super) fn take_layout_errors() -> Vec<String> {
    ERRORS.with(|errors| errors.take())
}

// Inspect the actual GPUI layout in the hidden-window integration tests.
fn strip(_name: &'static str, _minimum: f32) -> Div {
    let strip = row().whitespace_nowrap();
    #[cfg(all(test, windows))]
    let strip = strip.on_children_prepainted(move |items, window, _| {
        let width = f32::from(window.viewport_size().width);
        if width < 410. {
            return;
        }
        let mut edge = 0.;
        for item in items {
            let left = f32::from(item.left());
            let right = f32::from(item.right());
            if left < edge - 1. || right > width + 1. || right - left < _minimum - 1. {
                ERRORS.with(|errors| {
                    errors.borrow_mut().push(format!(
                        "Recording {_name}, {width}px wide: {item:?}, previous right edge {edge}"
                    ))
                });
            }
            edge = right;
        }
    });
    strip
}

fn click(cx: &Context<Panel>, action: Action) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    let panel = cx.entity().downgrade();
    move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
        if event.standard_click() {
            let _ = panel.update(cx, |this, cx| this.action(action, window, cx));
        }
    }
}

fn button(cx: &Context<Panel>, text: &'static str, action: Action, enabled: bool) -> Stateful<Div> {
    let (background, hover, foreground) = if !enabled {
        (CONTROL, CONTROL, MUTED)
    } else {
        match action {
            Action::Start | Action::Folder | Action::SaveDefaults => (ACCENT, 0x81f1dc, 0x092e2c),
            Action::Stop => (RED, 0xff949b, 0x350f19),
            _ => (CONTROL, HOVER, TEXT),
        }
    };
    row()
        .id(text)
        .h(px(36.))
        .flex_none()
        .px(px(15.))
        .gap(px(8.))
        .rounded(px(7.))
        .bg(rgb(background))
        .text_color(rgb(foreground))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .when(matches!(action, Action::Start), |b| {
            b.child(dot(foreground, 10.))
        })
        .when(matches!(action, Action::Stop), |b| {
            b.child(div().size(px(10.)).rounded(px(2.)).bg(rgb(foreground)))
        })
        .child(text)
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(move |s| s.bg(rgb(hover)))
                .active(|s| s.opacity(0.78))
                .on_click(click(cx, action))
        })
}

fn source(cx: &Context<Panel>, label: &'static str, on: bool, updated: Settings) -> Stateful<Div> {
    let square = row()
        .size(px(17.))
        .flex_none()
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if on { ACCENT } else { 0x8194ad }))
        .when(on, |s| {
            s.bg(rgb(ACCENT)).child(icon(Icon::Check, 0x092e2c, 15.))
        });
    row()
        .id(label)
        .flex_1()
        .justify_center()
        .gap(px(7.))
        .h(px(39.))
        .rounded(px(7.))
        .bg(rgb(if on { 0x193738 } else { CONTROL }))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(if on { ACTIVE } else { HOVER })))
        .on_click(click(cx, Action::Set(updated)))
        .child(square)
        .child(label)
}

fn field(
    narrow: bool,
    title: &'static str,
    hint: Option<String>,
    controls: impl IntoElement,
) -> Div {
    let label = column()
        .flex_none()
        .w(px(if narrow { 98. } else { 140. }))
        .text_size(px(if narrow { 13. } else { 14. }))
        .line_height(px(18.))
        .child(title)
        .when_some(hint, |s, text| {
            s.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .text_color(rgb(MUTED))
                    .child(text),
            )
        });
    strip(title, 0.)
        .flex_none()
        .w_full()
        .h(px(36.))
        .gap(px(10.))
        .child(label)
        .child(controls)
}

fn choices<L: Into<SharedString>>(
    cx: &Context<Panel>,
    name: &'static str,
    current: Settings,
    options: impl IntoIterator<Item = (L, Settings)>,
) -> Div {
    let mut group = strip(name, 26.)
        .h(px(34.))
        .flex_1()
        .min_w(px(0.))
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(7.))
        .bg(rgb(CONTROL));
    for (index, (label, updated)) in options.into_iter().enumerate() {
        let active = updated == current;
        let label: SharedString = label.into();
        let item = row()
            .id((name, index))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .justify_center()
            .rounded(px(5.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(active, |s| s.bg(rgb(ACTIVE)).text_color(rgb(ACCENT)))
            .when(!active, |s| {
                s.cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_click(click(cx, Action::Set(updated)))
            })
            .child(label);
        group = group.child(item);
    }
    group
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Number {
    Scale,
    Quality,
    Bitrate,
}

impl Number {
    fn value(self, s: Settings) -> u32 {
        match self {
            Self::Scale => s.scale,
            Self::Quality => s.quality,
            Self::Bitrate => s.video_kbps.unwrap_or(6000),
        }
    }

    fn update(self, s: Settings, value: u32) -> Settings {
        match self {
            Self::Scale => Settings {
                scale: value.clamp(10, 100),
                ..s
            },
            Self::Quality => Settings {
                quality: value.clamp(1, 100),
                ..s
            },
            Self::Bitrate => Settings {
                video_kbps: Some(value.clamp(250, 100_000)),
                ..s
            },
        }
    }

    fn stepper(self, cx: &Context<Panel>, s: Settings) -> Div {
        let value = self.value(s);
        let scale = self == Self::Scale;
        let step = if self == Self::Bitrate { 250 } else { 1 };
        let arrow = |up: bool, to| {
            let next = self.update(s, to);
            let enabled = s != next;
            let name = if scale { "scale-step" } else { "rate-step" };
            let glyph = if up { Icon::Plus } else { Icon::Minus };
            let color = if enabled { TEXT } else { 0x62768e };
            row()
                .id((name, usize::from(up)))
                .h_full()
                .w(px(29.))
                .flex_none()
                .justify_center()
                .rounded(px(5.))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)))
                        .active(|s| s.opacity(0.72))
                        .on_click(click(cx, Action::Set(next)))
                })
                .child(icon(glyph, color, 15.))
        };
        strip("stepper", 26.)
            .flex_none()
            .h(px(34.))
            .w(px(if scale { 106. } else { 124. }))
            .rounded(px(7.))
            .p(px(2.))
            .bg(rgb(CONTROL))
            .child(arrow(false, value.saturating_sub(step)))
            .child(
                div()
                    .flex_1()
                    .text_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if scale {
                        format!("{value}%")
                    } else {
                        value.to_string()
                    }),
            )
            .child(arrow(true, value.saturating_add(step)))
    }

    // A logarithmic track keeps common 2–10 Mbps targets easy to reach.
    fn ratio(self, value: u32) -> f32 {
        if self == Self::Bitrate {
            (value as f32 / 250.).log(400.)
        } else {
            (value as f32 - 1.) / 99.
        }
        .clamp(0., 1.)
    }

    fn at(self, ratio: f32) -> u32 {
        let ratio = ratio.clamp(0., 1.);
        if self == Self::Bitrate {
            400_f32.powf(ratio).round() as u32 * 250
        } else {
            1 + (99. * ratio).round() as u32
        }
    }
}

fn slider(
    cx: &Context<Panel>,
    position: f32,
    next: impl Fn(&Panel, f32) -> Option<Action> + Copy + 'static,
) -> impl IntoElement {
    let panel = cx.weak_entity();
    canvas(
        |bounds, window, cx| {
            let hit = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            let drag = window.use_state(cx, |_, _| std::cell::Cell::new(false));
            (hit, drag)
        },
        move |bounds, (hit, drag), window, _| {
            let start = bounds.left() + px(7.);
            let width = (bounds.size.width - px(14.)).max(px(1.));
            let y = bounds.center().y;
            let thumb = start + width * position;
            window.set_cursor_style(CursorStyle::PointingHand, &hit);
            for (length, color) in [(width, HOVER), (thumb - start, ACCENT)] {
                if length > px(0.) {
                    let track = Bounds::new(point(start, y - px(2.)), size(length, px(4.)));
                    window.paint_quad(fill(track, rgb(color)).corner_radii(px(2.)));
                }
            }
            let handle = Bounds::new(point(thumb - px(7.), y - px(7.)), size(px(14.), px(14.)));
            window.paint_quad(fill(handle, rgb(ACCENT)).corner_radii(px(7.)));

            let set = move |x: Pixels, w: &mut Window, cx: &mut App| {
                let ratio = (f32::from(x - start) / f32::from(width)).clamp(0., 1.);
                let _ = panel.update(cx, |this, cx| {
                    if this.stage == Stage::Setup {
                        if let Some(action) = next(this, ratio) {
                            this.action(action, w, cx);
                        }
                    }
                });
            };
            let press = drag.clone();
            let begin = set.clone();
            window.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                if phase.bubble() && e.button == MouseButton::Left && hit.is_hovered(w) {
                    press.read(cx).set(true);
                    begin(e.position.x, w, cx);
                    cx.stop_propagation();
                }
            });
            let moving = drag.clone();
            let slide = set.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                if phase.bubble() && moving.read(cx).get() {
                    if e.pressed_button == Some(MouseButton::Left) {
                        slide(e.position.x, w, cx);
                    } else {
                        moving.read(cx).set(false);
                    }
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                if phase.capture() && e.button == MouseButton::Left && drag.read(cx).replace(false)
                {
                    set(e.position.x, w, cx);
                }
            });
        },
    )
    .flex_1()
    .h_full()
}

fn duration(seconds: u64) -> String {
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes:02}:{:02}", seconds % 60)
    } else {
        format!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    }
}

impl Panel {
    fn title_bar(&self, cx: &Context<Self>, inset: f32) -> Div {
        let area = self.area.map(|r| format!("{} × {}", r.width(), r.height()));
        let bar = strip("header", 0.);
        #[cfg(windows)]
        let bar = {
            let session = self.session.clone();
            bar.on_children_prepainted(move |items, _, _| {
                if let Some(drag) = items.first() {
                    crate::platform::window::drag_area(
                        session.hwnd(),
                        drag.left().into(),
                        drag.top().into(),
                        drag.size.width.into(),
                        drag.size.height.into(),
                    );
                }
            })
        };
        bar.flex_none()
            .h(px(54.))
            .px(px(inset))
            .child(
                row()
                    .h_full()
                    .flex_1()
                    .gap(px(10.))
                    .window_control_area(WindowControlArea::Drag)
                    .when(cfg!(target_os = "linux"), |r| {
                        r.on_mouse_down(MouseButton::Left, |event, w, _| {
                            if event.click_count == 2 {
                                w.zoom_window();
                            } else {
                                w.start_window_move();
                            }
                        })
                    })
                    .when(self.area.is_none(), |r| {
                        r.child(icon(Icon::Capture, ACCENT, 19.))
                    })
                    .when(self.area.is_some(), |r| {
                        r.child(
                            row()
                                .size(px(19.))
                                .rounded_full()
                                .justify_center()
                                .border_1()
                                .border_color(rgb(RED))
                                .child(dot(RED, 11.)),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if area.is_some() {
                                tr!("Запись экрана", "Screen recording")
                            } else {
                                tr!("Настройки", "Settings")
                            }),
                    )
                    .when_some(area.filter(|_| self.stage == Stage::Setup), |r, area| {
                        r.child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(area))
                    }),
            )
            .child(
                row()
                    .id("record-minimize")
                    .size(px(32.))
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_click(click(cx, Action::Minimize))
                    .child(icon(Icon::Minimize, TEXT, 17.)),
            )
            .child(
                row()
                    .id("record-close")
                    .size(px(32.))
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x943642)))
                    .on_click(click(cx, Action::Cancel))
                    .child(icon(Icon::Close, TEXT, 17.)),
            )
    }

    fn options(&self, cx: &Context<Self>, narrow: bool, gap: f32) -> Div {
        let s = self.settings;
        let defaults = self.area.is_none();
        let resolution = self.area.map(|r| {
            let (w, h) = s.output(r);
            format!("{w} × {h}")
        });
        let presets = [100, 75, 50, 33, 25].map(|scale| {
            let label = if narrow {
                scale.to_string()
            } else {
                format!("{scale}%")
            };
            (label, Settings { scale, ..s })
        });
        let scale = row()
            .flex_1()
            .min_w(px(0.))
            .gap(px(8.))
            .child(choices(cx, "scale", s, presets))
            .child(Number::Scale.stepper(cx, s));
        let fps = [15, 24, 30, 50, 60].map(|fps| (fps.to_string(), Settings { fps, ..s }));
        let formats = [
            (
                "MP4",
                Settings {
                    container: Container::Mp4,
                    ..s
                },
            ),
            (
                "MKV",
                Settings {
                    container: Container::Mkv,
                    ..s
                },
            ),
        ];
        let codecs = [
            (
                "AV1",
                Settings {
                    codec: Codec::Av1,
                    ..s
                },
            ),
            (
                "H.264",
                Settings {
                    codec: Codec::H264,
                    ..s
                },
            ),
            (
                "HEVC",
                Settings {
                    codec: Codec::Hevc,
                    ..s
                },
            ),
        ];
        let acceleration = [
            (
                tr!("Аппаратное", "Hardware"),
                Settings {
                    hardware: true,
                    ..s
                },
            ),
            (
                tr!("Программное", "Software"),
                Settings {
                    hardware: false,
                    ..s
                },
            ),
        ];
        let modes = [
            (
                tr!("Качество", "Quality"),
                Settings {
                    video_kbps: None,
                    ..s
                },
            ),
            (
                tr!("Битрейт", "Bitrate"),
                Settings {
                    video_kbps: s.video_kbps.or(Some(6000)),
                    ..s
                },
            ),
        ];
        let (number, name, hint) = if s.video_kbps.is_some() {
            (
                Number::Bitrate,
                tr!("Видеопоток", "Video bitrate"),
                tr!("кбит/с", "kbps"),
            )
        } else {
            (
                Number::Quality,
                tr!("Качество", "Quality"),
                if narrow {
                    tr!("от 1 до 100", "1 to 100")
                } else {
                    tr!("100 — максимум", "100 is highest")
                },
            )
        };
        let rate = strip("value", 0.)
            .flex_1()
            .h_full()
            .gap(px(10.))
            .child(slider(
                cx,
                number.ratio(number.value(s)),
                move |this, ratio| {
                    let next = number.update(this.settings, number.at(ratio));
                    (next != this.settings).then_some(Action::Set(next))
                },
            ))
            .child(number.stepper(cx, s));
        let audio = if defaults || s.audio() {
            let rates = [64, 96, 128, 160, 192, 256, 320]
                .map(|audio_kbps| (audio_kbps.to_string(), Settings { audio_kbps, ..s }));
            choices(cx, "audio", s, rates)
        } else {
            row()
                .flex_1()
                .h(px(34.))
                .justify_center()
                .rounded(px(7.))
                .text_color(rgb(MUTED))
                .text_size(px(13.))
                .bg(rgb(CONTROL))
                .child(tr!("Без звука", "No audio"))
        };
        column()
            .w_full()
            .flex_none()
            .gap(px(gap))
            .py(px(4.))
            .child(if defaults {
                strip("profile-options", 105.)
                    .flex_none()
                    .gap(px(14.))
                    .child(div().w(px(144.)).flex().child(source(
                        cx,
                        tr!("Курсор", "Pointer"),
                        s.cursor,
                        Settings {
                            cursor: !s.cursor,
                            ..s
                        },
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(rgb(MUTED))
                            .child(tr!(
                                "Микрофон и звук системы включаются перед каждой записью.",
                                "Choose microphone and system audio before each recording."
                            )),
                    )
            } else {
                strip("sources", 105.)
                    .gap(px(7.))
                    .flex_none()
                    .child(source(
                        cx,
                        tr!("Звук системы", "System audio"),
                        s.system,
                        Settings {
                            system: !s.system,
                            ..s
                        },
                    ))
                    .child(source(
                        cx,
                        tr!("Микрофон", "Microphone"),
                        s.microphone,
                        Settings {
                            microphone: !s.microphone,
                            ..s
                        },
                    ))
                    .child(source(
                        cx,
                        tr!("Курсор", "Pointer"),
                        s.cursor,
                        Settings {
                            cursor: !s.cursor,
                            ..s
                        },
                    ))
            })
            .when(!defaults && s.microphone, |c| {
                c.child(self.microphone_panel(cx))
            })
            .child(field(narrow, tr!("Масштаб", "Scale"), resolution, scale))
            .child(field(
                narrow,
                if narrow {
                    tr!("Кадры/с", "Frame rate")
                } else {
                    tr!("Кадров в секунду", "Frames per second")
                },
                None,
                choices(cx, "fps", s, fps),
            ))
            .child(field(
                narrow,
                tr!("Контейнер", "Container"),
                None,
                choices(cx, "format", s, formats),
            ))
            .child(field(
                narrow,
                tr!("Видеокодек", "Video codec"),
                None,
                choices(cx, "codec", s, codecs),
            ))
            .when(cfg!(windows), |root| {
                root.child(field(
                    narrow,
                    tr!("Кодирование", "Encoder"),
                    None,
                    choices(cx, "hardware", s, acceleration),
                ))
            })
            .child(field(
                narrow,
                tr!("Режим", "Rate control"),
                None,
                choices(cx, "mode", s, modes),
            ))
            .child(field(narrow, name, Some(hint.into()), rate))
            .child(field(
                narrow,
                tr!("Звук AAC", "AAC audio"),
                (defaults || s.audio()).then(|| tr!("кбит/с", "kbps").into()),
                audio,
            ))
            .child(
                row()
                    .flex_none()
                    .h(px(26.))
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .text_color(rgb(MUTED))
                    .child(icon(Icon::SaveAs, MUTED, 16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(self.video_folder()),
                    )
                    .when(cfg!(windows) && !narrow && !defaults, |r| {
                        r.child(tr!(
                            "Стоп через значок в трее",
                            "Click the tray icon to stop"
                        ))
                    }),
            )
    }

    fn completed(&self) -> Div {
        let Some(area) = self.area else {
            return column();
        };
        let (w, h) = self.settings.output(area);
        let summary = trf!(
            "{w} × {h}   ·   {} кадр/с   ·   {}",
            "{w} × {h}   ·   {} fps   ·   {}",
            self.settings.fps,
            duration(self.elapsed)
        );
        column()
            .w_full()
            .items_center()
            .text_center()
            .gap(px(12.))
            .py(px(20.))
            .child(
                row()
                    .size(px(56.))
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(ACTIVE))
                    .child(icon(Icon::Check, ACCENT, 32.)),
            )
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Запись сохранена", "Recording saved")),
            )
            .child(div().text_color(rgb(MUTED)).child(summary))
            .when_some(self.result.as_ref(), |s, path| {
                s.child(
                    div()
                        .w_full()
                        .p(px(14.))
                        .rounded(px(9.))
                        .bg(rgb(CONTROL))
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .whitespace_normal()
                        .child(path.display().to_string()),
                )
            })
            .when(!self.encoder.is_empty(), |s| {
                s.child(
                    div()
                        .w_full()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(self.encoder.clone()),
                )
            })
    }

    fn compact(&self, cx: &Context<Self>) -> Div {
        let (status, color) = match self.stage {
            Stage::Preparing => (tr!("Подготовка…", "Preparing…"), 0xffc878),
            Stage::Stopping => (tr!("Завершение…", "Finishing…"), MUTED),
            _ => (tr!("Запись", "Recording"), RED),
        };
        let bar = row();
        #[cfg(windows)]
        let bar = {
            let session = self.session.clone();
            bar.on_children_prepainted(move |items, _, _| {
                if let Some(drag) = items.first() {
                    crate::platform::window::drag_area(
                        session.hwnd(),
                        drag.left().into(),
                        drag.top().into(),
                        drag.size.width.into(),
                        drag.size.height.into(),
                    );
                }
            })
        };
        bar.size_full()
            .pl(px(14.))
            .pr(px(8.))
            .gap(px(6.))
            .child(
                row()
                    .h_full()
                    .flex_1()
                    .gap(px(10.))
                    .window_control_area(WindowControlArea::Drag)
                    .when(cfg!(target_os = "linux"), |r| {
                        r.on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_move())
                    })
                    .child(dot(color, 10.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child(status),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .child(duration(self.elapsed)),
                    ),
            )
            .child(button(
                cx,
                tr!("Стоп", "Stop"),
                Action::Stop,
                self.stage != Stage::Stopping,
            ))
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = column()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BACKGROUND))
            .font_family(crate::app::editor::UI_FONT)
            .text_size(px(14.))
            .text_color(rgb(TEXT))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key));
        if matches!(
            self.stage,
            Stage::Preparing | Stage::Recording | Stage::Stopping
        ) {
            return root.child(self.compact(cx));
        }

        let size = window.viewport_size();
        let narrow = size.width < px(520.);
        let inset = if narrow { 12. } else { 18. };
        let overhead = if self.preferences() {
            53.
        } else if self.settings.microphone {
            82.
        } else {
            0.
        };
        let gap = ((f32::from(size.height) - 490. - overhead) / 9.).clamp(7., 14.);
        let setup = self.stage == Stage::Setup;
        let defaults = setup && self.area.is_none();
        let validation = if setup {
            self.area
                .and_then(|area| self.settings.validate(area).err())
        } else {
            None
        };
        let warning = validation.as_ref().or(self.warning.as_ref());
        let content = div()
            .id(if !defaults {
                "record-content"
            } else {
                match self.tab {
                    Tab::General => "general-content",
                    Tab::Video => "video-content",
                    Tab::Saving => "save-content",
                    Tab::About => "about-content",
                }
            })
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .px(px(inset))
            .overflow_y_scroll()
            .child(
                match (setup, defaults, self.tab) {
                    (false, _, _) => self.completed(),
                    (_, true, Tab::General) => self.general(cx, narrow),
                    (_, true, Tab::Saving) => self.saving(cx, narrow),
                    (_, true, Tab::About) => self.about(cx),
                    _ => self.options(cx, narrow, gap),
                }
                .w((size.width - px(inset * 2.)).max(px(1.))),
            );
        let actions = strip("actions", 0.)
            .flex_none()
            .h(px(64.))
            .px(px(inset))
            .border_t_1()
            .border_color(rgb(CONTROL))
            .justify_end()
            .gap(px(10.))
            .when(defaults && self.tab != Tab::About, |r| {
                r.child(button(
                    cx,
                    tr!("Сбросить", "Reset"),
                    Action::ResetTab,
                    self.tab_modified(),
                ))
                .child(div().flex_1())
            })
            .child(button(
                cx,
                if setup {
                    tr!("Отмена", "Cancel")
                } else {
                    tr!("Закрыть", "Close")
                },
                Action::Cancel,
                true,
            ))
            .child(if defaults {
                button(cx, tr!("Сохранить", "Save"), Action::SaveDefaults, true)
            } else if setup {
                button(
                    cx,
                    tr!("Начать запись", "Start recording"),
                    Action::Start,
                    validation.is_none() && (!self.settings.microphone || self.mic.ready()),
                )
            } else {
                button(
                    cx,
                    tr!("Открыть папку", "Open folder"),
                    Action::Folder,
                    self.result.is_some(),
                )
            });
        let client = cfg!(windows)
            || (cfg!(target_os = "linux")
                && matches!(
                    window.window_decorations(),
                    gpui::Decorations::Client { .. }
                ));
        let root = root.when(client, |r| r.child(self.title_bar(cx, inset)))
            .when(cfg!(unix) && !defaults && setup, |r| {
                r.child(
                    div()
                        .px(px(inset))
                        .py(px(8.))
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child(tr!(
                            "Для остановки нажмите Ctrl+Shift+F11, если сочетание свободно. Или восстановите окно Snimzo и нажмите «Стоп».",
                            "Press Ctrl+Shift+F11 to stop if the shortcut is available. You can also restore Snimzo and press Stop."
                        )),
                )
            })
            .when(defaults, |r| r.child(self.tabs(cx, inset)))
            .child(content)
            .when_some(warning, |root, message| {
                root.child(
                    div()
                        .id("record-warning")
                        .flex_none()
                        .overflow_y_scroll()
                        .max_h(px(72.))
                        .mx(px(inset))
                        .mb(px(8.))
                        .p(px(9.))
                        .rounded(px(7.))
                        .bg(rgb(0x402a36))
                        .text_color(rgb(0xffbcc2))
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .child(message.clone()),
                )
            })
            .child(actions);
        #[cfg(target_os = "linux")]
        let root = crate::app::unix::resize_edges(root, window);
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_tracks_cover_their_range_and_round_trip_steps() {
        for value in 1..=100 {
            assert_eq!(Number::Quality.at(Number::Quality.ratio(value)), value);
        }
        for value in (250..=100_000).step_by(250) {
            assert_eq!(Number::Bitrate.at(Number::Bitrate.ratio(value)), value);
        }
        assert_eq!(Number::Bitrate.at(-1.), 250);
        assert_eq!(Number::Bitrate.at(2.), 100_000);
    }

    #[test]
    fn elapsed_time_rolls_over_to_hours() {
        assert_eq!(duration(0), "00:00");
        assert_eq!(duration(3599), "59:59");
        assert_eq!(duration(3601), "1:00:01");
    }
}
