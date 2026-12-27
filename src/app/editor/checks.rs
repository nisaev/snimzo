//! Optional nonvisual integration check inside the app's own GPUI event loop.
//! The windows stay hidden. No OS input, screen or clipboard APIs are used.
use super::*;
use crate::{app::Event, bitmap::Region};
use gpui::{point, Application, AsyncApp, EntityInputHandler, Keystroke};
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

thread_local! {
    static ERRORS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static PANELS: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn check_strip(
    items: Vec<gpui::Bounds<Pixels>>,
    top: f32,
    height: f32,
    window: &Window,
) {
    let width = f32::from(window.viewport_size().width);
    if width < 375. {
        return;
    }
    PANELS.with(|n| n.set(n.get() + 1));
    let mut end = MARGIN;
    for item in items {
        let x = f32::from(item.origin.x);
        let y = f32::from(item.origin.y);
        let right = x + f32::from(item.size.width);
        let bottom = y + f32::from(item.size.height);
        if x < end - 1. || right > width - MARGIN + 1. || y < top - 1. || bottom > top + height + 1.
        {
            ERRORS.with(|errors|errors.borrow_mut().push(format!(
                "overlap or overflow: {width} px panel at y={top}, item {item:?}, previous right edge {end}")));
        }
        end = right;
    }
}

fn check_sizes(surface: crate::app::Surface, cx: &mut AsyncApp) -> Result<(), String> {
    let dpi = surface
        .handle
        .update(cx, |_, w, _| w.scale_factor())
        .map_err(|e| e.to_string())?;
    for language in [
        crate::i18n::Language::English,
        crate::i18n::Language::Russian,
    ] {
        crate::i18n::set(language);
        for width in [
            376, 401, 430, 440, 448, 480, 488, 530, 542, 566, 594, 595, 600, 620, 630, 650, 670,
            700, 721, 760, 790, 825, 840, 891, 900, 930, 950, 970, 1000, 1090, 1320,
        ] {
            let target = native::Rect {
                left: 20,
                top: 20,
                right: 20 + ((width + 16) as f32 * dpi).round() as i32,
                bottom: 20 + (515. * dpi).round() as i32,
            };
            native::place(surface.hwnd, target, false)?;
            PANELS.with(|n| n.set(0));
            draw(surface.handle, cx)?;
            native::check_chrome(surface.hwnd)?;
            if PANELS.with(Cell::get) < 2 {
                return Err(format!("Missing header or toolbar checks at {width} px"));
            }
        }
    }
    let errors = ERRORS.with(|errors| errors.take());
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(())
}

fn draw(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<(), String> {
    handle
        .update(cx, |_, w, cx| w.draw(cx).clear())
        .map_err(|e| e.to_string())
}

fn key(handle: AnyWindowHandle, cx: &mut AsyncApp, name: &str) -> Result<(), String> {
    let keystroke = Keystroke::parse(name).map_err(|e| e.to_string())?;
    let handled = handle
        .update(cx, |_, w, cx| w.dispatch_keystroke(keystroke, cx))
        .map_err(|e| e.to_string())?;
    if !handled {
        return Err(format!("unhandled shortcut {name}"));
    }
    draw(handle, cx)
}

// GPUI 0.2.2 dispatch_event returns a private type. Pass mouse events
// directly to the same handlers as the real views, redrawing between them.
fn drag(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    from: (f32, f32),
    to: (f32, f32),
) -> Result<(), String> {
    let end = point(px(to.0), px(to.1));
    let down = MouseDownEvent {
        position: point(px(from.0), px(from.1)),
        click_count: 1,
        ..Default::default()
    };
    let movement = MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    };
    let up = MouseUpEvent {
        position: end,
        click_count: 1,
        ..Default::default()
    };
    draw(handle, cx)?;
    if let Some(editor) = handle.downcast::<Editor>() {
        editor
            .update(cx, |e, w, cx| {
                e.pointer_down(&down, w, cx);
                e.pointer_move(&movement, w, cx);
            })
            .map_err(|e| e.to_string())?;
        draw(handle, cx)?;
        editor
            .update(cx, |e, w, cx| e.pointer_up(&up, w, cx))
            .map_err(|e| e.to_string())
    } else {
        let selection = handle
            .downcast::<crate::app::selection::Selection>()
            .ok_or("no selection")?;
        selection
            .update(cx, |s, w, cx| {
                s.mouse_down(&down, w, cx);
                s.mouse_move(&movement, w, cx);
            })
            .map_err(|e| e.to_string())?;
        draw(handle, cx)?;
        selection
            .update(cx, |s, w, cx| s.mouse_up(&up, w, cx))
            .map_err(|e| e.to_string())
    }
}

async fn exercise(cx: &mut AsyncApp) -> Result<(), String> {
    let session = Rc::new(Session::default());
    let desktop = Bitmap::sample(900, 600);
    let expected = desktop.crop(Region {
        x: 75,
        y: 90,
        width: 601,
        height: 401,
    })?;
    session.open(Event::Region, (0, 0, desktop), cx)?;
    let selection = session.current.get().ok_or("selection missing")?;
    let scale = selection
        .handle
        .update(cx, |_, window, _| window.scale_factor())
        .map_err(|e| e.to_string())?;
    drag(
        selection.handle,
        cx,
        (675. / scale, 490. / scale),
        (75. / scale, 90. / scale),
    )?;
    for _ in 0..50 {
        if !session.busy.get() {
            break;
        }
        gpui::Timer::after(Duration::from_millis(10)).await;
    }
    let surface = session.current.get().ok_or("preview missing")?;
    let handle = surface
        .handle
        .downcast::<Editor>()
        .ok_or("selection did not transition to preview")?;
    let preview_ok = handle
        .update(cx, |e, _, _| {
            e.document.image() == &expected
                && e.image.as_ref().and_then(|i| i.as_bytes(0)) == Some(expected.pixels.as_slice())
        })
        .map_err(|e| e.to_string())?;
    if !preview_ok {
        return Err("unexpected crop or GPU bitmap bytes".into());
    }
    check_sizes(surface, cx)?;

    key(surface.handle, cx, "e")?;
    gpui::Timer::after(Duration::from_millis(35)).await;
    check_sizes(surface, cx)?;
    let (editing, frame) = handle
        .update(cx, |e, w, _| (e.editing, e.layout(w).image))
        .map_err(|e| e.to_string())?;
    if !editing {
        return Err("edit shortcut failed".into());
    }
    for (shortcut, tool) in [
        ("1", Tool::Pen),
        ("2", Tool::Arrow),
        ("3", Tool::Rectangle),
        ("4", Tool::Ellipse),
        ("5", Tool::Redact),
        ("l", Tool::Line),
        ("b", Tool::Blur),
        ("p", Tool::Pixelate),
        ("s", Tool::Spotlight),
        ("h", Tool::Highlight),
    ] {
        key(surface.handle, cx, shortcut)?;
        let before = handle
            .update(cx, |e, _, _| e.document.image().clone())
            .map_err(|e| e.to_string())?;
        drag(
            surface.handle,
            cx,
            (frame.x + 0.2 * frame.w, frame.y + 0.3 * frame.h),
            (frame.x + 0.7 * frame.w, frame.y + 0.75 * frame.h),
        )?;
        draw(surface.handle, cx)?;
        let valid = handle
            .update(cx, |e, _, _| {
                let image = e.document.image();
                e.document.tool == tool
                    && image != &before
                    && e.document.draft.is_none()
                    && e.image.as_ref().and_then(|i| i.as_bytes(0)) == Some(&image.pixels[..])
            })
            .map_err(|e| e.to_string())?;
        if !valid {
            return Err(format!("drawing or texture refresh failed: {tool:?}"));
        }
        key(surface.handle, cx, "ctrl-z")?;
        if !handle
            .update(cx, |e, _, _| e.document.image() == &before)
            .map_err(|e| e.to_string())?
        {
            return Err(format!("undo failed: {tool:?}"));
        }
        key(surface.handle, cx, "ctrl-y")?;
        if !handle
            .update(cx, |e, _, _| e.document.image() != &before)
            .map_err(|e| e.to_string())?
        {
            return Err(format!("redo failed: {tool:?}"));
        }
        // Remove the previous mark so the next one has a known background.
        key(surface.handle, cx, "ctrl-z")?;
    }
    // Click near the right edge, enter real Unicode through the input
    // handler and dispatch shortcuts through the GPUI focus tree.
    key(surface.handle, cx, "t")?;
    let end = (frame.x + 0.98 * frame.w, frame.y + 0.45 * frame.h);
    drag(surface.handle, cx, end, end)?;
    let field = handle
        .update(cx, |e, _, _| e.input.as_ref().map(|s| s.field.clone()))
        .map_err(|e| e.to_string())?
        .ok_or("no text input")?;
    let type_text = |cx: &mut AsyncApp, value: &str| {
        surface
            .handle
            .update(cx, |_, window, cx| {
                field.update(cx, |input, cx| {
                    input.replace_text_in_range(None, value, window, cx)
                })
            })
            .map_err(|e| e.to_string())
    };
    type_text(cx, "Поле № 1")?;
    key(surface.handle, cx, "shift-enter")?;
    type_text(cx, "Test 5 + 2")?;
    for (command, value) in [
        (Action::Undo, "Поле № 1\n"),
        (Action::Redo, "Поле № 1\nTest 5 + 2"),
    ] {
        let valid = handle
            .update(cx, |e, w, cx| {
                e.action(command, w, cx);
                e.input.is_some()
                    && e.document.count() == 0
                    && field.read(cx).value() == value
                    && field.read(cx).is_focused(w)
            })
            .map_err(|e| e.to_string())?;
        if !valid {
            return Err("toolbar undid an annotation instead of text".into());
        }
        draw(surface.handle, cx)?;
    }
    check_sizes(surface, cx)?;
    for command in [
        Action::Bold,
        Action::Plate,
        Action::Value(36),
        Action::Color(4),
    ] {
        handle
            .update(cx, |e, w, cx| e.action(command, w, cx))
            .map_err(|e| e.to_string())?;
    }
    key(surface.handle, cx, "enter")?;
    let checked = handle
        .update(cx, |e, _, _| {
            let Some(m) = e.selected() else {
                return false;
            };
            let b = geometry::bounds(m);
            m.tool == Tool::Text
                && m.text == "Поле № 1\nTest 5 + 2"
                && !m.bold
                && m.plate
                && m.width == 36
                && b.right < e.document.image().width as i32
                && e.input.is_none()
                && e.image.as_ref().and_then(|i| i.as_bytes(0))
                    == Some(e.document.image().pixels.as_slice())
        })
        .map_err(|e| e.to_string())?;
    if !checked {
        return Err("wrong label bytes, input, size or placement".into());
    }
    check_sizes(surface, cx)?;
    key(surface.handle, cx, "f2")?;
    key(surface.handle, cx, "ctrl-a")?;
    key(surface.handle, cx, "backspace")?;
    key(surface.handle, cx, "escape")?;
    let restored = handle
        .update(cx, |e, _, _| {
            e.selected()
                .is_some_and(|m| m.text == "Поле № 1\nTest 5 + 2")
        })
        .map_err(|e| e.to_string())?;
    if !restored {
        return Err("cancelled text edit changed document".into());
    }
    key(surface.handle, cx, "n")?;
    for i in 0..5 {
        let p = (
            frame.x + (0.05 + i as f32 * 0.13) * frame.w,
            frame.y + frame.h * 0.2,
        );
        drag(surface.handle, cx, p, p)?;
    }
    check_sizes(surface, cx)?;
    key(surface.handle, cx, "ctrl-z")?;
    if !handle
        .update(cx, |e, _, _| e.document.next_step() == 5)
        .map_err(|e| e.to_string())?
    {
        return Err("undo failed to restore step counter".into());
    }
    key(surface.handle, cx, "ctrl-y")?;
    let correct = handle
        .update(cx, |e, _, _| {
            (1..=5).all(|i| {
                e.document.mark(i).is_some_and(|m| {
                    m.tool == Tool::Step && m.number == i as u32 && m.stamp.is_some()
                })
            })
        })
        .map_err(|e| e.to_string())?;
    if !correct {
        return Err("step number or stamp mismatch".into());
    }
    key(surface.handle, cx, "v")?;
    let a = (frame.x + 0.18 * frame.w, frame.y + frame.h * 0.2);
    let b = (a.0 + 25., a.1 + 27.);
    drag(surface.handle, cx, a, b)?;
    key(surface.handle, cx, "right")?;
    key(surface.handle, cx, "ctrl-d")?;
    key(surface.handle, cx, "delete")?;
    if !handle
        .update(cx, |e, _, _| {
            e.document.count() == 6 && e.document.next_step() == 6
        })
        .map_err(|e| e.to_string())?
    {
        return Err("select, duplicate or delete failed".into());
    }
    key(surface.handle, cx, "c")?;
    drag(
        surface.handle,
        cx,
        (frame.x + 3., frame.y + 4.),
        (frame.x + frame.w * 0.8, frame.y + frame.h * 0.85),
    )?;
    let restored = handle
        .update(cx, |e, w, cx| {
            let Some(original) = e.crop.clone() else {
                return false;
            };
            let Some(&first) = geometry::handles(&original).first() else {
                return false;
            };
            e.gesture = Some(Gesture {
                original: original.clone(),
                current: original.clone(),
                anchor: first,
                handle: Some(0),
            });
            e.move_target(Point::new(first.x + 5, first.y + 6), w, cx);
            if e.crop.as_ref() == Some(&original) {
                return false;
            }
            e.action(Action::Cancel, w, cx);
            e.crop.as_ref() == Some(&original)
        })
        .map_err(|e| e.to_string())?;
    if !restored {
        return Err("cancelling a resize lost the crop".into());
    }
    check_sizes(surface, cx)?;
    key(surface.handle, cx, "enter")?;
    if !handle
        .update(cx, |e, _, _| {
            e.document.image().width < 601 && e.document.image().height < 401
        })
        .map_err(|e| e.to_string())?
    {
        return Err("crop failed".into());
    }
    key(surface.handle, cx, "ctrl-z")?;
    if !handle
        .update(cx, |e, _, _| {
            e.document.image().width == 601 && e.document.image().height == 401
        })
        .map_err(|e| e.to_string())?
    {
        return Err("undo crop failed".into());
    }
    // Test the fallback path without invoking a real dialog or write.
    handle
        .update(cx, |e, w, _| {
            if let Some(texture) = e.image.take() {
                let _ = w.drop_image(texture);
            }
            e.warning = Some("Ошибка предпросмотра".into());
        })
        .map_err(|e| e.to_string())?;
    draw(surface.handle, cx)?;
    handle
        .update(cx, |e, w, cx| e.action(Action::RetryPreview, w, cx))
        .map_err(|e| e.to_string())?;
    if !handle
        .update(cx, |e, _, _| e.image.is_some() && e.warning.is_none())
        .map_err(|e| e.to_string())?
    {
        return Err("preview retry failed".into());
    }
    key(surface.handle, cx, "escape")?;
    if handle
        .update(cx, |e, _, _| e.editing)
        .map_err(|e| e.to_string())?
    {
        return Err("preview did not reopen".into());
    }
    session.open(Event::Full, (0, 0, Bitmap::sample(33, 11)), cx)?;
    let last = session.current.get().ok_or("second capture missing")?;
    let handle = last
        .handle
        .downcast::<Editor>()
        .ok_or("new preview unavailable")?;
    let dimensions = handle
        .update(cx, |e, _, _| {
            (e.document.image().width, e.document.image().height)
        })
        .map_err(|e| e.to_string())?;
    if dimensions != (33, 11) {
        return Err("wrong full image".into());
    }
    // Test a full 4K frame including the Ctrl+A path. The mouse position and
    // desktop origin are independent of this synthesized image.
    let (width, height) = (3840, 2160);
    let source = Bitmap {
        width,
        height,
        pixels: [145, 161, 99, 255].repeat((width * height) as usize),
    };
    let start = std::time::Instant::now();
    session.open(Event::Region, (-960, 0, source), cx)?;
    let overlay = session.current.get().ok_or("4K selection missing")?;
    draw(overlay.handle, cx)?;
    let overlay_time = start.elapsed();
    key(overlay.handle, cx, "ctrl-a")?;
    for _ in 0..100 {
        if !session.busy.get() {
            break;
        }
        gpui::Timer::after(Duration::from_millis(10)).await;
    }
    let result = session.current.get().ok_or("4K preview missing")?;
    draw(result.handle, cx)?;
    let valid = result
        .handle
        .downcast::<Editor>()
        .ok_or("4K selection failed")?
        .update(cx, |e, _, _| {
            let image = e.document.image();
            image.width == width
                && image.height == height
                && e.image.as_ref().and_then(|i| i.as_bytes(0)) == Some(&image.pixels[..])
        })
        .map_err(|e| e.to_string())?;
    if !valid {
        return Err("wrong size or pixels in 4K preview".into());
    }
    eprintln!(
        "4K synthetic overlay: {overlay_time:?}, with crop and preview: {:?}",
        start.elapsed()
    );
    super::super::Request::prepare(Event::Preferences, || {
        panic!("settings captured the screen")
    })?
    .show(&session, cx)?;
    super::super::recording::check_preferences(&session, cx)?;
    session.open(Event::Video, (-500, 0, Bitmap::sample(900, 600)), cx)?;
    let overlay = session.current.get().ok_or("video overlay missing")?;
    let scale = overlay
        .handle
        .update(cx, |_, w, _| w.scale_factor())
        .map_err(|e| e.to_string())?;
    drag(
        overlay.handle,
        cx,
        (70. / scale, 60. / scale),
        (569. / scale, 359. / scale),
    )?;
    for _ in 0..50 {
        if !session.busy.get() {
            break;
        }
        gpui::Timer::after(Duration::from_millis(10)).await;
    }
    super::super::recording::check_panel(&session, cx)?;
    close(session.current.get().ok_or("panel missing")?.handle, cx);
    Ok(())
}

#[test]
#[ignore = "requires an interactive Windows session with DirectX, opens hidden windows only"]
fn hidden_gpui_roundtrip() {
    native::enable_dpi();
    let result = Rc::new(RefCell::new(None));
    let out = result.clone();
    Application::new().run(move |cx| {
        cx.spawn(async move |cx| {
            let check = exercise(cx).await;
            let failed = check.is_err();
            out.replace(Some(check));
            if failed {
                let _ = cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    let outcome = result.take().expect("GPUI exited during transition");
    outcome.unwrap();
}
