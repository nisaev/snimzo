//! Capture first, then open the editor. The launcher never covers a capture.
use super::{
    paint::{icon, Icon},
    *,
};
use crate::{
    brand,
    desktop::{self, Capture},
    preferences::Preferences,
};
use gpui::{div, prelude::*, rgb, ClickEvent, FocusHandle, FontWeight, KeyDownEvent, Window};
use std::time::Duration;

#[cfg(target_os = "linux")]
pub(super) fn resize_edges(mut root: gpui::Div, window: &Window) -> gpui::Div {
    use gpui::MouseButton;
    if !client_frame(window) || window.is_maximized() || window.is_fullscreen() {
        return root;
    }
    use gpui::CursorStyle::{
        ResizeLeftRight, ResizeUpDown, ResizeUpLeftDownRight, ResizeUpRightDownLeft,
    };
    use gpui::ResizeEdge::*;

    let view = window.viewport_size();
    let (w, h) = (f32::from(view.width), f32::from(view.height));
    let edge = 4.;
    let corner = 10.;
    for (side, cursor, x, y, width, height) in [
        (Top, ResizeUpDown, 0., 0., w, edge),
        (Bottom, ResizeUpDown, 0., h - edge, w, edge),
        (Left, ResizeLeftRight, 0., 0., edge, h),
        (Right, ResizeLeftRight, w - edge, 0., edge, h),
        (TopLeft, ResizeUpLeftDownRight, 0., 0., corner, corner),
        (
            BottomRight,
            ResizeUpLeftDownRight,
            w - corner,
            h - corner,
            corner,
            corner,
        ),
        (
            TopRight,
            ResizeUpRightDownLeft,
            w - corner,
            0.,
            corner,
            corner,
        ),
        (
            BottomLeft,
            ResizeUpRightDownLeft,
            0.,
            h - corner,
            corner,
            corner,
        ),
    ] {
        root = root.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(width))
                .h(px(height))
                .occlude()
                .cursor(cursor)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.start_window_resize(side);
                    cx.stop_propagation();
                }),
        );
    }
    root
}

fn client_frame(window: &Window) -> bool {
    cfg!(target_os = "linux")
        && matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        )
}

// A Wayland compositor can leave all window controls to the client.
// On X11 request this for selection overlays too, to avoid a second frame.
pub(super) fn decorations(overlay: bool) -> Option<gpui::WindowDecorations> {
    (cfg!(target_os = "linux")
        && (overlay
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var_os("WAYLAND_SOCKET").is_some()))
    .then_some(gpui::WindowDecorations::Client)
}

fn command(arg: &str) -> Option<Event> {
    match arg {
        "--region" => Some(Event::Region),
        "--full" => Some(Event::Full),
        "--video" => Some(Event::Video),
        "--settings" => Some(Event::Preferences),
        _ => None,
    }
}

fn help() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!(
            "snimzo [--region | --full | --settings]\n  Для снимка основного дисплея разрешите запись экрана в настройках macOS.",
            "snimzo [--region | --full | --settings]\n  Allow screen recording in macOS settings to capture the main display."
        )
    } else {
        tr!(
            "snimzo [--region | --full | --video | --settings]\n  Для записи видео нужны локальный сеанс X11 и FFmpeg.",
            "snimzo [--region | --full | --video | --settings]\n  --video requires local X11 and FFmpeg."
        )
    }
}

fn recording_unavailable() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!(
            "В этой версии для macOS доступны снимки и разметка. Запись видео пока не поддерживается.",
            "This macOS preview supports screenshots and annotation. Video recording is not yet available."
        )
    } else {
        tr!(
            "Для записи видео нужны локальный сеанс X11 и FFmpeg.",
            "Recording requires a local X11 session and FFmpeg."
        )
    }
}

pub fn run() {
    #[cfg(target_os = "linux")]
    if desktop::handle_helper() {
        return;
    }
    let mut args = std::env::args().skip(1);
    let first = args.next().unwrap_or_default();
    if first == "--version" {
        println!("{} {}", brand::PRODUCT, brand::VERSION);
        return;
    }
    crate::preferences::refresh_language();
    if first == "--help" || first == "-h" {
        println!("{} {} · DD\n  {}", brand::PRODUCT, brand::VERSION, help());
        return;
    }
    let mode = command(&first);
    if mode.is_some() && args.next().as_deref() == Some("--after-launcher") {
        std::thread::sleep(Duration::from_millis(300));
    }
    // A portal might wait for consent. There is no GPUI event loop to block yet.
    let captured = match mode {
        Some(Event::Preferences) | None => Ok(None),
        Some(Event::Video) if !desktop::can_record() => Err(recording_unavailable().into()),
        _ => desktop::capture(),
    };
    if matches!(mode, Some(Event::Full | Event::Region | Event::Video))
        && matches!(captured, Ok(None))
    {
        return;
    }
    Application::new().run(move |cx| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
        cx.spawn(async move |cx| {
            let session = Rc::new(Session::default());
            let result = match (mode, captured) {
                (Some(Event::Preferences), _) => session.open_recording_panel(None, cx),
                (Some(mode), Ok(Some(frame))) => {
                    pixels(frame, cx).and_then(|b| session.open(mode, (0, 0, b), cx))
                }
                (_, Err(message)) => Err(message),
                _ => return show_launcher(None, cx),
            };
            if let Err(message) = result {
                show_launcher(Some(message), cx);
            }
        })
        .detach();
    });
}

fn pixels(frame: Capture, cx: &mut AsyncApp) -> Result<Bitmap, String> {
    let png = match frame {
        Capture::Pixels(b) => return Ok(b),
        Capture::Png(png) => png,
    };
    let image = Image::from_bytes(ImageFormat::Png, png);
    let image = cx
        .update(|cx| image.to_image_data(cx.svg_renderer()))
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let size = image.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    let bytes = image
        .as_bytes(0)
        .ok_or(tr!("Пустое изображение.", "Empty image."))?;
    if width == 0
        || height == 0
        || width as u64 * height as u64 > 64 * 1024 * 1024
        || bytes.len() != width as usize * height as usize * 4
    {
        return Err(tr!("Неверный размер изображения.", "Invalid image size.").into());
    }
    // A window-only screenshot can contain transparent rounded corners.
    // Composite against a dark background rather than exposing RGB hidden by alpha.
    let mut pixels = bytes.to_vec();
    for p in pixels.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 24 * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
    }
    Ok(Bitmap {
        width,
        height,
        pixels,
    })
}

fn title(text: &str) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(text.to_owned().into()),
        ..Default::default()
    }
}

fn show_launcher(error: Option<String>, cx: &mut AsyncApp) {
    let _ = cx.update(|cx| {
        let h = if error.is_some() {
            430.
        } else if desktop::can_record() {
            340.
        } else {
            285.
        };
        let win = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(414.), px(h)), cx)),
                window_min_size: Some(size(px(340.), px(270.))),
                titlebar: Some(title(brand::PRODUCT)),
                window_decorations: decorations(false),
                app_id: Some("snimzo".into()),
                ..Default::default()
            },
            |w, cx| {
                let focus = cx.focus_handle();
                w.focus(&focus);
                cx.new(|_| Launcher { focus, error })
            },
        );
        if let Err(e) = win {
            eprintln!("Snimzo: {e}");
            cx.quit();
        }
    });
}

struct Launcher {
    focus: FocusHandle,
    error: Option<String>,
}

impl Launcher {
    fn launch(&mut self, flag: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let result = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .arg(flag)
                .arg("--after-launcher")
                .spawn()
        });
        match result {
            Ok(_) => w.remove_window(),
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }

    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.is_held {
            return;
        }
        match e.keystroke.key.as_str() {
            "escape" => w.remove_window(),
            "enter" | "r" | "к" => self.launch("--region", w, cx),
            "f" | "а" => self.launch("--full", w, cx),
            "v" | "м" if desktop::can_record() => self.launch("--video", w, cx),
            "," | "s" | "ы" => self.launch("--settings", w, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client = client_frame(window);
        let mut group = div()
            .id("launcher")
            .size_full()
            .flex()
            .flex_col()
            .p(px(20.))
            .overflow_y_scroll()
            .gap(px(8.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .font_family(editor::UI_FONT)
            .bg(rgb(0x121b29))
            .text_color(rgb(0xf3f7fe))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(8.))
                    .when(client, |header| {
                        header.on_mouse_down(gpui::MouseButton::Left, |event, w, _| {
                            if event.click_count == 2 {
                                w.zoom_window();
                            } else {
                                w.start_window_move();
                            }
                        })
                    })
                    .child(brand::logo(46.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(23.))
                            .child(div().text_color(rgb(0x53e1ca)).child("DD>"))
                            .child(brand::PRODUCT),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xa2b4cb))
                            .child(brand::VERSION),
                    )
                    .when(client, |header| {
                        header.child(
                            div()
                                .id("close-launcher")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(30.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(0x943642)))
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(|event, w, _| {
                                    if event.standard_click() {
                                        w.remove_window();
                                    }
                                })
                                .child(icon(Icon::Close, 0xf3f7fe, 16.)),
                        )
                    }),
            )
            .when_some(self.error.clone(), |d, message| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(rgb(0xff9f9e))
                        .child(message),
                )
            });
        for (flag, which, label, key) in [
            (
                "--region",
                Icon::Capture,
                tr!("Снимок области", "Capture region"),
                "R",
            ),
            ("--full", Icon::Fit, tr!("Весь экран", "Full screen"), "F"),
            (
                "--video",
                Icon::Filled,
                tr!("Запись экрана (видео)", "Record screen (video)"),
                "V",
            ),
            (
                "--settings",
                Icon::Outline,
                tr!("Настройки", "Settings"),
                "S",
            ),
        ] {
            if flag == "--video" && !desktop::can_record() {
                continue;
            }
            let accent = if flag == "--video" {
                0xff888c
            } else {
                0x53e1ca
            };
            group = group.child(
                div()
                    .id(flag)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(48.))
                    .flex_none()
                    .px(px(15.))
                    .rounded(px(9.))
                    .bg(rgb(0x202d3f))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x324359)))
                    .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                        if e.standard_click() {
                            this.launch(flag, w, cx);
                        }
                    }))
                    .child(icon(which, accent, 19.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(15.))
                            .child(label),
                    )
                    .child(
                        div()
                            .text_color(rgb(0xa2b4cb))
                            .text_size(px(12.))
                            .child(key),
                    ),
            );
        }
        let root = div().relative().size_full().child(group);
        #[cfg(target_os = "linux")]
        let root = resize_edges(root, window);
        root
    }
}

impl Session {
    pub(super) fn open(
        self: &Rc<Self>,
        event: Event,
        desktop: Desktop,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        let (x, y, image) = desktop;
        let overlay = matches!(event, Event::Region | Event::Video);
        if overlay && image.width.max(image.height) > TEXTURE_LIMIT {
            return Err(tr!(
                "Для этого экрана используйте «Весь экран».",
                "This display is too large to select a region. Use Full screen."
            )
            .into());
        }
        let editing = !overlay && Preferences::load_or_default().edit_immediately;
        let bounds = Rect {
            left: x,
            top: y,
            right: x + image.width as i32,
            bottom: y + image.height as i32,
        };
        let session = self.clone();
        let handle = cx
            .update(|cx| -> Result<AnyWindowHandle, String> {
                let screen = cx
                    .primary_display()
                    .map(|d| d.bounds().size)
                    .unwrap_or(size(px(1024.), px(768.)));
                let view = if overlay {
                    let fit = (f32::from(screen.width) / image.width as f32)
                        .min(f32::from(screen.height) / image.height as f32);
                    size(px(image.width as f32 * fit), px(image.height as f32 * fit))
                } else {
                    let view = if editing {
                        size(px(1050.), px(720.))
                    } else {
                        size(px(566.), px(356.))
                    };
                    view.min(&size(
                        (screen.width - px(24.)).max(px(1.)),
                        (screen.height - px(80.)).max(px(1.)),
                    ))
                };
                let mut placement = WindowBounds::centered(view, cx);
                // Only request true fullscreen when the frozen image fits the
                // display. A multi-monitor image must keep its aspect ratio.
                if cfg!(target_os = "linux")
                    && overlay
                    && (f32::from(view.width - screen.width)).abs() < 1.
                    && (f32::from(view.height - screen.height)).abs() < 1.
                {
                    if let Some(display) = cx.primary_display() {
                        placement = WindowBounds::Fullscreen(display.bounds());
                    }
                }
                let options = WindowOptions {
                    window_bounds: Some(placement),
                    window_decorations: decorations(overlay),
                    titlebar: (!overlay).then(|| {
                        title(if editing {
                            tr!("Snimzo · Разметка", "Snimzo · Annotate")
                        } else {
                            brand::PRODUCT
                        })
                    }),
                    is_movable: !overlay,
                    is_minimizable: !overlay,
                    is_resizable: !overlay,
                    window_min_size: (!overlay).then(|| size(px(376.), px(300.))),
                    kind: if overlay && cfg!(target_os = "macos") {
                        WindowKind::PopUp
                    } else {
                        WindowKind::Normal
                    },
                    app_id: Some("snimzo".into()),
                    ..Default::default()
                };
                if overlay {
                    selection::open(
                        session,
                        options,
                        image,
                        bounds,
                        Monitor { work: bounds },
                        event == Event::Video,
                        cx,
                    )
                } else {
                    editor::open(session, options, image, editing, cx)
                }
            })
            .map_err(|e| e.to_string())??;
        self.dirty.set(false);
        if let Some(old) = self.current.replace(Some(Surface { handle })) {
            close(old.handle, cx);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn help_only_lists_commands_available_on_this_platform() {
        for flag in ["--region", "--full", "--settings"] {
            assert!(help().contains(flag));
        }
        assert_eq!(help().contains("--video"), cfg!(target_os = "linux"));
        assert_eq!(
            recording_unavailable().contains("X11"),
            cfg!(target_os = "linux")
        );
    }

    #[test]
    fn only_known_commands_are_capture_requests() {
        assert_eq!(command("--settings"), Some(Event::Preferences));
        assert_eq!(command("--region"), Some(Event::Region));
        assert_eq!(command("--full"), Some(Event::Full));
        assert_eq!(command("--video"), Some(Event::Video));
        assert!(command("--capture").is_none());
        assert!(command("").is_none());
    }
}
