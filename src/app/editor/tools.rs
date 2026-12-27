use super::*;

impl Editor {
    pub(super) fn selected(&self) -> Option<&Mark> {
        self.selection.and_then(|i| self.document.mark(i))
    }

    pub(super) fn active(&self) -> Tool {
        if self.input.is_some() {
            Tool::Text
        } else {
            self.selected().map_or(self.document.tool, |m| m.tool)
        }
    }

    pub(super) fn switch(&mut self, tool: Tool) {
        let old = self.active();
        if !matches!(old, Tool::Redact | Tool::Highlight) && old.colored() {
            self.drawing_color = self.document.color;
        }
        if old != tool {
            self.document.color = match tool {
                Tool::Redact => 7,
                Tool::Highlight => 2,
                _ => self.drawing_color,
            };
        }
        self.document.tool = tool;
        self.selection = None;
        self.crop = None;
        self.gesture = None;
        self.document.draft = None;
    }

    pub(super) fn retry_preview(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_some() {
            self.refresh_text(w, cx);
        } else {
            self.update_texture(w, cx);
        }
    }

    pub(super) fn begin_text(
        &mut self,
        p: Point,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = index;
        if let Some(i) = index {
            self.document.read_style(i);
        }
        let text = self.selected().map_or_else(String::new, |m| m.text.clone());
        let field = cx.new(|cx| TextInput::new(text, cx));
        let subscription =
            cx.subscribe_in(&field, w, |this, source, event: &EditEvent, window, cx| {
                if this.session.busy.get()
                    || !this.input.as_ref().is_some_and(|s| &s.field == source)
                {
                    return;
                }
                let command = match event {
                    EditEvent::Changed => {
                        this.refresh_text(window, cx);
                        return;
                    }
                    EditEvent::Accept => Action::Accept,
                    EditEvent::Cancel => Action::Cancel,
                    EditEvent::Save => Action::Save,
                    EditEvent::SaveAs => Action::SaveAs,
                    EditEvent::CopyImage => Action::Copy,
                };
                this.action(command, window, cx);
            });
        field.read(cx).focus(w);
        self.input = Some(Writing {
            field,
            _subscription: subscription,
            anchor: p,
            replacing: index,
            preview: None,
        });
        self.refresh_text(w, cx);
    }

    fn label(&self, mark: &mut Mark, anchor: Point) -> Result<(), String> {
        let image = self.document.image();
        let stamp = if mark.tool == Tool::Step {
            if image.width.min(image.height) < 16 {
                return Err(tr!(
                    "Для номера нужен кадр размером хотя бы 16 × 16 px.",
                    "Numbered markers need an image of at least 16 × 16 px."
                )
                .into());
            }
            mark.width = mark.width.min(image.width.min(image.height));
            labels::step(mark.number, mark.width, mark.color)?
        } else {
            labels::text(
                &mark.text,
                mark.width,
                mark.color,
                mark.bold,
                mark.plate,
                image.width,
                image.height,
            )?
        };
        if stamp.width > image.width || stamp.height > image.height {
            return Err(tr!(
                "Подпись не помещается. Уменьшите размер.",
                "The label doesn't fit. Reduce its size."
            )
            .into());
        }
        let offset = if mark.tool == Tool::Step {
            (stamp.width as i32 / 2, stamp.height as i32 / 2)
        } else {
            (0, 0)
        };
        mark.points[0] = Point::new(
            (anchor.x - offset.0).clamp(0, (image.width - stamp.width) as i32),
            (anchor.y - offset.1).clamp(0, (image.height - stamp.height) as i32),
        );
        mark.stamp = Some(Arc::new(stamp));
        Ok(())
    }

    pub(super) fn step(&mut self, p: Point, w: &mut Window, cx: &mut Context<Self>) {
        let mut mark = self.document.new_mark(Tool::Step, p);
        match self.label(&mut mark, p) {
            Ok(()) => {
                self.document.sizes.set(Tool::Step, mark.width);
                self.selection = Some(self.document.insert(mark));
                self.update_texture(w, cx);
            }
            Err(e) => {
                self.warning = Some(e);
                cx.notify();
            }
        }
    }

    fn refresh_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.input.as_ref() else {
            return;
        };
        let (p, index) = (s.anchor, s.replacing);
        let mut mark = self.document.new_mark(Tool::Text, p);
        mark.text = s.field.read(cx).value().to_owned();
        if mark.text.trim().is_empty() {
            self.input.as_mut().unwrap().preview = None;
            self.update_texture(w, cx);
            return;
        }
        match self.label(&mut mark, p) {
            Ok(()) => {
                let pixels = self.document.preview(index, &mark);
                self.input.as_mut().unwrap().preview = Some(mark);
                self.paint_bitmap(Some(pixels), w, cx);
            }
            Err(error) => {
                self.input.as_mut().unwrap().preview = None;
                self.update_texture(w, cx);
                self.warning = Some(error);
            }
        }
    }

    pub(super) fn end_text(
        &mut self,
        commit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.input.as_ref() else {
            return true;
        };
        let text = entry.field.read(cx).value();
        if commit
            && !text.trim().is_empty()
            && entry.preview.as_ref().is_none_or(|m| m.text != text)
        {
            self.refresh_text(w, cx);
            if self.input.as_ref().unwrap().preview.is_none() {
                return false;
            }
        }
        let entry = self.input.take().unwrap();
        if commit {
            if let Some(mark) = entry.preview {
                if let Some(index) = entry.replacing {
                    self.document.replace(index, mark, false);
                } else {
                    self.selection = Some(self.document.insert(mark));
                }
            }
        } else if let Some(index) = entry.replacing {
            self.document.read_style(index);
        }
        w.focus(&self.focus);
        self.update_texture(w, cx);
        true
    }

    pub(super) fn style(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let tool = self.active();
        let doc = &mut self.document;
        let old = doc.sizes.get(tool);
        match action {
            Action::Color(i) => doc.color = i,
            Action::Value(v) => doc.sizes.set(tool, v),
            Action::Adjust(by) => doc.sizes.set(tool, old.saturating_add_signed(by)),
            Action::Bold => doc.bold = !doc.bold,
            Action::Plate => doc.plate = !doc.plate,
            Action::Filled => doc.filled = !doc.filled,
            _ => return,
        }
        if self.input.is_some() {
            self.refresh_text(w, cx);
            return;
        }
        let Some(index) = self.selection else {
            return;
        };
        let Some(mut mark) = doc.mark(index).cloned() else {
            return;
        };
        match action {
            Action::Color(_) => mark.color = crate::document::rgb(doc.color),
            Action::Value(_) | Action::Adjust(_) => mark.width = doc.sizes.get(tool),
            Action::Bold => mark.bold = doc.bold,
            Action::Plate => mark.plate = doc.plate,
            Action::Filled => mark.filled = doc.filled,
            _ => return,
        }
        if tool.label() {
            let origin = center(&mark);
            if let Err(message) = self.label(&mut mark, origin) {
                self.document.read_style(index);
                self.warning = Some(message);
                return;
            }
            self.document.sizes.set(tool, mark.width);
        }
        let coalesce = self.scrub.as_ref().is_some_and(|s| s.merged);
        if self.document.replace(index, mark, coalesce) {
            if let Some(scrub) = &mut self.scrub {
                scrub.merged = true;
            }
            self.update_texture(w, cx);
        }
    }

    pub(super) fn modify_selection(
        &mut self,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(index) = self.selection else {
            return Ok(());
        };
        let Some(mut mark) = self.document.mark(index).cloned() else {
            return Ok(());
        };
        let image = self.document.image();
        let size = (image.width, image.height);
        let changed = match action {
            Action::Delete => {
                self.selection = None;
                self.document.delete(index)
            }
            Action::Order(delta) => {
                let target = index
                    .saturating_add_signed(delta as isize)
                    .min(self.document.count() - 1);
                self.selection = Some(target);
                self.document.reorder(index, target)
            }
            Action::Duplicate => {
                if mark.tool == Tool::Step {
                    let p = center(&mark);
                    mark.number = self.document.next_step();
                    self.label(&mut mark, p)?;
                }
                let delta = if mark.tool == Tool::Step {
                    mark.width as i32 + 8
                } else {
                    16
                };
                let (mut dx, mut dy) = geometry::clamp_move(
                    &mark,
                    delta,
                    if mark.tool == Tool::Step { 0 } else { delta },
                    size.0,
                    size.1,
                );
                if dx == 0 && dy == 0 {
                    (dx, dy) = geometry::clamp_move(&mark, -delta, 0, size.0, size.1);
                }
                geometry::translate(&mut mark, dx, dy);
                self.selection = Some(self.document.insert(mark));
                true
            }
            Action::Nudge(x, y) => {
                let (dx, dy) = geometry::clamp_move(&mark, x, y, size.0, size.1);
                geometry::translate(&mut mark, dx, dy);
                self.document.replace(index, mark, false)
            }
            _ => false,
        };
        if changed {
            self.update_texture(w, cx);
        }
        Ok(())
    }

    pub(super) fn crop_area(&self) -> Option<Region> {
        let m = self.crop.as_ref()?;
        let image = self.document.image();
        Region::between(
            *m.points.first()?,
            *m.points.last()?,
            image.width,
            image.height,
        )
    }

    pub(super) fn apply_crop(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(region) = self.crop_area() {
            if self.document.crop(region) {
                self.reset_view();
                self.update_texture(w, cx);
            }
        }
        self.switch(Tool::Select);
    }
}

fn center(mark: &Mark) -> Point {
    let mut origin = mark.points[0];
    if mark.tool == Tool::Step {
        if let Some(stamp) = &mark.stamp {
            origin.x += stamp.width as i32 / 2;
            origin.y += stamp.height as i32 / 2;
        }
    }
    origin
}
