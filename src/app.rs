//! The resident instance only owns the tray and shortcuts. DirectX, textures
//! and screenshots live in a short-lived invocation of the very same binary.
//! Anonymous pipes carry one-byte commands and acknowledgments, never images.
mod editor;
mod paint;
mod recording;
#[cfg(windows)]
mod resident;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::run;
mod selection;

#[cfg(unix)]
use crate::{
    bitmap::{Bitmap, TEXTURE_LIMIT},
    desktop::{
        tray::{self, Event},
        window::{Monitor, Rect},
    },
};
#[cfg(windows)]
use crate::{
    bitmap::{Bitmap, TEXTURE_LIMIT},
    windows::{
        io,
        tray::{self, Event},
        window::{self as native, Monitor, Rect},
    },
};
#[cfg(windows)]
use gpui::Bounds;
use gpui::{
    px, size, AnyWindowHandle, App, Application, AsyncApp, Image, ImageFormat, RenderImage,
    TitlebarOptions, WindowBounds, WindowKind, WindowOptions,
};
#[cfg(windows)]
use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    io::{Read, Write},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::{Poll, Waker},
    time::Duration,
};
#[cfg(unix)]
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{atomic::AtomicBool, Arc},
};

#[cfg(windows)]
pub fn run() {
    native::enable_dpi();
    crate::i18n::set(crate::i18n::Language::System);
    crate::preferences::refresh_language();
    if crate::windows::setup::handle() {
        return;
    }
    let mode = std::env::args_os().nth(1);
    if mode.as_deref() == Some(std::ffi::OsStr::new("--session")) {
        run_session();
    } else if let Err(message) = resident::resident() {
        if mode.as_deref() == Some(std::ffi::OsStr::new("--after-install")) {
            // Let setup report the error and roll back without waiting for
            // a modal window in an instance that could not create the tray.
            std::process::exit(1);
        }
        native::error(0, &message);
    }
}

#[cfg(windows)]
fn acknowledge(accepted: bool) {
    signal(if accepted { b"+" } else { b"-" });
}

#[cfg(windows)]
fn signal(bytes: &[u8]) {
    let mut reply = std::io::stdout().lock();
    let _ = reply.write_all(bytes);
    let _ = reply.flush();
}

#[cfg(windows)]
fn receive(pipe: &mut impl Read) -> Option<Event> {
    let mut byte = [0];
    match pipe.read_exact(&mut byte) {
        Ok(()) if byte[0] == b'R' => Some(Event::Region),
        Ok(()) if byte[0] == b'F' => Some(Event::Full),
        Ok(()) if byte[0] == b'V' => Some(Event::Video),
        Ok(()) if byte[0] == b'P' => Some(Event::Preferences),
        Ok(()) if byte[0] == b'S' => Some(Event::Stop),
        Ok(()) if byte[0] == b'Q' => Some(Event::Quit),
        _ => None,
    }
}

/// Only one request is outstanding at a time. Wake GPUI on demand.
#[cfg(windows)]
#[derive(Default)]
struct Inbox {
    pending: Option<Event>,
    waker: Option<Waker>,
}

#[cfg(windows)]
impl Inbox {
    fn listen() -> Arc<Mutex<Self>> {
        let inbox = Arc::new(Mutex::new(Self::default()));
        let target = inbox.clone();
        std::thread::spawn(move || {
            let mut pipe = std::io::stdin().lock();
            loop {
                let event = receive(&mut pipe);
                let wake = {
                    let mut state = target.lock().unwrap();
                    state.pending = Some(event.unwrap_or(Event::Quit));
                    state.waker.take()
                };
                if let Some(waker) = wake {
                    waker.wake();
                }
                if event.is_none() {
                    break;
                }
            }
        });
        inbox
    }

    async fn next(inbox: &Mutex<Self>) -> Event {
        poll_fn(|cx| {
            let mut state = inbox.lock().unwrap();
            if let Some(event) = state.pending.take() {
                Poll::Ready(event)
            } else {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

#[cfg(windows)]
fn run_session() {
    let Some(first) = receive(&mut std::io::stdin().lock()) else {
        return;
    };
    acknowledge(true);
    if matches!(first, Event::Quit | Event::Stop) {
        return;
    }
    // Freeze first. Slow GPU initialization must not change what was captured.
    let first = match Request::prepare(first, io::capture) {
        Ok(prepared) => prepared,
        Err(error) => {
            native::error(0, &error);
            return;
        }
    };
    let inbox = Inbox::listen();
    Application::new().run(move |cx| {
        let session = Rc::new(Session::default());
        cx.spawn(async move |cx| {
            if let Err(e) = first.show(&session, cx) {
                native::error(0, &e);
                let _ = cx.update(|cx| cx.quit());
                return;
            }
            loop {
                let event = Inbox::next(&inbox).await;
                while session.busy.get() {
                    gpui::Timer::after(Duration::from_millis(100)).await;
                }
                if let Some(stop) = session.recording.borrow().as_ref() {
                    if matches!(event, Event::Quit | Event::Stop) {
                        stop.store(true, Ordering::Release);
                    }
                    if event == Event::Quit {
                        // Only acknowledge Exit after the encoder has closed the file.
                        session.quit_after_stop.set(true);
                        return;
                    }
                    acknowledge(event == Event::Stop);
                    continue;
                }
                // A late Stop must never discard an edit or initiate a fresh capture.
                if event == Event::Stop {
                    acknowledge(true);
                    continue;
                }
                let Some(current) = session.current.get() else {
                    return;
                };
                if !native::ours(current.hwnd) {
                    return;
                }
                if session.dirty.get() && !native::discard(current.hwnd) {
                    native::reveal(current.hwnd);
                    acknowledge(false);
                    continue;
                }
                acknowledge(true);
                if event == Event::Quit {
                    close(current.handle, cx);
                    return;
                }
                native::hide(current.hwnd);
                // Discard any language preview in a settings window that
                // is being replaced without Save.
                crate::preferences::refresh_language();
                if let Err(error) = Request::prepare(event, io::capture)
                    .and_then(|request| request.show(&session, cx))
                {
                    native::reveal(current.hwnd);
                    native::error(current.hwnd, &error);
                }
            }
        })
        .detach();
    });
}

type Desktop = (i32, i32, Bitmap);

#[cfg(windows)]
fn reachable(r: Rect, monitor: Monitor) -> bool {
    // GetWindowRect includes the transparent resizing borders around a snapped window.
    let rim = (monitor.dpi as i32 * 12 + 48) / 96;
    let work = monitor.work;
    r.left >= work.left - rim
        && r.top >= work.top - rim
        && r.right <= work.right + rim
        && r.bottom <= work.bottom + rim
}

#[cfg(windows)]
enum Request {
    Capture(Event, Desktop),
    Preferences,
}

#[cfg(windows)]
impl Request {
    fn prepare(
        event: Event,
        capture: impl FnOnce() -> Result<Desktop, String>,
    ) -> Result<Self, String> {
        match event {
            Event::Region | Event::Full | Event::Video => {
                capture().map(|d| Self::Capture(event, d))
            }
            Event::Preferences => Ok(Self::Preferences),
            Event::CheckUpdates | Event::Stop | Event::Quit => Err(tr!(
                "Команда не открывает окно.",
                "This command does not open a window."
            )
            .into()),
        }
    }

    fn show(self, session: &Rc<Session>, cx: &mut AsyncApp) -> Result<(), String> {
        match self {
            Self::Capture(event, desktop) => session.open(event, desktop, cx),
            Self::Preferences => session.open_recording_panel(None, cx),
        }
    }
}

#[derive(Clone, Copy)]
struct Surface {
    handle: AnyWindowHandle,
    #[cfg(windows)]
    hwnd: isize,
}

#[derive(Default)]
struct Session {
    current: Cell<Option<Surface>>,
    dirty: Cell<bool>,
    busy: Cell<bool>,
    sequence: Cell<u32>,
    recording: RefCell<Option<Arc<AtomicBool>>>,
    #[cfg(windows)]
    quit_after_stop: Cell<bool>,
}

fn close(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    let _ = handle.update(cx, |_, window, _| window.remove_window());
}

fn texture(bitmap: &Bitmap, cx: &App) -> Result<Arc<RenderImage>, String> {
    Image::from_bytes(ImageFormat::Bmp, bitmap.display_bytes()?)
        .to_image_data(cx.svg_renderer())
        .map_err(|e| {
            trf!(
                "Не удалось подготовить предпросмотр. {e}",
                "Could not prepare the preview. {e}"
            )
        })
}

impl Session {
    #[cfg(windows)]
    fn hwnd(&self) -> isize {
        self.current.get().map_or(0, |surface| surface.hwnd)
    }

    /// The new view must exist before releasing the previous one. On Windows,
    /// GPUI ends its event loop when the last window has been destroyed.
    #[cfg(windows)]
    fn open(
        self: &Rc<Self>,
        event: Event,
        desktop: Desktop,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        let (x, y, image) = desktop;
        let monitor = Monitor::at_pointer();
        let overlay = matches!(event, Event::Region | Event::Video);
        let editing =
            !overlay && crate::preferences::Preferences::load_or_default().edit_immediately;
        let target = if overlay {
            if image.width.max(image.height) > TEXTURE_LIMIT {
                return Err(tr!("Размер рабочего стола превышает предел DirectX для выделения. Используйте Ctrl+Print Screen.", "This desktop is too large for the DirectX selection overlay. Use Ctrl+Print Screen.").into());
            }
            Rect {
                left: x,
                top: y,
                right: x + image.width as i32,
                bottom: y + image.height as i32,
            }
        } else {
            monitor.centered(editing)
        };
        let number = self.sequence.get().wrapping_add(1);
        self.sequence.set(number);
        let title = trf!("Snimzo · {number}", "Snimzo · {number}");
        let session = self.clone();
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                appears_transparent: !overlay,
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(0.), px(0.)),
                size(px(566.), px(356.)),
            ))),
            window_min_size: (!overlay).then(|| size(px(376.), px(300.))),
            show: false,
            focus: false,
            is_movable: !overlay,
            is_resizable: !overlay,
            is_minimizable: !overlay,
            kind: if overlay {
                WindowKind::PopUp
            } else {
                WindowKind::Normal
            },
            ..Default::default()
        };
        let handle = cx
            .update(|cx| -> Result<AnyWindowHandle, String> {
                if overlay {
                    selection::open(
                        session,
                        options,
                        image,
                        target,
                        monitor,
                        event == Event::Video,
                        cx,
                    )
                } else {
                    editor::open(session, options, image, editing, cx)
                }
            })
            .map_err(|e| e.to_string())??;
        let Some(hwnd) = native::by_title(&title) else {
            close(handle, cx);
            return Err(tr!(
                "Не удалось найти созданное окно GPUI.",
                "Could not locate the new GPUI window."
            )
            .into());
        };
        if let Err(error) = native::place(hwnd, target, overlay) {
            close(handle, cx);
            return Err(error);
        }
        let previous = self.current.replace(Some(Surface { handle, hwnd }));
        self.dirty.set(false);
        let _ = handle.update(cx, |_, w, _| {
            w.set_window_title(if overlay {
                tr!("Snimzo · Выделение", "Snimzo · Select area")
            } else if editing {
                tr!("Snimzo · Разметка", "Snimzo · Annotate")
            } else {
                tr!("Snimzo", "Snimzo")
            });
            w.refresh();
        });
        #[cfg(not(test))]
        native::reveal(hwnd);
        if let Some(old) = previous {
            close(old.handle, cx);
        }
        Ok(())
    }
}

#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_commands_initiate_capture() {
        let mut input: &[u8] = b"RFVPSQ?";
        assert_eq!(receive(&mut input), Some(Event::Region));
        assert_eq!(receive(&mut input), Some(Event::Full));
        assert_eq!(receive(&mut input), Some(Event::Video));
        assert_eq!(receive(&mut input), Some(Event::Preferences));
        assert_eq!(receive(&mut input), Some(Event::Stop));
        assert_eq!(receive(&mut input), Some(Event::Quit));
        assert_eq!(receive(&mut input), None);
        assert_eq!(receive(&mut input), None);
        for event in [Event::Preferences, Event::Stop, Event::Quit] {
            let prepared = Request::prepare(event, || panic!("unexpected screen capture"));
            assert_eq!(prepared.is_ok(), event == Event::Preferences);
        }
    }
}
