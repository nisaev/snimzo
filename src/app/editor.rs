#[cfg(all(test, windows))]
mod checks;
mod input;
mod interaction;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod portable;
mod tools;
mod view;

use super::{close, texture, Session};
#[cfg(windows)]
use super::{native, Monitor};
#[cfg(windows)]
use crate::platform::io;
use crate::{
    bitmap::{Bitmap, Region},
    document::{Document, Frame},
    geometry,
    ink::{Mark, Point, Tool},
    platform::{labels, png},
};
use gpui::{
    prelude::*, px, AnyWindowHandle, App, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollWheelEvent, Window, WindowOptions,
};
use input::{EditEvent, TextInput};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use portable::confirm_close;
use std::{rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Copy,
    Save,
    SaveAs,
    Edit,
    Back,
    Close,
    Minimize,
    Undo,
    Redo,
    Tool(Tool),
    Color(usize),
    Adjust(i32),
    Value(u32),
    Bold,
    Plate,
    Filled,
    Restart,
    Delete,
    Duplicate,
    Order(i32),
    Nudge(i32, i32),
    Accept,
    Cancel,
    EditText,
    In,
    Out,
    Fit,
    RetryPreview,
}

pub(super) fn open(
    session: Rc<Session>,
    options: WindowOptions,
    bitmap: Bitmap,
    editing: bool,
    cx: &mut App,
) -> Result<AnyWindowHandle, String> {
    let image = texture(&bitmap, cx)?;
    cx.open_window(options, move |window, cx| {
        // Windows locates the new HWND by its temporary unique title.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        window.set_window_title(title(editing));
        let focus = cx.focus_handle();
        window.focus(&focus);
        let state = session.clone();
        window.on_window_should_close(cx, move |window, cx| {
            if state.busy.get() {
                return false;
            }
            if !state.dirty.get() {
                return true;
            }
            confirm_close(state.clone(), window, cx);
            false
        });
        cx.new(|_| Editor {
            session,
            focus,
            document: Document::new(bitmap),
            image: Some(image),
            export_status: None,
            editing,
            previous_size: [None, None],
            zoom: 1.,
            offset: (0., 0.),
            pan: None,
            selection: None,
            gesture: None,
            crop: None,
            input: None,
            scrub: None,
            drawing_color: 0,
            warning: None,
        })
    })
    .map(Into::into)
    .map_err(|e| e.to_string())
}

fn title(editing: bool) -> &'static str {
    if editing {
        tr!("Snimzo · Разметка", "Snimzo · Annotate")
    } else {
        "Snimzo"
    }
}

#[cfg(windows)]
fn confirm_close(session: Rc<Session>, _: &mut Window, cx: &mut App) {
    if session.busy.replace(true) {
        return;
    }
    cx.spawn(async move |cx| {
        if let Some(current) = session.current.get() {
            if !session.dirty.get() || native::discard(current.hwnd) {
                close(current.handle, cx);
            }
        }
        session.busy.set(false);
    })
    .detach();
}

struct Editor {
    session: Rc<Session>,
    focus: FocusHandle,
    document: Document,
    // Both exports require a current preview. Never show an old redaction
    // while offering to copy the new, potentially unredacted pixels.
    image: Option<Arc<RenderImage>>,
    export_status: Option<&'static str>,
    editing: bool,
    #[cfg(windows)]
    previous_size: [Option<native::Rect>; 2],
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    previous_size: [Option<gpui::Size<Pixels>>; 2],
    zoom: f32,
    offset: (f32, f32),
    pan: Option<(MouseButton, f32, f32)>,
    warning: Option<String>,
    selection: Option<usize>,
    gesture: Option<Gesture>,
    crop: Option<Mark>,
    input: Option<Writing>,
    scrub: Option<Scrub>,
    drawing_color: usize,
}

struct Writing {
    field: gpui::Entity<TextInput>,
    _subscription: gpui::Subscription,
    anchor: Point,
    replacing: Option<usize>,
    preview: Option<Mark>,
}

struct Gesture {
    original: Mark,
    anchor: Point,
    handle: Option<usize>,
    current: Mark,
}

struct Scrub {
    start: f32,
    value: u32,
    merged: bool,
}

const HEADER: f32 = 40.;
const NARROW: f32 = 595.;
const FOOTER: f32 = 62.;
const MARGIN: f32 = 14.;
pub(super) const UI_FONT: &str = if cfg!(windows) {
    "Segoe UI"
} else {
    ".SystemUIFont"
};

// Keep Ctrl shortcuts available on Mac keyboards too. Other modifiers,
// including Windows/Super and AltGr, belong to the OS or text input.
pub(super) fn shortcut_modifier(mods: gpui::Modifiers) -> Option<bool> {
    if mods.alt || (mods.platform && (!cfg!(target_os = "macos") || mods.control)) {
        return None;
    }
    Some(mods.control || mods.secondary())
}

struct Layout {
    width: f32,
    height: f32,
    dpi: f32,
    area: Frame,
    image: Frame,
}

impl Editor {
    fn layout(&self, window: &Window) -> Layout {
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        let height = f32::from(viewport.height);
        let top = HEADER
            + if !self.editing {
                0.
            } else if width < NARROW {
                117.
            } else {
                83.
            };
        let area = Frame {
            x: MARGIN,
            y: top,
            w: (width - 2. * MARGIN).max(1.),
            h: (height - top - FOOTER).max(1.),
        };
        let bitmap = self.document.image();
        let image = area.fit(bitmap.width, bitmap.height, self.zoom, self.offset);
        Layout {
            width,
            height,
            dpi: window.scale_factor(),
            area,
            image,
        }
    }

    fn set_mode(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing == editing {
            return;
        }
        #[cfg(windows)]
        let hwnd = self.session.hwnd();
        #[cfg(windows)]
        let zoomed = native::maximized(hwnd);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let zoomed = window.is_maximized() || window.is_fullscreen();
        if !zoomed {
            #[cfg(windows)]
            let size = native::outer_rect(hwnd);
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let size = Some(window.viewport_size());
            self.previous_size[self.editing as usize] = size;
        }
        self.editing = editing;
        self.selection = None;
        self.gesture = None;
        self.crop = None;
        self.scrub = None;
        self.document.draft = None;
        self.reset_view();
        window.set_window_title(title(editing));
        if zoomed {
            return;
        }
        let saved = self.previous_size[editing as usize];
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        portable::resize(editing, saved, window, cx);
        // A synchronous WM_SIZE re-enters GPUI, so resize after releasing this view.
        #[cfg(windows)]
        cx.spawn(async move |_, _| {
            if native::ours(hwnd) {
                let monitor = Monitor::for_window(hwnd);
                let target = saved
                    .filter(|r| super::reachable(*r, monitor))
                    .unwrap_or_else(|| monitor.centered(editing));
                if let Err(e) = native::place(hwnd, target, false) {
                    native::error(hwnd, &e);
                }
            }
        })
        .detach();
    }

    fn reset_view(&mut self) {
        self.zoom = 1.;
        self.offset = (0., 0.);
        self.pan = None;
    }

    fn zoom_at(&mut self, factor: f32, anchor: Option<(f32, f32)>, window: &Window) {
        if !self.editing || self.document.draft.is_some() || self.gesture.is_some() {
            return;
        }
        let Layout { area, image, .. } = self.layout(window);
        let center = (area.x + area.w / 2., area.y + area.h / 2.);
        let (x, y) = anchor.unwrap_or(center);
        let new_zoom = (self.zoom * factor).clamp(1., 12.);
        let ratio = new_zoom / self.zoom;
        self.offset = (
            x - (x - image.x - image.w / 2.) * ratio - center.0,
            y - (y - image.y - image.h / 2.) * ratio - center.1,
        );
        self.zoom = new_zoom;
        self.clamp_offset(window);
    }

    fn clamp_offset(&mut self, window: &Window) {
        let Layout { area, image, .. } = self.layout(window);
        self.offset = (
            image.x - area.x + (image.w - area.w) / 2.,
            image.y - area.y + (image.h - area.h) / 2.,
        );
    }

    fn update_texture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paint_bitmap(None, window, cx);
    }

    fn paint_bitmap(
        &mut self,
        preview: Option<Bitmap>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.dirty.set(
            self.document.is_modified()
                || self
                    .input
                    .as_ref()
                    .is_some_and(|s| !s.field.read(cx).value().trim().is_empty()),
        );
        if let Some(old) = self.image.take() {
            let _ = window.drop_image(old);
        }
        let bitmap = preview.as_ref().unwrap_or_else(|| self.document.image());
        match texture(bitmap, cx) {
            Ok(image) => {
                self.image = Some(image);
                self.warning = None;
            }
            Err(error) => self.warning = Some(error),
        }
        cx.notify();
    }

    fn export(&mut self, action: Action, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let Some(current) = session.current.get() else {
            return;
        };
        session.busy.set(true);
        self.export_status = Some(if action == Action::Copy {
            tr!("Копирование…", "Copying…")
        } else {
            tr!("Сохранение…", "Saving…")
        });
        cx.spawn(async move |weak, cx| {
            // A native dialog pumps Windows messages. It must not re-enter an
            // entity borrow. Encoding and filesystem I/O run off the UI thread.
            let result: Result<bool, String> = async {
                let destination = if action == Action::SaveAs {
                    #[cfg(windows)]
                    let path = io::choose_save_path(current.hwnd)?;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    let path = portable::choose_save_path(cx).await?;
                    let Some(path) = path else { return Ok(false) };
                    Some(path)
                } else {
                    None
                };
                let bitmap = weak
                    .read_with(cx, |this, _| this.document.image().clone())
                    .map_err(|error| error.to_string())?;
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if action == Action::Copy {
                    portable::copy(bitmap, cx).await?;
                    return Ok(true);
                }
                cx.background_executor()
                    .spawn(async move {
                        match destination {
                            Some(path) => png::save(&path, &bitmap),
                            None => png::save_default(&bitmap).map(|_| ()),
                        }
                    })
                    .await?;
                Ok(true)
            }
            .await;
            session.busy.set(false);
            if matches!(result, Ok(true)) {
                close(current.handle, cx);
            } else {
                let _ = weak.update(cx, |this, cx| {
                    this.export_status = None;
                    this.warning = result.err();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.busy.get() {
            return;
        }
        if self.image.is_none() && matches!(action, Action::Copy | Action::Save | Action::SaveAs) {
            self.retry_preview(window, cx);
            return;
        }
        if self.gesture.is_some() || self.document.draft.is_some() {
            if let Some(g) = self.gesture.take() {
                if g.original.tool == Tool::Crop {
                    self.crop = Some(g.original);
                }
            }
            self.document.draft = None;
            self.update_texture(window, cx);
            return;
        }
        if self.image.is_some() {
            self.warning = None;
        }
        if let Some(entry) = &self.input {
            if matches!(action, Action::Undo | Action::Redo) {
                entry.field.update(cx, |field, cx| {
                    field.history(action == Action::Redo, cx);
                    field.focus(window);
                });
                cx.notify();
                return;
            }
        }
        if self.input.is_some()
            && !matches!(
                action,
                Action::Color(_)
                    | Action::Adjust(_)
                    | Action::Value(_)
                    | Action::Bold
                    | Action::Plate
                    | Action::Cancel
                    | Action::Minimize
                    | Action::Close
                    | Action::RetryPreview
                    | Action::In
                    | Action::Out
                    | Action::Fit
            )
        {
            if !self.end_text(true, window, cx) {
                return;
            }
        }
        if self.crop.is_some()
            && matches!(
                action,
                Action::Copy | Action::Save | Action::SaveAs | Action::Back | Action::Accept
            )
        {
            self.apply_crop(window, cx);
        }
        if self.image.is_none() && matches!(action, Action::Copy | Action::Save | Action::SaveAs) {
            return;
        }
        match action {
            Action::RetryPreview => self.retry_preview(window, cx),
            #[cfg(windows)]
            Action::Copy => match io::copy(self.session.hwnd(), self.document.image()) {
                Ok(()) => window.remove_window(),
                Err(message) => self.warning = Some(message),
            },
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Action::Copy => self.export(action, cx),
            Action::Save | Action::SaveAs => self.export(action, cx),
            Action::Edit => self.set_mode(true, window, cx),
            Action::Back => self.set_mode(false, window, cx),
            Action::Close if self.session.dirty.get() => {
                confirm_close(self.session.clone(), window, cx)
            }
            Action::Close => window.remove_window(),
            Action::Minimize => window.minimize_window(),
            Action::Tool(tool) => self.switch(tool),
            Action::Undo | Action::Redo => {
                self.selection = None;
                if self.crop.take().is_none() {
                    let old = (self.document.image().width, self.document.image().height);
                    let changed = if action == Action::Undo {
                        self.document.undo()
                    } else {
                        self.document.redo()
                    };
                    if changed {
                        if old != (self.document.image().width, self.document.image().height) {
                            self.reset_view();
                        }
                        self.update_texture(window, cx);
                    }
                }
            }
            Action::In => self.zoom_at(1.25, None, window),
            Action::Out => self.zoom_at(0.8, None, window),
            Action::Fit => self.reset_view(),
            Action::Accept => {}
            Action::Cancel => {
                if self.input.is_some() {
                    self.end_text(false, window, cx);
                } else if self.crop.take().is_none() && self.selection.take().is_none() {
                    if self.editing {
                        self.set_mode(false, window, cx);
                    } else {
                        self.action(Action::Close, window, cx);
                    }
                }
            }
            Action::Restart => {
                self.selection = None;
                self.switch(Tool::Step);
                self.document.restart_steps();
            }
            Action::EditText => {
                if let Some((index, p)) = self.selection.and_then(|i| {
                    self.document
                        .mark(i)
                        .filter(|m| m.tool == Tool::Text)
                        .map(|m| (i, m.points[0]))
                }) {
                    self.begin_text(p, Some(index), window, cx);
                }
            }
            Action::Delete | Action::Duplicate | Action::Order(_) | Action::Nudge(_, _) => {
                if let Err(message) = self.modify_selection(action, window, cx) {
                    self.warning = Some(message);
                }
            }
            Action::Color(_)
            | Action::Adjust(_)
            | Action::Value(_)
            | Action::Bold
            | Action::Plate
            | Action::Filled => {
                self.style(action, window, cx);
            }
        }
        if let Some(writing) = &self.input {
            if !self.session.busy.get() && !writing.field.read(cx).is_focused(window) {
                writing.field.read(cx).focus(window);
            }
        }
        cx.notify();
    }
}
