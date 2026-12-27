//! Геометрия пометок в пикселях снимка. Границы включают крайние пиксели.
//! После обрезки координаты частично видимых пометок могут быть отрицательными.

use crate::ink::{arrow_head, ellipse_segments, Mark, Point, Tool};
use std::f64::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    fn between(a: Point, b: Point) -> Self {
        Self {
            left: a.x.min(b.x),
            top: a.y.min(b.y),
            right: a.x.max(b.x),
            bottom: a.y.max(b.y),
        }
    }

    fn corners(self) -> [Point; 4] {
        [
            Point::new(self.left, self.top),
            Point::new(self.right, self.top),
            Point::new(self.right, self.bottom),
            Point::new(self.left, self.bottom),
        ]
    }

    fn contains(self, p: Point, tolerance: f64) -> bool {
        let dx = p.x.abs_diff(p.x.clamp(self.left, self.right)) as f64;
        let dy = p.y.abs_diff(p.y.clamp(self.top, self.bottom)) as f64;
        dx * dx + dy * dy <= tolerance * tolerance
    }
}

fn endpoints(m: &Mark) -> Option<(Point, Point)> {
    Some((*m.points.first()?, *m.points.last()?))
}

fn stroke_width(m: &Mark) -> f64 {
    match m.tool {
        Tool::Pen | Tool::Line | Tool::Arrow => m.width.max(1) as f64,
        Tool::Rectangle | Tool::Ellipse if !m.filled => m.width.max(1) as f64,
        _ => 0.0,
    }
}

/// Включает толщину обводки и оба крыла стрелки. У текста и номера
/// ширина задаёт размер шрифта, размеры самой пометки берём из штампа.
pub fn bounds(m: &Mark) -> Bounds {
    let Some((a, b)) = endpoints(m) else {
        return Bounds {
            left: 0,
            top: 0,
            right: -1,
            bottom: -1,
        };
    };
    if matches!(m.tool, Tool::Text | Tool::Step) {
        let mut end = a;
        if let Some(stamp) = &m.stamp {
            end.x = a.x.saturating_add_unsigned(stamp.width.saturating_sub(1));
            end.y = a.y.saturating_add_unsigned(stamp.height.saturating_sub(1));
        }
        return Bounds::between(a, end);
    }
    let mut r = Bounds::between(a, b);
    if m.tool == Tool::Pen {
        for p in &m.points {
            r.left = r.left.min(p.x);
            r.top = r.top.min(p.y);
            r.right = r.right.max(p.x);
            r.bottom = r.bottom.max(p.y);
        }
    }
    let width = stroke_width(m);
    let pad = (width * 0.5) as i32;
    r.left = r.left.saturating_sub(pad);
    r.top = r.top.saturating_sub(pad);
    r.right = r.right.saturating_add(pad);
    r.bottom = r.bottom.saturating_add(pad);
    if m.tool == Tool::Arrow {
        if let Some(wings) = arrow_head(a.xy(), b.xy(), width) {
            // Концы крыльев дробные, учитываем пиксели со сглаживанием.
            let inner = (width - 1.0) * 0.5;
            for (x, y) in wings {
                r.left = r.left.min((x - inner).floor() as i32);
                r.top = r.top.min((y - inner).floor() as i32);
                r.right = r.right.max((x + inner).ceil() as i32);
                r.bottom = r.bottom.max((y + inner).ceil() as i32);
            }
        }
    }
    r
}

type XY = (f64, f64);

/// Расстояние до конечного отрезка с круглыми торцами, включая точку.
fn near_segment(p: XY, a: XY, b: XY, radius: f64) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (x, y) = (p.0 - a.0, p.1 - a.1);
    let length_sq = dx * dx + dy * dy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        ((x * dx + y * dy) / length_sq).clamp(0.0, 1.0)
    };
    let (ex, ey) = (x - t * dx, y - t * dy);
    ex * ex + ey * ey <= radius * radius
}

fn hit_ellipse(p: XY, a: XY, b: XY, radius: f64, filled: bool) -> bool {
    let extra = if filled { 0.5 } else { 0.0 };
    let rx = (a.0 - b.0).abs() * 0.5 + extra;
    let ry = (a.1 - b.1).abs() * 0.5 + extra;
    if rx == 0.0 || ry == 0.0 {
        return near_segment(p, a, b, radius);
    }
    // Симметрия позволяет проверять только одну четверть контура.
    // Расстояние до хорд остаётся в пикселях даже у очень узкого эллипса.
    let x = (p.0 - (a.0 + b.0) * 0.5).abs();
    let y = (p.1 - (a.1 + b.1) * 0.5).abs();
    if x > rx + radius || y > ry + radius {
        return false;
    }
    if filled && (x / rx).powi(2) + (y / ry).powi(2) <= 1.0 {
        return true;
    }
    let count = ellipse_segments(rx, ry);
    let mut prev = (rx, 0.0);
    for i in 1..=count / 4 {
        let (sin, cos) = (TAU * i as f64 / count as f64).sin_cos();
        let next = (rx * cos, ry * sin);
        if near_segment((x, y), prev, next, radius) {
            return true;
        }
        prev = next;
    }
    false
}

/// Допуск задаётся в пикселях исходного снимка сверх толщины штриха.
pub fn hit(m: &Mark, p: Point, tolerance: f32) -> bool {
    let Some((a, b)) = endpoints(m) else {
        return false;
    };
    let tolerance = tolerance.max(0.0) as f64;
    let radius = tolerance + stroke_width(m) * 0.5;
    let near = |a: Point, b: Point| near_segment(p.xy(), a.xy(), b.xy(), radius);
    match m.tool {
        Tool::Select | Tool::Crop => false,
        Tool::Pen if m.points.len() > 1 => m.points.windows(2).any(|s| near(s[0], s[1])),
        Tool::Pen | Tool::Line => near(a, b),
        Tool::Arrow => {
            near(a, b)
                || arrow_head(a.xy(), b.xy(), stroke_width(m)).is_some_and(|wings| {
                    wings
                        .into_iter()
                        .any(|tip| near_segment(p.xy(), b.xy(), tip, radius))
                })
        }
        Tool::Rectangle if !m.filled => {
            let [tl, tr, br, bl] = Bounds::between(a, b).corners();
            near(tl, tr) || near(tr, br) || near(br, bl) || near(bl, tl)
        }
        Tool::Ellipse => hit_ellipse(p.xy(), a.xy(), b.xy(), radius, m.filled),
        // У Spotlight выбирается только выделенная область, а не весь затемнённый фон.
        _ => bounds(m).contains(p, tolerance),
    }
}

pub fn translate(m: &mut Mark, dx: i32, dy: i32) {
    for p in &mut m.points {
        p.x = p.x.saturating_add(dx);
        p.y = p.y.saturating_add(dy);
    }
}

/// Углы лежат на опорных точках фигуры, независимо от толщины обводки.
pub fn handles(m: &Mark) -> Vec<Point> {
    let Some((a, b)) = endpoints(m) else {
        return Vec::new();
    };
    match m.tool {
        Tool::Line | Tool::Arrow => vec![a, b],
        Tool::Pen | Tool::Text | Tool::Step | Tool::Select => Vec::new(),
        _ => Bounds::between(a, b).corners().to_vec(),
    }
}

/// При каждом движении мыши вызывается на копии исходной пометки.
/// Противоположный угол остаётся неподвижен и при пересечении сторон.
pub fn resize(m: &mut Mark, index: usize, p: Point) {
    let anchors = handles(m);
    if index >= anchors.len() || anchors[index] == p {
        return;
    }
    let (a, b) = match anchors.len() {
        2 if index == 0 => (p, anchors[1]),
        2 => (anchors[0], p),
        4 => (p, anchors[(index + 2) % 4]),
        _ => return,
    };
    m.points.clear();
    m.points.extend([a, b]);
}

/// Разрешаем исходное смещение 0 даже после обрезки. Если пометка больше
/// кадра, её можно сдвигать, пока она покрывает кадр по этой оси.
pub fn clamp_move(m: &Mark, dx: i32, dy: i32, w: u32, h: u32) -> (i32, i32) {
    fn axis(delta: i32, lo: i32, hi: i32, size: u32) -> i32 {
        let a = -i64::from(lo);
        let b = i64::from(size) - 1 - i64::from(hi);
        i64::from(delta).clamp(a.min(b).min(0), a.max(b).max(0)) as i32
    }
    if m.points.is_empty() || w == 0 || h == 0 {
        return (0, 0);
    }
    let r = bounds(m);
    (axis(dx, r.left, r.right, w), axis(dy, r.top, r.bottom, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::Bitmap;

    fn mark(tool: Tool, a: Point, b: Point, width: u32) -> Mark {
        let mut m = Mark::new(tool, a, [255; 3], width);
        m.points.push(b);
        m
    }

    #[test]
    fn strokes_match_the_drawn_pixels_including_arrow_wings() {
        for tool in [Tool::Line, Tool::Arrow, Tool::Rectangle, Tool::Ellipse] {
            for width in [1, 4] {
                let m = mark(tool, Point::new(54, 15), Point::new(5, 23), width);
                let r = bounds(&m);
                let mut pixels = vec![0; 64 * 40 * 4];
                m.draw(&mut pixels, 64, 40);
                for (i, pixel) in pixels.chunks_exact(4).enumerate() {
                    let p = Point::new((i % 64) as i32, (i / 64) as i32);
                    // Рамка содержит даже сглаженные края. Ядро штриха
                    // с покрытием от 50% выбирается без допуска.
                    if pixel[0] > 0 {
                        assert!(r.contains(p, 0.0), "{tool:?} {width} {p:?}");
                    }
                    if pixel[0] >= 128 {
                        assert!(hit(&m, p, 0.0001), "{tool:?} {width} {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn hollow_shapes_pass_clicks_through_and_filled_shapes_keep_them() {
        let a = Point::new(50, 20);
        let b = Point::new(-50, 0);
        for tool in [Tool::Rectangle, Tool::Ellipse] {
            let mut m = mark(tool, a, b, 2);
            assert!(hit(&m, Point::new(0, 0), 0.0));
            assert!(!hit(&m, Point::new(0, 10), 3.0));
            assert_eq!(hit(&m, b, 0.0), tool == Tool::Rectangle);
            m.filled = true;
            assert!(hit(&m, Point::new(0, 10), 0.0));
            assert_eq!(hit(&m, b, 0.0), tool == Tool::Rectangle);
            assert_eq!(bounds(&m), Bounds::between(a, b));
        }
        let flat = mark(Tool::Ellipse, a, Point::new(50, 0), 2);
        assert!(hit(&flat, Point::new(50, 10), 0.0));
        assert!(!hit(&flat, Point::new(50, -2), 0.0));
    }

    #[test]
    fn pen_follows_all_segments_and_moves_as_one_object() {
        let mut m = Mark::new(Tool::Pen, Point::new(1, 1), [0; 3], 3);
        assert!(hit(&m, Point::new(2, 1), 0.0));
        m.points.extend([Point::new(-10, -10), Point::new(1, -10)]);
        assert!(hit(&m, Point::new(-4, -4), 0.0));
        assert!(!hit(&m, Point::new(1, -5), 1.0));
        assert!(handles(&m).is_empty());
        translate(&mut m, 11, 12);
        assert_eq!(m.points[1], Point::new(1, 2));
        assert_eq!(
            bounds(&m),
            Bounds::between(Point::new(0, 1), Point::new(13, 14))
        );
        assert_eq!(clamp_move(&m, -100, 100, 30, 30), (0, 15));
    }

    #[test]
    fn resizing_endpoints_preserves_direction_and_limits_the_hit_area() {
        for tool in [Tool::Line, Tool::Arrow] {
            let a = Point::new(30, 10);
            let b = Point::new(-30, 10);
            let mut m = mark(tool, a, b, 2);
            assert_eq!(handles(&m), [a, b]);
            assert!(!hit(&m, Point::new(34, 10), 2.0));
            assert!(hit(&m, Point::new(34, 10), 3.0));
            assert_eq!(hit(&m, Point::new(-19, 16), 0.0), tool == Tool::Arrow);
            let tip = Point::new(9, 0);
            resize(&mut m, 1, tip);
            assert_eq!(handles(&m), [a, tip]);
            resize(&mut m, 0, b);
            resize(&mut m, 2, a);
            assert_eq!(handles(&m), [b, tip]);
        }
    }

    #[test]
    fn corner_handles_keep_the_opposite_corner_even_after_crossing() {
        let corners = [
            Point::new(-5, 0),
            Point::new(20, 0),
            Point::new(20, 15),
            Point::new(-5, 15),
        ];
        for tool in [
            Tool::Redact,
            Tool::Highlight,
            Tool::Blur,
            Tool::Pixelate,
            Tool::Spotlight,
            Tool::Rectangle,
            Tool::Ellipse,
        ] {
            let mut original = mark(tool, corners[1], corners[3], 80);
            original.filled = matches!(tool, Tool::Rectangle | Tool::Ellipse);
            assert_eq!(handles(&original), corners);
            assert!(hit(&original, Point::new(10, 4), 0.0));
            assert!(!hit(&original, Point::new(21, 4), 0.0));
            for index in 0..4 {
                let mut m = original.clone();
                resize(&mut m, index, corners[index]);
                assert_eq!(m.points, original.points);
                let p = Point::new(-12, 30);
                resize(&mut m, index, p);
                assert_eq!(bounds(&m), Bounds::between(p, corners[(index + 2) % 4]));
            }
        }
    }

    #[test]
    fn stamp_uses_inclusive_dimensions_and_partial_crops_move_smoothly() {
        for tool in [Tool::Text, Tool::Step] {
            let mut m = Mark::new(tool, Point::new(-3, 8), [0; 3], 100);
            m.stamp = Some(Bitmap::sample(9, 4).into());
            assert!(handles(&m).is_empty());
            assert!(hit(&m, Point::new(5, 11), 0.0));
            assert!(!hit(&m, Point::new(6, 11), 0.0));
            assert_eq!(clamp_move(&m, -1, 1, 10, 10), (0, 0));
            assert_eq!(clamp_move(&m, 1, -1, 10, 10), (1, -1));
            assert_eq!(clamp_move(&m, 20, -20, 10, 10), (4, -8));
            assert_eq!(clamp_move(&m, -20, -20, 4, 3), (-2, -9));
        }
    }

    #[test]
    fn empty_drafts_and_extreme_coordinates_are_safe() {
        let p = Point::new(i32::MIN, i32::MAX);
        let mut m = Mark::new(Tool::Pen, p, [0; 3], 10);
        translate(&mut m, -1, 1);
        assert!(hit(&m, p, 0.0));
        assert_eq!(clamp_move(&m, -10, 10, 50, 50), (0, 0));
        m.points.clear();
        resize(&mut m, 0, p);
        assert!(handles(&m).is_empty());
        assert!(!hit(&m, p, 0.0));
        assert_eq!(clamp_move(&m, 1, 1, 50, 50), (0, 0));
    }
}
