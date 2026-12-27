#[cfg(windows)]
use super::native;
use super::{
    editor::{shortcut_modifier, UI_FONT},
    texture, Event, Monitor, Session,
};
use crate::{
    bitmap::{Bitmap, Region},
    document::Frame,
    ink::Point,
    platform::{
        snap::{Target as SnapTarget, Windows},
        window::Rect,
    },
};
use gpui::{
    div, img, prelude::*, px, rgb, rgba, AnyWindowHandle, App, CursorStyle, Div, FocusHandle,
    FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, RenderImage, ScrollWheelEvent, Window, WindowOptions,
};
use std::{rc::Rc, sync::Arc};

pub(super) fn open(
    session: Rc<Session>,
    options: WindowOptions,
    desktop: Bitmap,
    bounds: Rect,
    monitor: Monitor,
    video: bool,
    cx: &mut App,
) -> Result<AnyWindowHandle, String> {
    // The test implementation returns Windows::default() without compiling
    // the native enumeration, even in a hidden GPUI integration test.
    let windows = if crate::preferences::Preferences::load_or_default().snap {
        Windows::snapshot()
    } else {
        Windows::default()
    };
    let mut hover = Hover::default();
    if let Some((x, y)) = windows.pointer {
        if x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom {
            hover.update(
                &windows,
                bounds,
                Point::new(x - bounds.left, y - bounds.top),
                video,
            );
        }
    }
    let image = texture(&desktop, cx)?;
    cx.open_window(options, move |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus);
        cx.new(|_| Selection {
            session,
            desktop,
            image,
            focus,
            bounds,
            monitor,
            video,
            windows,
            hover,
            drag: None,
            pending: false,
            error: None,
        })
    })
    .map(Into::into)
    .map_err(|e| e.to_string())
}

pub(super) struct Selection {
    session: Rc<Session>,
    desktop: Bitmap,
    image: Arc<RenderImage>,
    focus: FocusHandle,
    bounds: Rect,
    monitor: Monitor,
    video: bool,
    windows: Windows,
    hover: Hover,
    drag: Option<Gesture>,
    pending: bool,
    error: Option<String>,
}

const MIN_VIDEO: u32 = 16;

/// Snap rectangles use half-open absolute screen coordinates. Region uses
/// offsets into the captured bitmap. In particular there is no extra +1 here.
fn relative(rect: Rect, bounds: Rect) -> Option<Region> {
    let left = rect.left.max(bounds.left);
    let top = rect.top.max(bounds.top);
    let right = rect.right.min(bounds.right);
    let bottom = rect.bottom.min(bounds.bottom);
    (left < right && top < bottom).then(|| Region {
        x: left.abs_diff(bounds.left),
        y: top.abs_diff(bounds.top),
        width: right.abs_diff(left),
        height: bottom.abs_diff(top),
    })
}

fn video_rect(area: Region, desktop: Rect) -> Result<Rect, String> {
    if area.width < MIN_VIDEO || area.height < MIN_VIDEO {
        return Err(tr!(
            "Для записи выделите область не меньше 16 × 16 px.",
            "Select an area of at least 16 × 16 px to record."
        )
        .into());
    }
    let left = i64::from(desktop.left) + i64::from(area.x);
    let top = i64::from(desktop.top) + i64::from(area.y);
    let right = left + i64::from(area.width);
    let bottom = top + i64::from(area.height);
    if right > i64::from(desktop.right) || bottom > i64::from(desktop.bottom) {
        return Err(tr!(
            "Область записи выходит за границы рабочего стола.",
            "The recording area extends beyond the desktop."
        )
        .into());
    }
    Ok(Rect {
        left: left as i32,
        top: top as i32,
        right: right as i32,
        bottom: bottom as i32,
    })
}

#[derive(Default)]
struct Hover {
    pointer: Option<Point>,
    choices: Vec<Rect>,
    index: usize,
    wheel: f32,
}

impl Hover {
    fn update(&mut self, windows: &Windows, bounds: Rect, pointer: Point, video: bool) {
        if self.pointer == Some(pointer) {
            return;
        }
        self.pointer = Some(pointer);
        let mut choices = windows.candidates(bounds.left + pointer.x, bounds.top + pointer.y);
        if video {
            choices.retain(|r| r.width() >= MIN_VIDEO as i32 && r.height() >= MIN_VIDEO as i32);
        }
        self.replace(choices);
    }

    fn replace(&mut self, choices: Vec<Rect>) {
        if self.choices == choices {
            return;
        }
        // Keep a manually chosen parent when crossing into a sibling control.
        // Otherwise default to the most specific surface at the new point.
        let selected = self.choices.get(self.index).filter(|_| self.index != 0);
        self.index = selected
            .and_then(|current| choices.iter().position(|choice| choice == current))
            .unwrap_or(0);
        self.choices = choices;
        self.wheel = 0.;
    }

    fn selected(&self, bounds: Rect) -> Option<Region> {
        relative(*self.choices.get(self.index)?, bounds)
    }

    fn cycle(&mut self, backwards: bool) {
        let count = self.choices.len();
        if count > 1 {
            let step = if backwards { count - 1 } else { 1 };
            self.index = (self.index + step) % count;
        }
        self.wheel = 0.;
    }

    fn scroll(&mut self, pixels: f32) -> bool {
        // A wheel notch can amount to several lines. A precision touchpad,
        // conversely, delivers many small events for the same gesture.
        if !pixels.is_finite() || pixels == 0. {
            return false;
        }
        if self.wheel.signum() != pixels.signum() {
            self.wheel = 0.;
        }
        self.wheel += pixels;
        if self.wheel.abs() < 16. {
            return false;
        }
        self.cycle(pixels > 0.);
        true
    }
}

#[derive(Clone, Copy)]
struct Gesture {
    start: Point,
    end: Point,
    manual: bool,
}

impl Gesture {
    fn begin(start: Point) -> Self {
        Self {
            start,
            end: start,
            manual: false,
        }
    }

    fn update(&mut self, end: Point) {
        // Tolerate two physical pixels of click jitter. Once a drag starts,
        // returning to the origin must not accidentally capture a window.
        self.manual |= self.start.x.abs_diff(end.x) > 2 || self.start.y.abs_diff(end.y) > 2;
        self.end = end;
    }

    fn area(self, snapped: Option<Region>, width: u32, height: u32) -> Option<Region> {
        if !self.manual {
            return snapped;
        }
        if self.start == self.end {
            return None;
        }
        Region::between(self.start, self.end, width, height)
    }
}

fn frame(window: &Window) -> Frame {
    let size = window.viewport_size();
    Frame {
        x: 0.,
        y: 0.,
        w: f32::from(size.width).max(1.),
        h: f32::from(size.height).max(1.),
    }
}

impl Selection {
    fn pixel(&self, p: gpui::Point<Pixels>, window: &Window) -> Point {
        let view = frame(window);
        // GPUI divides physical mouse coordinates by DPI before delivery.
        // Round back to the original pixel instead of losing one to float noise.
        let x = (f32::from(p.x) * self.desktop.width as f32 / view.w).round() as i32;
        let y = (f32::from(p.y) * self.desktop.height as f32 / view.h).round() as i32;
        Point::new(
            x.clamp(0, self.desktop.width as i32 - 1),
            y.clamp(0, self.desktop.height as i32 - 1),
        )
    }

    fn area(&self) -> Option<Region> {
        let snapped = self.hover.selected(self.bounds);
        match self.drag {
            Some(gesture) => gesture.area(snapped, self.desktop.width, self.desktop.height),
            None => snapped,
        }
    }

    fn retry(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(gesture) = self.drag.take() {
            self.hover
                .update(&self.windows, self.bounds, gesture.end, self.video);
        }
        self.pending = false;
        self.error = Some(error);
        cx.notify();
    }

    fn finish(&mut self, area: Region, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        enum Target {
            Shot(Bitmap),
            Video(Rect),
        }
        let target = if self.video {
            video_rect(area, self.bounds).map(Target::Video)
        } else {
            self.desktop.crop(area).map(Target::Shot)
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => return self.retry(error, cx),
        };
        self.pending = true;
        self.session.busy.set(true);
        let session = self.session.clone();
        cx.spawn(async move |weak, cx| {
            #[cfg(windows)]
            let hwnd = session.hwnd();
            #[cfg(windows)]
            native::hide(hwnd);
            // Session replaces the overlay only once the next window is ready.
            let result = match target {
                Target::Shot(shot) => session.open(Event::Full, (0, 0, shot), cx),
                Target::Video(rect) => session.open_recording_panel(Some(rect), cx),
            };
            session.busy.set(false);
            if let Err(error) = result {
                #[cfg(all(windows, not(test)))]
                native::reveal(hwnd);
                let _ = weak.update(cx, |this, cx| this.retry(error, cx));
            }
        })
        .detach();
    }

    pub(super) fn mouse_down(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let p = self.pixel(e.position, window);
        self.error = None;
        self.hover.update(&self.windows, self.bounds, p, self.video);
        self.drag = Some(Gesture::begin(p));
        cx.notify();
    }

    pub(super) fn mouse_move(
        &mut self,
        e: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let p = self.pixel(e.position, window);
        if let Some(drag) = &mut self.drag {
            if e.dragging() {
                drag.update(p);
                cx.notify();
                return;
            }
            self.drag = None;
        } else if self.hover.pointer == Some(p) {
            return;
        }
        self.hover.update(&self.windows, self.bounds, p, self.video);
        cx.notify();
    }

    pub(super) fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let Some(mut gesture) = self.drag else { return };
        let p = self.pixel(event.position, window);
        gesture.update(p);
        self.drag = Some(gesture);
        if let Some(area) = self.area() {
            self.finish(area, cx);
        } else {
            self.drag = None;
            self.hover.update(&self.windows, self.bounds, p, self.video);
            cx.notify();
        }
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.drag.is_some() {
            return;
        }
        let p = self.pixel(event.position, window);
        self.hover.update(&self.windows, self.bounds, p, self.video);
        let delta = event.delta.pixel_delta(px(16.));
        let dy = f32::from(if delta.y == px(0.) { delta.x } else { delta.y });
        if self.hover.scroll(dy) {
            self.error = None;
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let key = &event.keystroke;
        let command = shortcut_modifier(key.modifiers);
        match key.key.as_str() {
            "escape" => window.remove_window(),
            "tab" if self.drag.is_none() && command == Some(false) => {
                if !event.is_held {
                    self.hover.cycle(key.modifiers.shift);
                    self.error = None;
                    cx.notify();
                }
            }
            "a" | "A" | "ф" | "Ф" if command == Some(true) => self.finish(
                Region {
                    x: 0,
                    y: 0,
                    width: self.desktop.width,
                    height: self.desktop.height,
                },
                cx,
            ),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w.max(0.)))
        .h(px(h.max(0.)))
}

fn badge() -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(rgb(0x111d2c))
        .border_1()
        .border_color(rgb(0x334354))
        .text_color(rgb(0xf5f8fc))
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(13.))
        .whitespace_nowrap()
}

fn scaled(area: Region, sx: f32, sy: f32) -> Frame {
    Frame {
        x: area.x as f32 * sx,
        y: area.y as f32 * sy,
        w: area.width as f32 * sx,
        h: area.height as f32 * sy,
    }
}

// Keep the dimensions beside the crosshair, including on monitors to the
// left or above the primary one. Virtual desktop gaps are not usable space.
fn beside(cursor: f32, start: f32, extent: f32, label: f32) -> f32 {
    let end = start + extent - label;
    let offset = if cursor + 18. <= end {
        18.
    } else {
        -14. - label
    };
    (cursor + offset).clamp(start, end.max(start))
}

impl Selection {
    fn accent(&self) -> u32 {
        if self.video {
            0xff8073
        } else {
            0x50e4ce
        }
    }

    fn prompt(&self, screen: Frame, cursor_y: f32, snapped: bool) -> Div {
        let wide = screen.w >= 740.;
        let switch = self.hover.choices.len() > 1;
        let title = if self.video {
            tr!("Запись экрана", "Screen recording")
        } else {
            "Snimzo"
        };
        let accent = rgb(self.accent());
        let mut panel = badge()
            .h(px(42.))
            .max_w(px((screen.w - 8.).max(1.)))
            .overflow_hidden()
            .px(px(if wide { 15. } else { 10. }))
            .gap(px(if wide { 11. } else { 7. }));
        if let Some(error) = &self.error {
            panel = panel
                .whitespace_normal()
                .line_height(px(17.))
                .text_color(rgb(0xffb3a5))
                .child(error.clone());
        } else {
            if self.video {
                panel = panel.child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .rounded_full()
                        .border_1()
                        .border_color(accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.)).rounded_full().bg(accent)),
                );
            } else {
                panel = panel.child(crate::brand::logo(17.));
            }
            if screen.w >= 300. || !switch {
                panel = panel.child(div().font_weight(FontWeight::SEMIBOLD).child(title));
            }
            let hint = match (snapped, wide) {
                (true, true) => tr!(
                    "Щёлкните или выделите область мышью",
                    "Click to select or drag to draw an area"
                ),
                (true, false) => tr!("Клик или выделение", "Click or drag"),
                (false, _) => tr!("Выделите область мышью", "Drag to select an area"),
            };
            if screen.w >= 450. || (!switch && screen.w >= 370.) {
                panel = panel
                    .child(div().w(px(1.)).h(px(17.)).bg(rgb(0x3a4b60)))
                    .child(hint);
            }
            if switch {
                panel = panel.child(div().text_color(accent).child(if wide {
                    tr!("Tab / колесо — варианты", "Tab or scroll to cycle")
                } else {
                    tr!("Tab / колесо", "Tab or scroll")
                }));
            }
            panel = panel.child(div().text_color(rgb(0xc3d0e0)).child(if wide {
                tr!("Esc — отмена", "Esc to cancel")
            } else {
                "Esc"
            }));
        }
        // Move the guide away when the pointer is near the top edge.
        let margin = 24_f32.min((screen.h - 42.).max(0.) * 0.5);
        let y = if cursor_y < screen.y + 110. {
            screen.y + screen.h - margin - 42.
        } else {
            screen.y + margin
        };
        rect(screen.x, y.max(screen.y), screen.w, 42.)
            .flex()
            .justify_center()
            .child(panel)
    }

    fn dimensions(&self, area: Region, screen: Frame, cursor: (f32, f32), manual: bool) -> Div {
        let switch = !manual && self.hover.choices.len() > 1 && screen.w >= 220.;
        let label = if manual || screen.w < 340. {
            None
        } else {
            self.hover
                .choices
                .last()
                .zip(self.hover.choices.get(self.hover.index))
                .map(
                    |(&root, &current)| match self.windows.target(root, current) {
                        SnapTarget::Window => (tr!("Окно", "Window"), 68.),
                        SnapTarget::Content => (tr!("Содержимое", "Content"), 97.),
                        SnapTarget::Control => (tr!("Элемент", "Control"), 72.),
                    },
                )
        };
        // Keep layout independent of the localized string.
        let width = if switch { 211. } else { 136. } + label.map_or(0., |(_, width)| width);
        let left = beside(cursor.0, screen.x, screen.w, width);
        let top = beside(cursor.1, screen.y, screen.h, 32.);
        let mut panel = badge()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(32.))
            .gap(px(10.))
            .when_some(label, |b, (name, _)| {
                b.child(
                    div()
                        .text_color(rgb(self.accent()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
            })
            .child(format!("{} × {} px", area.width, area.height));
        if switch {
            panel = panel
                .child(div().w(px(1.)).h(px(15.)).bg(rgb(0x3a4b60)))
                .child(div().text_color(rgb(self.accent())).child(trf!(
                    "{} из {}",
                    "{} of {}",
                    self.hover.index + 1,
                    self.hover.choices.len()
                )));
        }
        panel
    }
}

impl Render for Selection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = frame(window);
        let sx = view.w / self.desktop.width as f32;
        let sy = view.h / self.desktop.height as f32;
        let shade = rgba(0x06112683);
        let pointer = self.drag.map(|g| g.end).or(self.hover.pointer);
        let monitor = pointer
            .and_then(|p| {
                self.windows
                    .monitor_at(self.bounds.left + p.x, self.bounds.top + p.y)
            })
            .unwrap_or(self.monitor.work);
        let screen = relative(monitor, self.bounds)
            .map(|r| scaled(r, sx, sy))
            .unwrap_or(view);
        let cursor = pointer.map_or((screen.x + screen.w / 2., screen.y + screen.h / 2.), |p| {
            (p.x as f32 * sx, p.y as f32 * sy)
        });
        let area = self.area();
        let manual = self.drag.is_some_and(|gesture| gesture.manual);
        let mut root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x0b121e))
            .font_family(UI_FONT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::Crosshair)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, w, _| {
                    if !this.pending {
                        w.remove_window();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(
                img(self.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );

        if let Some(area) = area {
            let Frame { x, y, w, h } = scaled(area, sx, sy);
            let right = x + w;
            let bottom = y + h;
            let accent = rgb(self.accent());
            for (bx, by, bw, bh) in [
                (0., 0., view.w, y),
                (0., bottom, view.w, view.h - bottom),
                (0., y, x, h),
                (right, y, view.w - right, h),
            ] {
                root = root.child(rect(bx, by, bw, bh).bg(shade));
            }
            if manual {
                root = root.child(
                    rect(x - 1., y - 1., w + 2., h + 2.)
                        .border_1()
                        .border_color(accent),
                );
                for (a, b) in [(x, y), (right, y), (x, bottom), (right, bottom)] {
                    root = root.child(
                        rect(a - 3., b - 3., 6., 6.)
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(rgb(0x111d2c))
                            .rounded(px(1.5)),
                    );
                }
            } else {
                // Inset the snap border so a maximized frame still has a visible edge.
                root = root.child(rect(x, y, w, h).border_2().border_color(accent));
            }
            root = root.child(self.dimensions(area, screen, cursor, manual));
        } else {
            root = root.child(div().absolute().size_full().bg(shade));
        }
        if !manual {
            root = root.child(self.prompt(screen, cursor.1, area.is_some()));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn a_click_uses_the_active_level_and_tolerates_small_pointer_jitter() {
        let desktop = rect(-800, -220, 800, 680);
        let frame = rect(-700, -200, -100, 550);
        let body = rect(-695, -170, -105, 545);
        let control = rect(-600, -70, -550, -40);
        let mut hover = Hover::default();
        hover.replace(vec![control, body, frame]);
        let mut click = Gesture::begin(Point::new(220, 170));
        click.update(Point::new(222, 169));
        let choose = |hover: &Hover| click.area(hover.selected(desktop), 1600, 900);
        assert_eq!(
            choose(&hover),
            Some(Region {
                x: 200,
                y: 150,
                width: 50,
                height: 30
            })
        );
        hover.cycle(false);
        assert_eq!(choose(&hover), relative(body, desktop));
        hover.cycle(true);
        hover.cycle(true);
        assert_eq!(choose(&hover), relative(frame, desktop));
        hover.replace(vec![body, frame]);
        assert_eq!(choose(&hover), relative(frame, desktop));
        hover.replace(vec![]);
        hover.cycle(true);
        assert_eq!(choose(&hover), None);
    }

    #[test]
    fn wheel_cycles_once_per_notch_and_preserves_a_small_touchpad_delta() {
        let mut hover = Hover::default();
        hover.replace(vec![
            rect(1, 2, 20, 20),
            rect(0, 0, 30, 30),
            rect(0, 0, 40, 40),
        ]);
        assert!(hover.scroll(-48.));
        assert_eq!(hover.index, 1);
        assert!(!hover.scroll(7.));
        assert!(!hover.scroll(6.));
        assert!(hover.scroll(3.));
        assert_eq!(hover.index, 0);
        assert!(!hover.scroll(-15.));
        assert!(hover.scroll(16.));
        assert_eq!(hover.index, 2);
    }

    #[test]
    fn drag_overrides_snapping_even_if_it_returns_to_the_press_point() {
        let window = Some(Region {
            x: 0,
            y: 0,
            width: 900,
            height: 600,
        });
        let origin = Point::new(675, 490);
        let mut drag = Gesture::begin(origin);
        drag.update(Point::new(75, 90));
        assert_eq!(
            drag.area(window, 900, 600),
            Some(Region {
                x: 75,
                y: 90,
                width: 601,
                height: 401,
            })
        );
        drag.update(Point::new(674, 490));
        assert_eq!(drag.area(window, 900, 600).unwrap().width, 2);
        drag.update(origin);
        assert_eq!(drag.area(window, 900, 600), None);
    }

    #[test]
    fn video_rect_roundtrips_negative_origins_and_exclusive_edges() {
        let desktop = rect(-1920, -1080, 2560, 1440);
        for expected in [
            desktop,
            rect(-1920, -1080, -1904, -1064),
            rect(-100, -500, 300, 100),
            rect(2240, 1010, 2560, 1440),
        ] {
            let local = relative(expected, desktop).unwrap();
            assert_eq!(video_rect(local, desktop).unwrap(), expected);
        }
        let clipped = relative(rect(-2200, -1200, -1890, -1000), desktop).unwrap();
        assert_eq!(
            video_rect(clipped, desktop).unwrap(),
            rect(-1920, -1080, -1890, -1000)
        );
        assert!(relative(rect(2560, 0, 3000, 500), desktop).is_none());
        assert!(video_rect(
            Region {
                width: 15,
                ..clipped
            },
            desktop
        )
        .is_err());
        assert!(video_rect(
            Region {
                height: 15,
                ..clipped
            },
            desktop
        )
        .is_err());
        assert!(video_rect(
            Region {
                x: u32::MAX,
                ..clipped
            },
            desktop
        )
        .is_err());
    }

    #[test]
    fn labels_stay_on_the_monitor_containing_the_pointer() {
        let (start, width, chip) = (1472.5, 960., 211.);
        for x in [start, start + 35., start + 735., start + width - 1.] {
            let left = beside(x, start, width, chip);
            assert!(left >= start && left + chip <= start + width);
            assert!(x < left || x >= left + chip);
        }
    }
}
