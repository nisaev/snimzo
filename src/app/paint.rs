//! Small, resolution-independent strokes for the GPUI toolbar and live draft.
//! The CPU rasterizer is used once per committed mark, never on a mouse move.
use crate::ink::{arrow_head, Mark, Tool};
use gpui::{
    canvas, fill, outline, point, px, rgb, rgba, size, BorderStyle, Bounds, IntoElement,
    PathBuilder, Pixels, Rgba, Styled, Window,
};

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Capture,
    Copy,
    Save,
    SaveAs,
    Select,
    Pen,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Step,
    Highlight,
    Redact,
    Blur,
    Pixelate,
    Spotlight,
    Crop,
    Delete,
    Duplicate,
    Check,
    Up,
    Down,
    Reset,
    Bold,
    Plate,
    Outline,
    Filled,
    Undo,
    Redo,
    Close,
    Minimize,
    Back,
    Minus,
    Plus,
    Fit,
}

impl From<Tool> for Icon {
    fn from(tool: Tool) -> Self {
        match tool {
            Tool::Select => Self::Select,
            Tool::Pen => Self::Pen,
            Tool::Line => Self::Line,
            Tool::Arrow => Self::Arrow,
            Tool::Rectangle => Self::Rectangle,
            Tool::Ellipse => Self::Ellipse,
            Tool::Text => Self::Text,
            Tool::Step => Self::Step,
            Tool::Highlight => Self::Highlight,
            Tool::Redact => Self::Redact,
            Tool::Blur => Self::Blur,
            Tool::Pixelate => Self::Pixelate,
            Tool::Spotlight => Self::Spotlight,
            Tool::Crop => Self::Crop,
        }
    }
}

pub(super) fn icon(which: Icon, color: u32, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let scale = side / 24.;
            let pos = |x: f32, y: f32| {
                point(
                    bounds.origin.x + px(x * scale),
                    bounds.origin.y + px(y * scale),
                )
            };
            let weight = match which {
                Icon::Bold => 3.4,
                Icon::Check | Icon::Text => 2.4,
                _ => 1.95,
            };
            let mut path = PathBuilder::stroke(px(weight * scale));
            let mut lines = |points: &[(f32, f32)]| {
                let Some((&(x, y), rest)) = points.split_first() else {
                    return;
                };
                path.move_to(pos(x, y));
                let closed = rest.strip_suffix(&[(x, y)]);
                for &(x, y) in closed.unwrap_or(rest) {
                    path.line_to(pos(x, y));
                }
                if closed.is_some() {
                    path.close();
                }
            };
            match which {
                Icon::Capture => {
                    for (x, y, dx, dy) in [
                        (3., 3., 5., 5.),
                        (21., 3., -5., 5.),
                        (3., 21., 5., -5.),
                        (21., 21., -5., -5.),
                    ] {
                        lines(&[(x + dx, y), (x, y), (x, y + dy)]);
                    }
                    circle(&mut path, pos(12., 12.), 3.5 * scale, 3.5 * scale);
                }
                Icon::Copy | Icon::Duplicate => {
                    lines(&[(7., 16.), (3., 16.), (3., 3.), (16., 3.), (16., 7.)]);
                    lines(&[(8., 8.), (21., 8.), (21., 21.), (8., 21.), (8., 8.)]);
                    if matches!(which, Icon::Duplicate) {
                        lines(&[(11., 14.5), (18., 14.5)]);
                        lines(&[(14.5, 11.), (14.5, 18.)]);
                    }
                }
                Icon::Save => {
                    lines(&[(12., 2.), (12., 15.)]);
                    lines(&[(6., 9.), (12., 15.), (18., 9.)]);
                    lines(&[(3., 15.), (3., 21.), (21., 21.), (21., 15.)]);
                }
                Icon::SaveAs => {
                    lines(&[
                        (10., 20.),
                        (2., 20.),
                        (2., 4.),
                        (9., 4.),
                        (12., 7.),
                        (22., 7.),
                        (22., 13.),
                    ]);
                    lines(&[(16.5, 11.), (16.5, 21.)]);
                    lines(&[(12., 16.5), (16.5, 21.), (21., 16.5)]);
                }
                Icon::Select => lines(&[
                    (4., 3.),
                    (20., 10.5),
                    (13., 12.5),
                    (18., 19.5),
                    (14.5, 22.),
                    (9.5, 15.),
                    (5., 20.),
                    (4., 3.),
                ]),
                Icon::Pen => {
                    lines(&[
                        (3., 21.),
                        (4.5, 15.),
                        (17., 2.5),
                        (21.5, 7.),
                        (9., 19.5),
                        (3., 21.),
                    ]);
                    lines(&[(14.5, 5.), (19., 9.5)]);
                }
                Icon::Line => {
                    lines(&[(5., 19.), (19., 5.)]);
                    for end in [pos(5., 19.), pos(19., 5.)] {
                        dot(window, end, 5. * scale, rgb(color));
                    }
                }
                Icon::Arrow => {
                    lines(&[(4., 20.), (19., 5.)]);
                    lines(&[(7., 5.), (19., 5.), (19., 17.)]);
                }
                Icon::Rectangle => lines(&[(3., 5.), (21., 5.), (21., 19.), (3., 19.), (3., 5.)]),
                Icon::Ellipse => circle(&mut path, pos(12., 12.), 9. * scale, 8. * scale),
                Icon::Text => {
                    lines(&[(4., 8.), (4., 4.), (20., 4.), (20., 8.)]);
                    lines(&[(12., 4.), (12., 20.)]);
                    lines(&[(8., 20.), (16., 20.)]);
                }
                Icon::Step => {
                    lines(&[(9., 10.), (12., 7.5), (12., 16.5)]);
                    lines(&[(9., 16.5), (15., 16.5)]);
                    circle(&mut path, pos(12., 12.), 9.5 * scale, 9.5 * scale);
                }
                Icon::Highlight => {
                    lines(&[(5., 12.), (15., 2.), (21.5, 8.5), (11.5, 18.5), (5., 12.)]);
                    lines(&[(6.5, 13.5), (3.5, 16.5), (7., 20.), (10., 17.)]);
                    lines(&[(2., 22.), (22., 22.)]);
                }
                Icon::Redact => {
                    lines(&[(3., 5.), (21., 5.), (21., 19.), (3., 19.), (3., 5.)]);
                    lines(&[(3., 12.), (10., 5.)]);
                    lines(&[(3., 19.), (17., 5.)]);
                    lines(&[(10., 19.), (21., 8.)]);
                    lines(&[(17., 19.), (21., 15.)]);
                }
                Icon::Blur => {
                    path.move_to(pos(12., 2.));
                    path.cubic_bezier_to(pos(4.5, 14.), pos(10., 5.), pos(4.5, 10.));
                    path.cubic_bezier_to(pos(12., 21.5), pos(4.5, 18.), pos(8., 21.5));
                    path.cubic_bezier_to(pos(19.5, 14.), pos(16., 21.5), pos(19.5, 18.));
                    path.cubic_bezier_to(pos(12., 2.), pos(19.5, 10.), pos(14., 5.));
                    path.close();
                    path.move_to(pos(8.5, 14.));
                    path.curve_to(pos(12., 17.5), pos(9., 17.));
                }
                Icon::Pixelate => {
                    for row in 0..3 {
                        for col in 0..3 {
                            let x = 2.5 + 6.75 * col as f32;
                            let y = 2.5 + 6.75 * row as f32;
                            let cell = Bounds::from_corners(pos(x, y), pos(x + 5.5, y + 5.5));
                            let mut tint = rgb(color);
                            if (row + col) % 2 != 0 {
                                tint.a = 0.35;
                            }
                            window.paint_quad(fill(cell, tint));
                        }
                    }
                    return;
                }
                Icon::Spotlight => {
                    lines(&[(12., 1.), (12., 8.)]);
                    lines(&[(12., 16.), (12., 23.)]);
                    lines(&[(1., 12.), (8., 12.)]);
                    lines(&[(16., 12.), (23., 12.)]);
                    circle(&mut path, pos(12., 12.), 7.5 * scale, 7.5 * scale);
                }
                Icon::Crop => {
                    lines(&[(6., 1.5), (6., 18.), (22.5, 18.)]);
                    lines(&[(1.5, 6.), (18., 6.), (18., 22.5)]);
                }
                Icon::Delete => {
                    lines(&[(3., 6.), (21., 6.)]);
                    lines(&[(9., 6.), (9., 3.), (15., 3.), (15., 6.)]);
                    lines(&[(5.5, 6.), (6.5, 21.), (17.5, 21.), (18.5, 6.)]);
                    lines(&[(10., 10.), (10., 17.)]);
                    lines(&[(14., 10.), (14., 17.)]);
                }
                Icon::Check => lines(&[(3., 12.), (9.5, 18.5), (21., 5.5)]),
                Icon::Up | Icon::Down => {
                    let sign = if matches!(which, Icon::Up) { 1. } else { -1. };
                    let tip = 12. - 8.5 * sign;
                    lines(&[(5., tip + 7. * sign), (12., tip), (19., tip + 7. * sign)]);
                    lines(&[(12., tip), (12., 24. - tip)]);
                }
                Icon::Reset => {
                    lines(&[(3.5, 3.5), (3.5, 10.), (10., 10.)]);
                    path.move_to(pos(3.5, 10.));
                    path.cubic_bezier_to(pos(12., 3.5), pos(4.5, 6.), pos(8., 3.5));
                    path.cubic_bezier_to(pos(20.5, 12.), pos(17., 3.5), pos(20.5, 7.));
                    path.cubic_bezier_to(pos(12., 20.5), pos(20.5, 17.), pos(17., 20.5));
                    path.curve_to(pos(4., 15.), pos(6., 20.5));
                }
                Icon::Bold => {
                    path.move_to(pos(6.5, 4.));
                    path.line_to(pos(13.5, 4.));
                    path.cubic_bezier_to(pos(13.5, 11.5), pos(19., 4.), pos(19., 11.5));
                    path.cubic_bezier_to(pos(13.5, 20.), pos(20.5, 11.5), pos(20.5, 20.));
                    path.line_to(pos(6.5, 20.));
                    path.close();
                    path.move_to(pos(6.5, 11.5));
                    path.line_to(pos(13.5, 11.5));
                }
                Icon::Plate => {
                    lines(&[(2., 4.), (22., 4.), (22., 20.), (2., 20.), (2., 4.)]);
                    lines(&[(7., 9.), (17., 9.)]);
                    lines(&[(12., 9.), (12., 16.5)]);
                }
                Icon::Outline | Icon::Filled => {
                    let area = Bounds::from_corners(pos(3., 3.), pos(21., 21.));
                    let tile = if matches!(which, Icon::Filled) {
                        fill(area, rgb(color))
                    } else {
                        outline(area, rgb(color), BorderStyle::Solid).border_widths(px(2. * scale))
                    };
                    window.paint_quad(tile.corner_radii(px(3. * scale)));
                    return;
                }
                Icon::Undo | Icon::Redo => {
                    let p = |x, y| {
                        pos(
                            if matches!(which, Icon::Undo) {
                                x
                            } else {
                                24. - x
                            },
                            y,
                        )
                    };
                    path.move_to(p(9., 3.));
                    path.line_to(p(3., 9.));
                    path.line_to(p(9., 15.));
                    path.move_to(p(3., 9.));
                    path.line_to(p(14., 9.));
                    path.cubic_bezier_to(p(20., 20.), p(20., 9.), p(20., 14.));
                }
                Icon::Close => {
                    lines(&[(5., 5.), (19., 19.)]);
                    lines(&[(19., 5.), (5., 19.)]);
                }
                Icon::Minimize => lines(&[(4., 16.), (20., 16.)]),
                Icon::Back => {
                    lines(&[(11., 4.), (3., 12.), (11., 20.)]);
                    lines(&[(3., 12.), (22., 12.)]);
                }
                Icon::Minus | Icon::Plus => {
                    lines(&[(4., 12.), (20., 12.)]);
                    if matches!(which, Icon::Plus) {
                        lines(&[(12., 4.), (12., 20.)]);
                    }
                }
                Icon::Fit => {
                    for (x, y, dx, dy) in [
                        (3., 4., 6., 5.),
                        (21., 4., -6., 5.),
                        (3., 20., 6., -5.),
                        (21., 20., -6., -5.),
                    ] {
                        lines(&[(x + dx, y), (x, y), (x, y + dy)]);
                    }
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(side))
    .flex_none()
}

fn dot(window: &mut Window, center: gpui::Point<Pixels>, diameter: f32, color: Rgba) {
    let d = px(diameter);
    let bounds = Bounds::centered_at(center, size(d, d));
    window.paint_quad(fill(bounds, color).corner_radii(d * 0.5));
}

fn circle(path: &mut PathBuilder, center: gpui::Point<Pixels>, rx: f32, ry: f32) {
    if rx <= 0. || ry <= 0. {
        return;
    }
    let p = |x: f32, y: f32| point(center.x + px(rx * x), center.y + px(ry * y));
    const K: f32 = 0.552_284_8;
    path.move_to(p(1., 0.));
    path.cubic_bezier_to(p(0., 1.), p(1., K), p(K, 1.));
    path.cubic_bezier_to(p(-1., 0.), p(-K, 1.), p(-1., K));
    path.cubic_bezier_to(p(0., -1.), p(-1., -K), p(-K, -1.));
    path.cubic_bezier_to(p(1., 0.), p(K, -1.), p(1., -K));
    path.close();
}

pub(super) fn draft(mark: Mark, width: u32, height: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            draw(&mark, width, height, bounds, window);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn draw(mark: &Mark, w: u32, h: u32, bounds: Bounds<Pixels>, window: &mut Window) {
    let (Some(a), Some(b)) = (mark.points.first(), mark.points.last()) else {
        return;
    };
    if w == 0 || h == 0 || bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
        return;
    }
    let sx = f32::from(bounds.size.width) / w as f32;
    let sy = f32::from(bounds.size.height) / h as f32;
    let p = |x: f32, y: f32| {
        point(
            bounds.origin.x + px((x + 0.5) * sx),
            bounds.origin.y + px((y + 0.5) * sy),
        )
    };
    let [r, g, blue] = mark.color;
    let color = rgb(u32::from_be_bytes([0, r, g, blue]));
    let (x0, y0) = (a.x as f32, a.y as f32);
    let (x1, y1) = (b.x as f32, b.y as f32);
    let (start, end) = (p(x0, y0), p(x1, y1));
    // The points denote pixel centers. A box includes the complete first and
    // last pixels even when the drag runs right-to-left or the view resizes.
    let area = Bounds::from_corners(
        p(x0.min(x1) - 0.5, y0.min(y1) - 0.5),
        p(x0.max(x1) + 0.5, y0.max(y1) + 0.5),
    );
    let opacity = mark.width.clamp(5, 90) as f32 / 100.;
    let line = (mark.width.max(1) as f32 * sx.min(sy)).max(0.75);
    let path = match mark.tool {
        Tool::Select | Tool::Text | Tool::Step => return,
        Tool::Crop | Tool::Spotlight => {
            let selected = area.intersect(&bounds);
            if selected.size.width <= px(0.) || selected.size.height <= px(0.) {
                return;
            }
            let shade = if mark.tool == Tool::Crop {
                rgba(0x061126a0)
            } else {
                Rgba {
                    a: opacity,
                    ..rgb(0)
                }
            };
            for strip in outside(bounds, selected) {
                if strip.size.width > px(0.) && strip.size.height > px(0.) {
                    window.paint_quad(fill(strip, shade));
                }
            }
            if mark.tool == Tool::Crop {
                crop_guides(window, selected);
            }
            return;
        }
        Tool::Blur | Tool::Pixelate => {
            // Use the shader's dashed border instead of tessellating thousands
            // of segments or resampling the captured pixels while dragging.
            window.paint_quad(
                fill(area, rgba(0x53e1ca20))
                    .border_color(rgba(0x071626ce))
                    .border_widths(px(1.75)),
            );
            window.paint_quad(
                outline(area, rgb(0x68f5db), BorderStyle::Dashed).border_widths(px(1.75)),
            );
            return;
        }
        Tool::Highlight => {
            window.paint_quad(fill(
                area,
                Rgba {
                    a: opacity,
                    ..color
                },
            ));
            return;
        }
        Tool::Rectangle if !mark.filled => {
            let rect = Bounds::from_corners(p(x0.min(x1), y0.min(y1)), p(x0.max(x1), y0.max(y1)));
            let radius = px(0.5 * line);
            let outer = rect.dilate(radius);
            let frame = if rect.size.width <= px(line) || rect.size.height <= px(line) {
                fill(outer, color)
            } else {
                outline(outer, color, BorderStyle::Solid).border_widths(px(line))
            };
            window.paint_quad(frame.corner_radii(radius));
            return;
        }
        Tool::Redact | Tool::Rectangle => {
            window.paint_quad(fill(area, color));
            return;
        }
        Tool::Pen => {
            dot(window, start, line, color);
            if mark.points.len() == 1 {
                return;
            }
            let mut path = PathBuilder::stroke(px(line));
            path.move_to(start);
            for q in &mark.points[1..] {
                path.line_to(p(q.x as f32, q.y as f32));
            }
            dot(window, end, line, color);
            path
        }
        Tool::Ellipse if mark.filled => {
            if a.x == b.x || a.y == b.y {
                window.paint_quad(fill(area, color));
                return;
            }
            let mut path = PathBuilder::fill();
            circle(
                &mut path,
                area.center(),
                f32::from(area.size.width) * 0.5,
                f32::from(area.size.height) * 0.5,
            );
            path
        }
        Tool::Ellipse if a.x != b.x && a.y != b.y => {
            let mut path = PathBuilder::stroke(px(line));
            circle(
                &mut path,
                area.center(),
                (x1 - x0).abs() * sx * 0.5,
                (y1 - y0).abs() * sy * 0.5,
            );
            path
        }
        // A collapsed ellipse previews as the same line as the rasterizer.
        Tool::Line | Tool::Arrow | Tool::Ellipse => {
            dot(window, start, line, color);
            if start == end {
                return;
            }
            let mut path = PathBuilder::stroke(px(line));
            path.move_to(start);
            path.line_to(end);
            dot(window, end, line, color);
            if mark.tool == Tool::Arrow {
                if let Some(wings) = arrow_head(a.xy(), b.xy(), mark.width as f64) {
                    for (x, y) in wings {
                        let wing = p(x as f32, y as f32);
                        path.move_to(end);
                        path.line_to(wing);
                        dot(window, wing, line, color);
                    }
                }
            }
            path
        }
    };
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Non-overlapping strips keep the corners at exactly the requested opacity.
fn outside(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> [Bounds<Pixels>; 4] {
    let (left, top, right, bottom) = (outer.left(), outer.top(), outer.right(), outer.bottom());
    let (x, y, x2, y2) = (inner.left(), inner.top(), inner.right(), inner.bottom());
    [
        Bounds::from_corners(point(left, top), point(right, y)),
        Bounds::from_corners(point(left, y2), point(right, bottom)),
        Bounds::from_corners(point(left, y), point(x, y2)),
        Bounds::from_corners(point(x2, y), point(right, y2)),
    ]
}

fn crop_guides(window: &mut Window, area: Bounds<Pixels>) {
    let (w, h) = (area.size.width, area.size.height);
    let (x, y) = (area.left(), area.top());
    let dark = rgba(0x041221b0);
    let light = rgba(0xffffffbd);
    if w >= px(24.) && h >= px(24.) {
        // A light stroke with a thin dark backing is legible on both light
        // documents and dark screenshots. Spacing follows the current bounds.
        for t in [1. / 3., 2. / 3.] {
            let (u, v) = (x + w * t, y + h * t);
            for (shift, tint) in [(px(0.), dark), (px(1.), light)] {
                let vertical = Bounds::new(point(u - shift, y), size(px(1.), h));
                let horizontal = Bounds::new(point(x, v - shift), size(w, px(1.)));
                window.paint_quad(fill(vertical, tint));
                window.paint_quad(fill(horizontal, tint));
            }
        }
    }
    window.paint_quad(outline(area, dark, BorderStyle::Solid).border_widths(px(2.)));
    window.paint_quad(outline(area, rgb(0x53e1ca), BorderStyle::Solid));
    if w >= px(24.) && h >= px(24.) {
        let arm = px(9.);
        let thick = px(2.5);
        for (u, sx) in [(x, x), (area.right() - arm, area.right() - thick)] {
            for (v, sy) in [(y, y), (area.bottom() - arm, area.bottom() - thick)] {
                let horizontal = Bounds::new(point(u, sy), size(arm, thick));
                let vertical = Bounds::new(point(sx, v), size(thick, arm));
                window.paint_quad(fill(horizontal, rgb(0xffffff)));
                window.paint_quad(fill(vertical, rgb(0xffffff)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shade_covers_only_the_outside_once_even_when_panned_or_resized() {
        let area = |b: Bounds<Pixels>| f32::from(b.size.width) * f32::from(b.size.height);
        for zoom in [0.25, 1., 3.5] {
            let p = |x: f32, y: f32| point(px(-32.5 + x * zoom), px(7.25 + y * zoom));
            let outer = Bounds::from_corners(p(0., 0.), p(80., 40.));
            for cutout in [
                outer,
                Bounds::from_corners(p(0., 0.), p(1., 1.)),
                Bounds::from_corners(p(20., 10.), p(60., 30.)),
                Bounds::from_corners(p(31., 29.), p(80., 40.)),
            ] {
                let strips = outside(outer, cutout);
                let mut covered = area(cutout);
                for (i, strip) in strips.iter().enumerate() {
                    assert!(strip.size.width >= px(0.) && strip.size.height >= px(0.));
                    assert!(!strip.intersects(&cutout));
                    assert!(!strips[..i].iter().any(|other| strip.intersects(other)));
                    covered += area(*strip);
                }
                assert_eq!(covered, area(outer));
            }
        }
    }
}
