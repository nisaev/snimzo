use super::*;

fn shortcut(key: &str, control: bool, shift: bool, editing: bool, crop: bool) -> Option<Action> {
    let n = if shift { 10 } else { 1 };
    let name = key.to_lowercase();
    let key = name.as_str();
    if control {
        return Some(match key {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            "w" | "ц" if !shift => Action::Close,
            "c" | "с" => Action::Copy,
            "s" | "ы" if shift => Action::SaveAs,
            "s" | "ы" => Action::Save,
            "z" | "я" if shift => Action::Redo,
            "z" | "я" => Action::Undo,
            "y" | "н" => Action::Redo,
            "d" | "в" if editing => Action::Duplicate,
            "+" | "=" if editing => Action::In,
            "-" if editing => Action::Out,
            "0" if editing => Action::Fit,
            _ => return None,
        });
    }
    Some(match key {
        "escape" => Action::Cancel,
        "enter" if crop => Action::Accept,
        "enter" => Action::Copy,
        "e" | "у" if !editing => Action::Edit,
        _ if !editing => return None,
        "v" | "м" => Action::Tool(Tool::Select),
        "1" | "f" | "а" => Action::Tool(Tool::Pen),
        "2" | "a" | "ф" => Action::Tool(Tool::Arrow),
        "3" | "r" | "к" => Action::Tool(Tool::Rectangle),
        "4" | "e" | "у" => Action::Tool(Tool::Ellipse),
        "5" | "x" | "ч" => Action::Tool(Tool::Redact),
        "t" | "е" | "6" => Action::Tool(Tool::Text),
        "n" | "т" | "7" => Action::Tool(Tool::Step),
        "l" | "д" => Action::Tool(Tool::Line),
        "h" | "р" => Action::Tool(Tool::Highlight),
        "p" | "з" => Action::Tool(Tool::Pixelate),
        "b" | "и" => Action::Tool(Tool::Blur),
        "s" | "ы" => Action::Tool(Tool::Spotlight),
        "c" | "с" => Action::Tool(Tool::Crop),
        "home" => Action::Order(i32::MAX),
        "end" => Action::Order(i32::MIN),
        "pageup" => Action::Order(1),
        "pagedown" => Action::Order(-1),
        "left" => Action::Nudge(-n, 0),
        "right" => Action::Nudge(n, 0),
        "up" => Action::Nudge(0, -n),
        "down" => Action::Nudge(0, n),
        "delete" | "backspace" => Action::Delete,
        "f2" => Action::EditText,
        "[" | "х" => Action::Adjust(-n),
        "]" | "ъ" => Action::Adjust(n),
        "+" | "=" => Action::In,
        "-" => Action::Out,
        "0" => Action::Fit,
        _ => return None,
    })
}

impl Gesture {
    fn transformed(&self, p: Point, width: u32, height: u32) -> Mark {
        let mut mark = self.original.clone();
        if self.anchor == p {
            return mark;
        }
        let (dx, dy) = (p.x - self.anchor.x, p.y - self.anchor.y);
        if let Some(index) = self.handle {
            // Handle hit areas have a tolerance. Keep the offset from the
            // exact corner so that pressing near a redaction never shrinks it.
            if let Some(&corner) = geometry::handles(&mark).get(index) {
                let offset = |initial: i32, delta: i32, limit: u32| {
                    (initial + delta).clamp(initial.min(0), initial.max(limit as i32 - 1))
                };
                let to = Point::new(offset(corner.x, dx, width), offset(corner.y, dy, height));
                geometry::resize(&mut mark, index, to);
            }
        } else {
            let (dx, dy) = geometry::clamp_move(&mark, dx, dy, width, height);
            geometry::translate(&mut mark, dx, dy);
        }
        mark
    }
}

impl Editor {
    pub(super) fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        // Windows sends character input only for unhandled keys. In a text
        // field even a '5' or '-' must reach the native text input handler.
        if self.session.busy.get() || self.input.is_some() {
            return;
        }
        let key = &event.keystroke;
        let mods = key.modifiers;
        let Some(command) = shortcut_modifier(mods) else {
            return;
        };
        let Some(action) = shortcut(
            &key.key,
            command,
            mods.shift,
            self.editing,
            self.crop.is_some(),
        ) else {
            return;
        };
        if !event.is_held
            || matches!(
                action,
                Action::In
                    | Action::Out
                    | Action::Undo
                    | Action::Redo
                    | Action::Adjust(_)
                    | Action::Nudge(_, _)
            )
        {
            self.action(action, w, cx);
        }
        cx.stop_propagation();
    }

    fn pixel(&self, point: gpui::Point<Pixels>, w: &Window) -> Point {
        let b = self.document.image();
        self.layout(w)
            .image
            .pixel(point.x.into(), point.y.into(), b.width, b.height)
    }

    pub(super) fn pointer_down(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.busy.get() || self.image.is_none() {
            return;
        }
        if !self.editing {
            if e.button == MouseButton::Left && e.click_count == 2 {
                self.action(Action::Edit, w, cx);
            }
            return;
        }
        let (x, y) = (e.position.x.into(), e.position.y.into());
        let pan_with_trackpad = cfg!(any(target_os = "linux", target_os = "macos"))
            && self.zoom > 1.
            && e.button == MouseButton::Left
            && e.modifiers.secondary();
        if e.button == MouseButton::Middle || pan_with_trackpad {
            self.clamp_offset(w);
            self.pan = Some((e.button, x - self.offset.0, y - self.offset.1));
            cx.notify();
            return;
        }
        let frame = self.layout(w).image;
        if !frame.contains(x, y) || self.pan.is_some() {
            return;
        }
        if self.input.is_some() && !self.end_text(true, w, cx) {
            return;
        }
        self.warning = None;
        let p = self.pixel(e.position, w);
        let tolerance = (self.document.image().width as f32 / frame.w * 5.).max(1.);
        let hit = self.document.hit(p, tolerance);
        if e.button == MouseButton::Right {
            if self.crop.is_some() || self.document.draft.is_some() {
                self.action(Action::Cancel, w, cx);
                return;
            }
            self.switch(Tool::Select);
        }
        let tool = self.document.tool;
        match tool {
            Tool::Select | Tool::Crop => {
                let current = self.crop.as_ref().or_else(|| self.selected());
                let handle = current.and_then(|m| {
                    geometry::handles(m).iter().position(|q| {
                        (q.x - p.x).abs() as f32 <= tolerance
                            && (q.y - p.y).abs() as f32 <= tolerance
                    })
                });
                if tool == Tool::Crop {
                    let inside = self.crop_area().is_some_and(|r| {
                        (r.x..r.x + r.width).contains(&(p.x as u32))
                            && (r.y..r.y + r.height).contains(&(p.y as u32))
                    });
                    if inside && e.click_count >= 2 {
                        self.apply_crop(w, cx);
                        cx.notify();
                        return;
                    }
                    if handle.is_none() && !inside {
                        self.crop = None;
                        self.document.start(p);
                    }
                } else if handle.is_none() {
                    self.selection = hit;
                    if let Some(i) = hit {
                        self.document.read_style(i);
                        if e.click_count >= 2 && self.active() == Tool::Text {
                            self.action(Action::EditText, w, cx);
                            return;
                        }
                    }
                }
                if e.button == MouseButton::Left {
                    if let Some(mark) = self.crop.as_ref().or_else(|| self.selected()).cloned() {
                        self.gesture = Some(Gesture {
                            current: mark.clone(),
                            original: mark,
                            anchor: p,
                            handle,
                        });
                    }
                }
            }
            Tool::Step => self.step(p, w, cx),
            Tool::Text => {
                let index =
                    hit.filter(|&i| self.document.mark(i).is_some_and(|m| m.tool == Tool::Text));
                let at = index
                    .map(|i| self.document.mark(i).unwrap().points[0])
                    .unwrap_or(p);
                self.begin_text(at, index, w, cx);
            }
            _ => {
                self.selection = None;
                self.document.start(p);
            }
        }
        cx.notify();
    }

    pub(super) fn move_target(&mut self, p: Point, w: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.gesture.as_mut() else {
            return;
        };
        let image = self.document.image();
        let m = g.transformed(p, image.width, image.height);
        if g.current == m {
            return;
        }
        g.current = m;
        if g.current.tool == Tool::Crop {
            self.crop = Some(g.current.clone());
        } else {
            let draft = self.document.preview(self.selection, &g.current);
            self.paint_bitmap(Some(draft), w, cx);
        }
        cx.notify();
    }

    pub(super) fn pointer_move(
        &mut self,
        e: &MouseMoveEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.busy.get() {
            return;
        }
        if let Some(scrub) = self.scrub.as_ref() {
            if !e.dragging() {
                self.scrub = None;
                return;
            }
            let tool = self.active();
            let step = if tool.label() { 1.0 } else { 2. };
            let delta = ((f32::from(e.position.x) - scrub.start) / step).round() as i32;
            let value = scrub.value.saturating_add_signed(delta);
            if value != self.document.sizes.get(tool) {
                self.action(Action::Value(value), w, cx);
            }
        } else if let Some((button, x0, y0)) = self.pan {
            if e.pressed_button == Some(button) {
                self.offset = (f32::from(e.position.x) - x0, f32::from(e.position.y) - y0);
                self.clamp_offset(w);
            } else {
                self.pan = None;
            }
            cx.notify();
        } else if self.gesture.is_some() {
            if e.dragging() {
                self.move_target(self.pixel(e.position, w), w, cx);
            } else {
                self.action(Action::Cancel, w, cx);
            }
        } else if self.document.draft.is_some() {
            if e.dragging() {
                self.document
                    .extend(self.pixel(e.position, w), e.modifiers.shift);
            } else {
                self.document.draft = None;
            }
            cx.notify();
        }
    }

    pub(super) fn pointer_up(&mut self, e: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.button == MouseButton::Middle || self.pan.is_some_and(|p| p.0 == e.button) {
            self.pan = None;
            cx.notify();
        } else if e.button == MouseButton::Left {
            if self.scrub.take().is_some() {
                cx.stop_propagation();
                return;
            }
            if self.gesture.is_some() {
                self.move_target(self.pixel(e.position, w), w, cx);
                let g = self.gesture.take().unwrap();
                if let Some(index) = self.selection {
                    if self.document.replace(index, g.current, false) {
                        self.update_texture(w, cx);
                    }
                }
            } else if self.document.draft.is_some() {
                self.document
                    .extend(self.pixel(e.position, w), e.modifiers.shift);
                if self.document.tool == Tool::Crop {
                    self.crop = self
                        .document
                        .draft
                        .take()
                        .filter(|d| d.points.len() > 1 && d.points.first() != d.points.last());
                } else if self.document.commit() {
                    self.selection = self.document.count().checked_sub(1);
                    self.update_texture(w, cx);
                }
            } else {
                return;
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn size_wheel(
        &mut self,
        e: &ScrollWheelEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Shift + wheel is reported on the horizontal axis on some devices.
        let distance = e.delta.pixel_delta(px(16.));
        let delta = f32::from(if distance.y == px(0.) {
            distance.x
        } else {
            distance.y
        });
        if delta.is_finite() && delta != 0. && self.active().sized().is_some() {
            let step = if e.modifiers.control || e.modifiers.secondary() {
                10
            } else if self.active().label() {
                2
            } else {
                1
            };
            self.action(Action::Adjust(if delta > 0. { step } else { -step }), w, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn wheel(&mut self, e: &ScrollWheelEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.session.busy.get() || !self.editing {
            return;
        }
        if e.modifiers.shift || e.modifiers.alt {
            self.size_wheel(e, w, cx);
            return;
        }
        let delta = f32::from(e.delta.pixel_delta(px(16.)).y);
        if delta.is_finite() && delta != 0. {
            // Precision scroll events arrive in bursts. Scale proportionally
            // instead of applying a whole wheel notch to each pixel.
            let factor = if cfg!(any(target_os = "linux", target_os = "macos")) && e.delta.precise()
            {
                (delta / 200.).clamp(-0.4, 0.4).exp()
            } else if delta > 0. {
                1.2
            } else {
                1. / 1.2
            };
            self.zoom_at(factor, Some((e.position.x.into(), e.position.y.into())), w);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grips_maintain_press_offset_even_after_cropping() {
        for tool in [Tool::Redact, Tool::Crop, Tool::Rectangle] {
            let mut original = Mark::new(tool, Point::new(30, 30), [0; 3], 10);
            original.points.push(Point::new(10, 10));
            let mut g = Gesture {
                current: original.clone(),
                original,
                anchor: Point::new(13, 12),
                handle: Some(0),
            };
            assert!(g.transformed(g.anchor, 50, 50) == g.original);
            let mark = g.transformed(Point::new(14, 14), 50, 50);
            assert_eq!(geometry::handles(&mark)[0], Point::new(11, 12));
            assert_eq!(geometry::handles(&mark)[2], Point::new(30, 30));
            // Dragging parallel to an already clipped edge must preserve it.
            g.original.points[1].x = -2;
            g.anchor.x = 0;
            let mark = g.transformed(Point::new(0, 9), 50, 50);
            assert_eq!(geometry::handles(&mark)[0], Point::new(-2, 7));
            g.handle = Some(2);
            g.anchor = Point::new(28, 29);
            let mark = g.transformed(Point::new(49, 49), 50, 50);
            assert_eq!(geometry::handles(&mark)[2], Point::new(49, 49));
        }
    }

    #[test]
    fn russian_and_latin_layouts_select_the_same_save_mode_and_tools() {
        for key in ["s", "S", "ы", "Ы"] {
            for editing in [true, false] {
                assert!(shortcut(key, true, false, editing, false) == Some(Action::Save));
                assert!(shortcut(key, true, true, editing, false) == Some(Action::SaveAs));
            }
        }
        assert!(shortcut("Е", false, false, true, false) == Some(Action::Tool(Tool::Text)));
        assert!(shortcut("т", false, false, true, false) == Some(Action::Tool(Tool::Step)));
        assert!(shortcut("enter", false, false, true, true) == Some(Action::Accept));
        assert!(shortcut("enter", false, false, true, false) == Some(Action::Copy));
    }

    #[test]
    fn shortcuts_accept_control_and_only_use_the_platform_key_on_mac() {
        use gpui::Modifiers;
        assert_eq!(shortcut_modifier(Modifiers::none()), Some(false));
        assert_eq!(shortcut_modifier(Modifiers::control()), Some(true));
        assert_eq!(shortcut_modifier(Modifiers::secondary_key()), Some(true));
        assert_eq!(
            shortcut_modifier(Modifiers::command_shift()),
            cfg!(target_os = "macos").then_some(true)
        );
        assert_eq!(
            shortcut_modifier(Modifiers::control() | Modifiers::alt()),
            None
        );
        assert_eq!(
            shortcut_modifier(Modifiers::control() | Modifiers::command()),
            None
        );
    }
}
