//! Аннотации рисуются в исходном разрешении снимка. Целые координаты
//! обозначают центры пикселей, обе крайние точки выделения включены.

mod effects;

use crate::bitmap::{Bitmap, Region};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub(crate) fn xy(self) -> (f64, f64) {
        (self.x as f64, self.y as f64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Pen,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Step,
    Highlight,
    Blur,
    Pixelate,
    Spotlight,
    Redact,
    Crop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub tool: Tool,
    /// Перо проходит через все точки. Фигурам нужны только первая и последняя.
    pub points: Vec<Point>,
    /// RGB, без прозрачности.
    pub color: [u8; 3],
    /// Толщина линии, радиус размытия, сторона блока либо интенсивность в %.
    pub width: u32,
    pub text: String,
    pub bold: bool,
    pub plate: bool,
    pub number: u32,
    /// Текст и номера хранят готовый штамп BGRA с прямой альфой.
    /// Первая точка задаёт верхний левый угол, включая прозрачные поля.
    pub stamp: Option<Arc<Bitmap>>,
    pub filled: bool,
}

impl Mark {
    pub fn new(tool: Tool, point: Point, color: [u8; 3], width: u32) -> Self {
        Self {
            tool,
            points: vec![point],
            color,
            width,
            text: String::new(),
            bold: false,
            plate: false,
            number: 0,
            stamp: None,
            filled: false,
        }
    }

    /// Наносит пометку на непрозрачный BGRA-буфер со строками сверху вниз.
    pub fn draw(&self, bgra: &mut [u8], w: u32, h: u32) {
        let (Some(&start), Some(&end)) = (self.points.first(), self.points.last()) else {
            return;
        };
        let Some(len) = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return;
        };
        if len == 0 || bgra.len() < len {
            return;
        }
        let bgra = &mut bgra[..len];
        let clip = Region::between(start, end, w, h);
        let (w, h) = (w as usize, h as usize);
        let [red, green, blue] = self.color;
        let pixel = [blue, green, red, 255];
        let mut stroke = Stroke {
            w,
            h,
            // Радиус линии и ещё полпикселя на сглаживание.
            pad: (self.width.max(1) as f64 + 1.0) * 0.5,
            lines: Vec::new(),
        };
        let (a, b) = (start.xy(), end.xy());
        match self.tool {
            Tool::Select | Tool::Crop => return,
            Tool::Text | Tool::Step => {
                if let Some(stamp) = self.stamp.as_deref() {
                    effects::stamp(bgra, w, h, start, stamp);
                }
                return;
            }
            Tool::Pen if self.points.len() == 1 => stroke.line(a, a),
            Tool::Pen => {
                for pair in self.points.windows(2) {
                    stroke.line(pair[0].xy(), pair[1].xy());
                }
            }
            Tool::Line => stroke.line(a, b),
            Tool::Arrow => {
                stroke.line(a, b);
                if let Some(wings) = arrow_head(a, b, self.width as f64) {
                    for wing in wings {
                        stroke.line(b, wing);
                    }
                }
            }
            Tool::Rectangle if !self.filled => {
                stroke.line(a, (b.0, a.1));
                stroke.line((b.0, a.1), b);
                stroke.line(b, (a.0, b.1));
                stroke.line((a.0, b.1), a);
            }
            Tool::Ellipse if !self.filled => stroke.ellipse(a, b),
            Tool::Redact | Tool::Rectangle => return effects::fill(bgra, w, clip, pixel),
            Tool::Ellipse => return effects::ellipse(bgra, w, clip, a, b, pixel),
            Tool::Highlight => return effects::highlight(bgra, w, clip, pixel, self.width),
            Tool::Spotlight => return effects::spotlight(bgra, w, clip, self.width),
            Tool::Pixelate => return effects::pixelate(bgra, w, clip, self.width),
            Tool::Blur => return effects::blur(bgra, w, clip, self.width),
        }
        stroke.paint(bgra, pixel);
    }
}

type XY = (f64, f64);

pub(crate) fn arrow_head(a: XY, b: XY, width: f64) -> Option<[XY; 2]> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    let width = width.max(1.0);
    if len <= width {
        return None;
    }
    let head = (6.0 + 2.7 * width).min(0.52 * len);
    let (ux, uy) = (head * dx / len, head * dy / len);
    Some([-0.56, 0.56].map(|side| (b.0 - ux - side * uy, b.1 - uy + side * ux)))
}

pub(crate) fn ellipse_segments(rx: f64, ry: f64) -> usize {
    // Максимальное отклонение хорды от дуги не превышает 1/16 пикселя.
    let quarter = (FRAC_PI_2 * (2.0 * rx.max(ry)).sqrt()).ceil() as usize;
    4 * quarter.max(3)
}

fn blend(dst: &mut [u8], src: &[u8], alpha: u32) {
    for c in 0..3 {
        let mix = src[c] as u32 * alpha + dst[c] as u32 * (255 - alpha);
        dst[c] = ((mix + 127) / 255) as u8;
    }
    dst[3] = 255;
}

struct Line {
    a: XY,
    dx: f64,
    dy: f64,
    inv_len_sq: f64,
    rows: Range<usize>,
}

struct Stroke {
    w: usize,
    h: usize,
    pad: f64,
    lines: Vec<Line>,
}

fn span(a: f64, b: f64, pad: f64, limit: usize) -> Range<usize> {
    let lo = (a.min(b) - pad).floor().max(0.0) as usize;
    let hi = (a.max(b) + pad).ceil().max(0.0) as usize;
    lo.min(limit)..hi.min(limit)
}

impl Stroke {
    fn line(&mut self, a: XY, b: XY) {
        let rows = span(a.1, b.1, self.pad, self.h);
        if rows.is_empty() || span(a.0, b.0, self.pad, self.w).is_empty() {
            return;
        }
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len_sq = dx * dx + dy * dy;
        self.lines.push(Line {
            a,
            dx,
            dy,
            inv_len_sq: if len_sq == 0.0 { 0.0 } else { 1.0 / len_sq },
            rows,
        });
    }

    fn ellipse(&mut self, a: XY, b: XY) {
        if span(a.0, b.0, self.pad, self.w).is_empty()
            || span(a.1, b.1, self.pad, self.h).is_empty()
        {
            return;
        }
        let (rx, ry) = ((a.0 - b.0).abs() * 0.5, (a.1 - b.1).abs() * 0.5);
        if rx == 0.0 || ry == 0.0 {
            self.line(a, b);
            return;
        }
        let (cx, cy) = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let count = ellipse_segments(rx, ry);
        let first = (cx + rx, cy);
        let mut prev = first;
        for i in 1..count {
            let (sin, cos) = (TAU * i as f64 / count as f64).sin_cos();
            let next = (cx + rx * cos, cy + ry * sin);
            self.line(prev, next);
            prev = next;
        }
        self.line(prev, first);
    }

    fn paint(mut self, bgra: &mut [u8], color: [u8; 4]) {
        self.lines.sort_unstable_by_key(|line| line.rows.start);
        let Some(first) = self.lines.first() else {
            return;
        };
        let y0 = first.rows.start;
        let y1 = self
            .lines
            .iter()
            .map(|line| line.rows.end)
            .max()
            .unwrap_or(y0);
        let mut pending = self.lines.iter().peekable();
        let mut active: Vec<&Line> = Vec::new();
        // Маска одной строки даёт равномерный цвет на стыках и пересечениях.
        // Храним индексы затронутых пикселей, чтобы пропускать пустую середину.
        let mut coverage = vec![0_u8; self.w];
        let mut touched = Vec::new();
        for y in y0..y1 {
            active.retain(|line| y < line.rows.end);
            while let Some(line) = pending.next_if(|line| line.rows.start <= y) {
                active.push(line);
            }
            for line in &active {
                line.cover(y as f64, self.pad, &mut coverage, &mut touched);
            }
            for x in touched.drain(..) {
                let i = (y * self.w + x) * 4;
                let dst = &mut bgra[i..i + 4];
                let alpha = std::mem::take(&mut coverage[x]) as u32;
                if alpha == 255 {
                    dst.copy_from_slice(&color);
                } else {
                    blend(dst, &color, alpha);
                }
            }
        }
    }
}

impl Line {
    fn cover(&self, y: f64, pad: f64, coverage: &mut [u8], touched: &mut Vec<usize>) {
        let (ax, ay) = self.a;
        let py = y - ay;
        // Ограничиваем расчёт расстояний узкой полосой даже для диагонали
        // через весь экран. Проекция на отрезок даёт скруглённые концы.
        let (x0, x1) = if self.dy == 0.0 {
            (ax, ax + self.dx)
        } else {
            let at = |dy: f64| ax + self.dx * (dy / self.dy).clamp(0.0, 1.0);
            (at(py - pad), at(py + pad))
        };
        let inner_sq = (pad - 1.0) * (pad - 1.0);
        for x in span(x0, x1, pad, coverage.len()) {
            if coverage[x] == 255 {
                continue;
            }
            let px = x as f64 - ax;
            let t = ((px * self.dx + py * self.dy) * self.inv_len_sq).clamp(0.0, 1.0);
            let (ex, ey) = (px - t * self.dx, py - t * self.dy);
            let d2 = ex * ex + ey * ey;
            if d2 >= pad * pad {
                continue;
            }
            let amount = if d2 <= inner_sq {
                255
            } else {
                ((pad - d2.sqrt()) * 255.0).round() as u8
            };
            if amount > coverage[x] {
                if coverage[x] == 0 {
                    touched.push(x);
                }
                coverage[x] = amount;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLOR: [u8; 4] = [17, 91, 250, 255];
    const TOOLS: [Tool; 6] = [
        Tool::Pen,
        Tool::Line,
        Tool::Arrow,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Redact,
    ];

    fn mark(tool: Tool, a: (i32, i32), b: (i32, i32)) -> Mark {
        let mut mark = Mark::new(tool, Point::new(a.0, a.1), [250, 91, 17], 1);
        mark.points.push(Point::new(b.0, b.1));
        mark
    }

    fn pixel(buf: &[u8], w: usize, x: usize, y: usize) -> &[u8] {
        let i = (y * w + x) * 4;
        &buf[i..i + 4]
    }

    #[test]
    fn new_mark_has_only_requested_attributes_and_non_drawing_tools_are_inert() {
        let p = Point::new(1, 2);
        for tool in [Tool::Select, Tool::Crop, Tool::Text, Tool::Step] {
            let mut m = Mark::new(tool, p, [11, 22, 33], 5);
            assert_eq!(m.points, [p]);
            assert_eq!((m.color, m.width, m.number), ([11, 22, 33], 5, 0));
            assert!(m.text.is_empty() && m.stamp.is_none());
            assert!(!m.bold && !m.plate && !m.filled);
            m.points.push(Point::new(2, 1));
            let mut buf = [17; 3 * 3 * 4];
            m.draw(&mut buf, 3, 3);
            assert_eq!(buf, [17; 3 * 3 * 4]);
        }
    }

    #[test]
    fn line_joins_only_endpoints_without_arrow_wings() {
        let mut m = mark(Tool::Line, (1, 4), (19, 4));
        m.points.insert(1, Point::new(10, 0));
        let mut buf = [0; 21 * 9 * 4];
        m.draw(&mut buf, 21, 9);
        for y in 0..9 {
            for x in 0..21 {
                let expected = if y == 4 && (1..=19).contains(&x) {
                    COLOR
                } else {
                    [0; 4]
                };
                assert_eq!(pixel(&buf, 21, x, y), expected);
            }
        }
    }

    #[test]
    fn filled_shapes_have_no_extra_outline_and_keep_geometry_when_clipped() {
        for tool in [Tool::Rectangle, Tool::Ellipse] {
            let mut m = mark(tool, (11, 9), (1, 1));
            m.filled = true;
            m.width = 20;
            let mut large = [0; 13 * 11 * 4];
            m.draw(&mut large, 13, 11);
            assert_eq!(pixel(&large, 13, 6, 5), COLOR);
            assert_eq!(pixel(&large, 13, 6, 0), [0; 4]);
            assert_eq!(pixel(&large, 13, 12, 5), [0; 4]);
            if tool == Tool::Ellipse {
                assert_eq!(pixel(&large, 13, 1, 1), [0; 4]);
                assert!((1..250).contains(&pixel(&large, 13, 5, 1)[2]));
            } else {
                assert_eq!(pixel(&large, 13, 1, 1), COLOR);
            }
            for p in &mut m.points {
                p.x -= 4;
                p.y -= 3;
            }
            let mut small = [0; 8 * 7 * 4];
            m.draw(&mut small, 8, 7);
            for y in 0..7 {
                for x in 0..8 {
                    assert_eq!(pixel(&small, 8, x, y), pixel(&large, 13, x + 4, y + 3));
                }
            }
        }
    }

    #[test]
    fn redaction_replaces_every_channel_inclusive_and_clipped() {
        let mut buf = [53; 5 * 4 * 4];
        let mut m = mark(Tool::Redact, (2, 1), (-5, 7));
        m.width = u32::MAX;
        m.draw(&mut buf, 5, 4);
        for y in 0..4 {
            for x in 0..5 {
                let expected = if x <= 2 && y >= 1 { COLOR } else { [53; 4] };
                assert_eq!(pixel(&buf, 5, x, y), expected);
            }
        }
        mark(Tool::Redact, (4, 3), (4, 3)).draw(&mut buf, 5, 4);
        assert_eq!(pixel(&buf, 5, 4, 3), COLOR);
        assert_eq!(pixel(&buf, 5, 3, 3), [53; 4]);
    }

    #[test]
    fn pen_uses_all_points_and_smooths_joins_once() {
        let mut m = mark(Tool::Pen, (1, 1), (6, 1));
        m.width = 2;
        m.points.push(Point::new(6, 6));
        let mut buf = [0; 8 * 8 * 4];
        m.draw(&mut buf, 8, 8);
        assert_eq!(pixel(&buf, 8, 3, 1), COLOR);
        assert_eq!(pixel(&buf, 8, 6, 4), COLOR);
        assert_eq!(pixel(&buf, 8, 3, 3), [0; 4]);
        assert_eq!(pixel(&buf, 8, 3, 2), [9, 46, 125, 255]);
        let mut repeated = [0; 8 * 8 * 4];
        m.points.extend([Point::new(6, 1), Point::new(1, 1)]);
        m.draw(&mut repeated, 8, 8);
        assert_eq!(repeated, buf);
    }

    #[test]
    fn arrow_points_toward_last_point() {
        let mut buf = [0; 40 * 15 * 4];
        mark(Tool::Arrow, (2, 7), (36, 7)).draw(&mut buf, 40, 15);
        assert_eq!(pixel(&buf, 40, 36, 7), COLOR);
        assert_eq!(pixel(&buf, 40, 2, 7), COLOR);
        assert_ne!(pixel(&buf, 40, 27, 2), [0; 4]);
        assert_ne!(pixel(&buf, 40, 27, 12), [0; 4]);
        assert_eq!(pixel(&buf, 40, 11, 2), [0; 4]);
    }

    #[test]
    fn rectangle_and_ellipse_leave_interior_untouched() {
        for tool in [Tool::Rectangle, Tool::Ellipse] {
            let mut buf = [0; 21 * 13 * 4];
            mark(tool, (19, 1), (1, 11)).draw(&mut buf, 21, 13);
            assert_eq!(pixel(&buf, 21, 10, 6), [0; 4]);
            for (x, y) in [(1, 6), (19, 6), (10, 1), (10, 11)] {
                assert_eq!(pixel(&buf, 21, x, y), COLOR);
            }
            let corner = if tool == Tool::Rectangle {
                COLOR
            } else {
                [0; 4]
            };
            assert_eq!(pixel(&buf, 21, 1, 1), corner);
        }
    }

    #[test]
    fn tiny_shapes_and_empty_or_short_buffers() {
        for tool in TOOLS {
            let mut m = mark(tool, (0, 0), (1, 1));
            let mut buf = [12; 8];
            m.draw(&mut buf, 2, 2);
            m.draw(&mut buf, 0, 0);
            m.draw(&mut buf, u32::MAX, u32::MAX);
            assert_eq!(buf, [12; 8]);
            m.points.truncate(1);
            m.width = 0;
            m.draw(&mut buf, 1, 1);
            assert_eq!(buf[..4], COLOR);
            assert_eq!(buf[4..], [12; 4]);
            m.points.clear();
            m.draw(&mut buf[4..], 1, 1);
            assert_eq!(buf[4..], [12; 4]);
        }
    }

    #[test]
    fn outside_coordinates_neither_wrap_nor_paint_the_nearest_edge() {
        let mut buf = [0; 4 * 4 * 4];
        for tool in TOOLS {
            mark(tool, (-25, -14), (-9, -5)).draw(&mut buf, 4, 4);
            mark(tool, (11, 12), (29, 22)).draw(&mut buf, 4, 4);
        }
        assert_eq!(buf, [0; 4 * 4 * 4]);
        let m = mark(Tool::Pen, (i32::MIN, i32::MIN), (i32::MAX, i32::MAX));
        m.draw(&mut buf, 4, 4);
        for i in 0..4 {
            assert_eq!(pixel(&buf, 4, i, i), COLOR);
        }
    }

    #[test]
    fn clipping_preserves_stroke_geometry() {
        for tool in TOOLS {
            let mut large = [0; 22 * 22 * 4];
            let mut small = [0; 10 * 10 * 4];
            let mut m = mark(tool, (4, 14), (18, 3));
            m.width = 3;
            m.draw(&mut large, 22, 22);
            for p in &mut m.points {
                p.x -= 6;
                p.y -= 6;
            }
            m.draw(&mut small, 10, 10);
            for y in 0..10 {
                for x in 0..10 {
                    assert_eq!(pixel(&small, 10, x, y), pixel(&large, 22, x + 6, y + 6));
                }
            }
        }
    }
}
