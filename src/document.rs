//! Annotations stay editable in original pixels. History shares unchanged marks,
//! including rasterized text. Exports only see the last committed flat bitmap.
use crate::{
    bitmap::{Bitmap, Region},
    geometry,
    ink::{Mark, Point, Tool},
};
use std::{collections::VecDeque, sync::Arc};

pub const COLORS: [u32; 8] = [
    0xff555e, 0xff984c, 0xffd64b, 0x4bdd90, 0x4ba7ff, 0xb889ff, 0xffffff, 0x090b0f,
];
pub fn rgb(index: usize) -> [u8; 3] {
    let [_, r, g, b] = COLORS[index].to_be_bytes();
    [r, g, b]
}

impl Tool {
    pub fn sized(self) -> Option<(u32, u32)> {
        Some(match self {
            Self::Pen | Self::Line | Self::Arrow | Self::Rectangle | Self::Ellipse => (1, 64),
            Self::Text => (8, 192),
            Self::Step => (16, 256),
            Self::Blur => (2, 48),
            Self::Pixelate => (2, 80),
            Self::Highlight | Self::Spotlight => (5, 90),
            _ => return None,
        })
    }

    pub fn colored(self) -> bool {
        !matches!(
            self,
            Self::Blur | Self::Pixelate | Self::Crop | Self::Spotlight | Self::Select
        )
    }

    pub fn label(self) -> bool {
        matches!(self, Self::Text | Self::Step)
    }

    pub fn percent(self) -> bool {
        matches!(self, Self::Highlight | Self::Spotlight)
    }
}

#[derive(Clone, Copy)]
pub struct Sizes {
    stroke: u32,
    text: u32,
    step: u32,
    blur: u32,
    block: u32,
    highlight: u32,
    spotlight: u32,
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            stroke: 5,
            text: 32,
            step: 44,
            blur: 10,
            block: 14,
            highlight: 38,
            spotlight: 55,
        }
    }
}
impl Sizes {
    fn slot(&mut self, tool: Tool) -> &mut u32 {
        match tool {
            Tool::Text => &mut self.text,
            Tool::Step => &mut self.step,
            Tool::Blur => &mut self.blur,
            Tool::Pixelate => &mut self.block,
            Tool::Highlight => &mut self.highlight,
            Tool::Spotlight => &mut self.spotlight,
            _ => &mut self.stroke,
        }
    }

    pub fn get(mut self, tool: Tool) -> u32 {
        *self.slot(tool)
    }

    pub fn set(&mut self, tool: Tool, value: u32) {
        if let Some((min, max)) = tool.sized() {
            *self.slot(tool) = value.clamp(min, max);
        }
    }
}

#[derive(Clone)]
struct Scene {
    crop: Region,
    // Points are local to the current crop and may lie outside its edges.
    marks: Vec<Arc<Mark>>,
    next: u32,
}

pub struct Document {
    original: Bitmap,
    raster: Option<Bitmap>,
    scene: Scene,
    undo: VecDeque<Scene>,
    redo: Vec<Scene>,
    pub draft: Option<Mark>,
    pub tool: Tool,
    pub color: usize,
    pub sizes: Sizes,
    pub bold: bool,
    pub plate: bool,
    pub filled: bool,
}

impl Document {
    pub fn new(image: Bitmap) -> Self {
        let crop = Region {
            x: 0,
            y: 0,
            width: image.width,
            height: image.height,
        };
        Self {
            original: image,
            raster: None,
            scene: Scene {
                crop,
                marks: Vec::new(),
                next: 1,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
            draft: None,
            tool: Tool::Arrow,
            color: 0,
            sizes: Sizes::default(),
            bold: true,
            plate: false,
            filled: false,
        }
    }

    pub fn image(&self) -> &Bitmap {
        self.raster.as_ref().unwrap_or(&self.original)
    }
    pub fn count(&self) -> usize {
        self.scene.marks.len()
    }
    pub fn is_modified(&self) -> bool {
        !self.scene.marks.is_empty()
            || self.scene.crop.width != self.original.width
            || self.scene.crop.height != self.original.height
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn next_step(&self) -> u32 {
        self.scene.next
    }
    pub fn restart_steps(&mut self) {
        self.scene.next = 1;
    }

    pub fn mark(&self, index: usize) -> Option<&Mark> {
        self.scene.marks.get(index).map(AsRef::as_ref)
    }

    pub fn hit(&self, p: Point, tolerance: f32) -> Option<usize> {
        self.scene
            .marks
            .iter()
            .rposition(|mark| geometry::hit(mark, p, tolerance))
    }

    pub fn read_style(&mut self, index: usize) {
        let Some(m) = self.scene.marks.get(index) else {
            return;
        };
        self.sizes.set(m.tool, m.width);
        if m.tool.colored() {
            self.color = (0..COLORS.len()).find(|&i| rgb(i) == m.color).unwrap_or(0);
        }
        match m.tool {
            Tool::Text => {
                self.bold = m.bold;
                self.plate = m.plate;
            }
            Tool::Rectangle | Tool::Ellipse => self.filled = m.filled,
            _ => {}
        }
    }

    pub fn new_mark(&self, tool: Tool, p: Point) -> Mark {
        let mut mark = Mark::new(tool, p, rgb(self.color), self.sizes.get(tool));
        mark.bold = self.bold;
        mark.plate = self.plate;
        mark.filled = self.filled && matches!(tool, Tool::Rectangle | Tool::Ellipse);
        if tool == Tool::Step {
            mark.number = self.next_step();
        }
        mark
    }

    pub fn start(&mut self, p: Point) {
        self.draft = Some(self.new_mark(self.tool, p));
    }

    pub fn extend(&mut self, mut p: Point, constrain: bool) {
        let Some(mark) = &mut self.draft else { return };
        let start = mark.points[0];
        if constrain {
            let dx = p.x - start.x;
            let dy = p.y - start.y;
            match mark.tool {
                Tool::Line | Tool::Arrow if dx.abs() > 2 * dy.abs() => p.y = start.y,
                Tool::Line | Tool::Arrow if dy.abs() > 2 * dx.abs() => p.x = start.x,
                Tool::Pen => {}
                _ => {
                    let side = dx.abs().min(dy.abs());
                    p = Point::new(start.x + dx.signum() * side, start.y + dy.signum() * side);
                }
            }
        }
        if mark.points.last() == Some(&p) {
            return;
        }
        if mark.tool != Tool::Pen {
            mark.points.truncate(1);
        }
        mark.points.push(p);
    }

    pub fn commit(&mut self) -> bool {
        let Some(mark) = self.draft.take() else {
            return false;
        };
        if mark.tool != Tool::Pen && mark.points.first() == mark.points.last() {
            return false;
        }
        if matches!(
            mark.tool,
            Tool::Crop | Tool::Select | Tool::Text | Tool::Step
        ) {
            return false;
        }
        self.insert(mark);
        true
    }

    fn remember(&mut self) {
        // Keep history bounded even when adjusting many strokes. No full-size
        // image is stored in either stack.
        if self.undo.len() >= 128 {
            self.undo.pop_front();
        }
        self.undo.push_back(self.scene.clone());
        self.redo.clear();
    }

    pub fn insert(&mut self, mark: Mark) -> usize {
        self.remember();
        if mark.tool == Tool::Step {
            self.scene.next = mark.number.saturating_add(1);
        }
        let target = self.raster.get_or_insert_with(|| self.original.clone());
        mark.draw(&mut target.pixels, target.width, target.height);
        let index = self.count();
        self.scene.marks.push(Arc::new(mark));
        index
    }

    /// One drag of a numeric control produces a single undo entry.
    pub fn replace(&mut self, index: usize, mark: Mark, merge: bool) -> bool {
        let Some(old) = self.mark(index) else {
            return false;
        };
        if *old == mark {
            return false;
        }
        if !merge || !self.can_undo() || self.can_redo() {
            self.remember();
        }
        self.scene.marks[index] = Arc::new(mark);
        self.rebuild();
        true
    }

    pub fn delete(&mut self, index: usize) -> bool {
        if index >= self.count() {
            return false;
        }
        self.remember();
        let old = self.scene.marks.remove(index);
        if old.tool == Tool::Step && old.number.checked_add(1) == Some(self.scene.next) {
            self.scene.next = old.number;
        }
        self.rebuild();
        true
    }

    pub fn reorder(&mut self, index: usize, target: usize) -> bool {
        if index == target || index.max(target) >= self.count() {
            return false;
        }
        self.remember();
        let mark = self.scene.marks.remove(index);
        self.scene.marks.insert(target, mark);
        self.rebuild();
        true
    }

    pub fn crop(&mut self, region: Region) -> bool {
        let old = self.scene.crop;
        if region.width == 0
            || region.height == 0
            || region.x >= old.width
            || region.y >= old.height
            || region.width > old.width - region.x
            || region.height > old.height - region.y
            || (region.width, region.height) == (old.width, old.height)
        {
            return false;
        }
        self.remember();
        self.scene.crop = Region {
            x: old.x + region.x,
            y: old.y + region.y,
            ..region
        };
        for mark in &mut self.scene.marks {
            geometry::translate(Arc::make_mut(mark), -(region.x as i32), -(region.y as i32));
        }
        let raster = self.raster.get_or_insert_with(|| self.original.clone());
        trim(raster, region);
        true
    }
    // Render temporary previews through the same compositor as the final
    // image. In particular a moved label stays behind a later redaction.
    pub fn preview(&self, index: Option<usize>, mark: &Mark) -> Bitmap {
        if let Some(i) = index {
            let mut canvas = self.original.clone();
            self.scene.paint(&mut canvas, Some((i, mark)));
            canvas
        } else {
            let mut canvas = self.image().clone();
            mark.draw(&mut canvas.pixels, canvas.width, canvas.height);
            canvas
        }
    }

    fn rebuild(&mut self) {
        if self.scene.marks.is_empty()
            && self.scene.crop.width == self.original.width
            && self.scene.crop.height == self.original.height
        {
            self.raster = None;
            return;
        }
        let raster = match &mut self.raster {
            None => self.raster.insert(self.original.clone()),
            Some(image) => {
                image.width = self.original.width;
                image.height = self.original.height;
                image.pixels.clone_from(&self.original.pixels);
                image
            }
        };
        self.scene.paint(raster, None);
    }

    pub fn undo(&mut self) -> bool {
        self.draft = None;
        let Some(scene) = self.undo.pop_back() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.scene, scene));
        self.rebuild();
        true
    }

    pub fn redo(&mut self) -> bool {
        self.draft = None;
        let Some(scene) = self.redo.pop() else {
            return false;
        };
        self.undo
            .push_back(std::mem::replace(&mut self.scene, scene));
        self.rebuild();
        true
    }
}

impl Scene {
    fn paint(&self, target: &mut Bitmap, preview: Option<(usize, &Mark)>) {
        // Paint before cropping so blur kernels, arrowheads and pixelation
        // grids that span a crop edge don't change on the next undo / redo.
        for (i, stored) in self.marks.iter().enumerate() {
            let m = match preview {
                Some((id, m)) if id == i => m,
                _ => stored.as_ref(),
            };
            let mut shifted;
            let m = if self.crop.x != 0 || self.crop.y != 0 {
                shifted = m.clone();
                geometry::translate(&mut shifted, self.crop.x as i32, self.crop.y as i32);
                &shifted
            } else {
                m
            };
            m.draw(&mut target.pixels, target.width, target.height);
        }
        trim(target, self.crop);
    }
}

fn trim(bitmap: &mut Bitmap, region: Region) {
    if (bitmap.width, bitmap.height) == (region.width, region.height) {
        return;
    }
    let stride = region.width as usize * 4;
    for row in 0..region.height as usize {
        let start = ((row + region.y as usize) * bitmap.width as usize + region.x as usize) * 4;
        bitmap
            .pixels
            .copy_within(start..start + stride, row * stride);
    }
    bitmap.pixels.truncate(stride * region.height as usize);
    bitmap.width = region.width;
    bitmap.height = region.height;
}

/// A fitted, optionally zoomed image rectangle in GPUI logical pixels.
/// The cursor-to-pixel transform and image layout must always agree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Frame {
    pub fn fit(self, width: u32, height: u32, zoom: f32, offset: (f32, f32)) -> Self {
        let scale = (self.w / width as f32).min(self.h / height as f32).min(8.0) * zoom;
        let w = (width as f32 * scale).max(1.0);
        let h = (height as f32 * scale).max(1.0);
        let dx = ((w - self.w) * 0.5).max(0.0);
        let dy = ((h - self.h) * 0.5).max(0.0);
        Frame {
            x: self.x + (self.w - w) * 0.5 + offset.0.clamp(-dx, dx),
            y: self.y + (self.h - h) * 0.5 + offset.1.clamp(-dy, dy),
            w,
            h,
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    pub fn pixel(self, x: f32, y: f32, w: u32, h: u32) -> Point {
        let map = |p: f32, a: f32, len: f32, n: u32| {
            (((p - a) * n as f32 / len).floor() as i32).clamp(0, n as i32 - 1)
        };
        Point::new(map(x, self.x, self.w, w), map(y, self.y, self.h, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn drag(doc: &mut Document, a: Point, b: Point) {
        doc.start(a);
        doc.extend(b, false);
        assert!(doc.commit());
    }

    #[test]
    fn modified_state_is_independent_of_history_capacity() {
        let mut d = Document::new(Bitmap::sample(16, 16));
        assert!(!d.is_modified());
        d.tool = Tool::Redact;
        for _ in 0..130 {
            drag(&mut d, Point::new(1, 1), Point::new(12, 12));
        }
        while d.undo() {}
        assert!(d.is_modified());
        assert_eq!(d.count(), 2);
        assert!(d.delete(1));
        assert!(d.delete(0));
        assert!(!d.is_modified());
        assert!(d.crop(Region {
            x: 1,
            y: 1,
            width: 8,
            height: 8
        }));
        assert!(d.is_modified());
        assert!(d.undo());
        assert!(!d.is_modified());
    }

    #[test]
    fn undo_redo_and_branch_preserve_flattened_pixels() {
        let base = Bitmap::sample(100, 40);
        let mut d = Document::new(base.clone());
        assert!(!d.can_undo() && !d.can_redo());
        d.tool = Tool::Arrow;
        drag(&mut d, Point::new(1, 1), Point::new(50, 20));
        let first = d.image().clone();
        d.tool = Tool::Redact;
        d.color = 7;
        drag(&mut d, Point::new(9, 6), Point::new(0, 0));
        let second = d.image().clone();
        assert_eq!(&second.pixels[..4], &[0x0f, 0x0b, 0x09, 255]);
        assert!(d.undo());
        assert_eq!(d.image(), &first);
        assert!(d.undo());
        assert_eq!(d.image(), &base);
        assert!(d.redo() && d.redo());
        assert_eq!(d.image(), &second);
        assert!(d.undo());
        d.tool = Tool::Pen;
        d.start(Point::new(7, 8));
        assert!(d.commit());
        assert!(!d.redo());
        assert!(d.undo());
        assert_eq!(d.image(), &first);
    }

    #[test]
    fn preview_is_not_exported_until_commit_and_shift_locks_shape() {
        let base = Bitmap::sample(120, 45);
        let mut d = Document::new(base.clone());
        d.tool = Tool::Ellipse;
        d.start(Point::new(70, 20));
        d.extend(Point::new(8, 39), true);
        assert_eq!(d.draft.as_ref().unwrap().points[1], Point::new(51, 39));
        assert_eq!(d.image(), &base);
        assert!(d.commit());
        assert_ne!(d.image(), &base);
        d.start(Point::new(1, 1));
        assert!(!d.commit());
    }

    #[test]
    fn cursor_mapping_accounts_for_letterbox_zoom_and_bounds() {
        let area = Frame {
            x: 16.,
            y: 80.,
            w: 600.,
            h: 400.,
        };
        let frame = area.fit(1920, 960, 1., (0., 0.));
        assert_eq!(
            frame,
            Frame {
                x: 16.,
                y: 130.,
                w: 600.,
                h: 300.
            }
        );
        assert!(!frame.contains(316., 95.));
        assert_eq!(frame.pixel(316., 280., 1920, 960), Point::new(960, 480));
        assert_eq!(frame.pixel(700., -2., 1920, 960), Point::new(1919, 0));
        let zoomed = area.fit(1920, 960, 2., (999., -999.));
        assert_eq!((zoomed.x, zoomed.y), (16., -120.));
        assert_eq!(zoomed.pixel(16., 280., 1920, 960), Point::new(0, 640));
    }
}
