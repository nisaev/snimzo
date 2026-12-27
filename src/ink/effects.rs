//! Операции над непрозрачным снимком. Размытие и мозаика используют
//! только пиксели выделения. Для полного скрытия данных нужна заливка.

use super::{blend, Bitmap, Point, Region, XY};
use std::ops::Range;

fn spans(clip: Option<Region>) -> Option<(Range<usize>, Range<usize>)> {
    let r = clip?;
    let (x, y) = (r.x as usize, r.y as usize);
    Some((x..x + r.width as usize, y..y + r.height as usize))
}

fn row(data: &mut [u8], w: usize, y: usize, xs: Range<usize>) -> &mut [u8] {
    &mut data[4 * (y * w + xs.start)..4 * (y * w + xs.end)]
}

/// Накладываем штамп с прямой альфой. Смещение может быть отрицательным
/// после перемещения подписи частично за край снимка.
pub(super) fn stamp(data: &mut [u8], w: usize, h: usize, at: Point, stamp: &Bitmap) {
    let (sw, sh) = (stamp.width as usize, stamp.height as usize);
    if sw.checked_mul(sh).and_then(|n| n.checked_mul(4)) != Some(stamp.pixels.len()) {
        return;
    }
    let axis = |origin: i32, source: usize, dest: usize| {
        let src = origin.min(0).unsigned_abs() as usize;
        let dst = origin.max(0) as usize;
        let count = source.saturating_sub(src).min(dest.saturating_sub(dst));
        (src, dst, count)
    };
    let (sx, dx, cols) = axis(at.x, sw, w);
    let (sy, dy, rows) = axis(at.y, sh, h);
    if cols == 0 || rows == 0 {
        return;
    }
    for y in 0..rows {
        let first = ((sy + y) * sw + sx) * 4;
        let source = &stamp.pixels[first..first + cols * 4];
        let target = row(data, w, dy + y, dx..dx + cols);
        for (src, dst) in source.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
            blend(dst, src, src[3] as u32);
        }
    }
}

pub(super) fn fill(data: &mut [u8], w: usize, clip: Option<Region>, pixel: [u8; 4]) {
    let Some((xs, ys)) = spans(clip) else { return };
    // Заменяем все четыре канала до самого края без сглаживания.
    for y in ys {
        for dst in row(data, w, y, xs.clone()).chunks_exact_mut(4) {
            dst.copy_from_slice(&pixel);
        }
    }
}

pub(super) fn ellipse(
    data: &mut [u8],
    w: usize,
    clip: Option<Region>,
    a: XY,
    b: XY,
    pixel: [u8; 4],
) {
    let Some((xs, ys)) = spans(clip) else { return };
    if a.0 == b.0 || a.1 == b.1 {
        return fill(data, w, clip, pixel);
    }
    // Геометрия исходного эллипса не меняется при обрезке. Границы фигуры
    // проходят по внешним краям двух выбранных пикселей.
    let (cx, cy) = ((a.0 + b.0 + 1.0) * 0.5, (a.1 + b.1 + 1.0) * 0.5);
    let (rx, ry) = (
        ((a.0 - b.0).abs() + 1.0) * 0.5,
        ((a.1 - b.1).abs() + 1.0) * 0.5,
    );
    const SAMPLES: usize = 16;
    for y in ys {
        // Интегрируем длину пересечения с пикселем только по краям.
        // Внутреннюю часть строки можно закрасить без сглаживания.
        let widths: [f64; SAMPLES] = std::array::from_fn(|i| {
            let dy = (y as f64 + (i as f64 + 0.5) / SAMPLES as f64 - cy) / ry;
            rx * (1.0 - dy * dy).max(0.0).sqrt()
        });
        let inner = widths.iter().copied().fold(rx, f64::min);
        let outer = widths.iter().copied().fold(0.0, f64::max);
        let left = xs.start.max((cx - outer).floor() as usize);
        let right = xs.end.min((cx + outer).ceil() as usize);
        if left >= right {
            continue;
        }
        for (offset, dst) in row(data, w, y, left..right).chunks_exact_mut(4).enumerate() {
            let x = (left + offset) as f64;
            if x >= cx - inner && x + 1.0 <= cx + inner {
                dst.copy_from_slice(&pixel);
            } else {
                let area: f64 = widths
                    .iter()
                    .map(|r| ((cx + r).min(x + 1.0) - (cx - r).max(x)).max(0.0))
                    .sum();
                let alpha = (area * 255.0 / SAMPLES as f64).round() as u32;
                if alpha != 0 {
                    blend(dst, &pixel, alpha);
                }
            }
        }
    }
}

pub(super) fn highlight(
    data: &mut [u8],
    w: usize,
    clip: Option<Region>,
    pixel: [u8; 4],
    percent: u32,
) {
    let Some((xs, ys)) = spans(clip) else { return };
    let alpha = percent.clamp(5, 90);
    for y in ys {
        for dst in row(data, w, y, xs.clone()).chunks_exact_mut(4) {
            for c in 0..3 {
                let value = dst[c] as u32 * (100 - alpha) + pixel[c] as u32 * alpha;
                dst[c] = ((value + 50) / 100) as u8;
            }
            dst[3] = 255;
        }
    }
}

pub(super) fn spotlight(data: &mut [u8], w: usize, clip: Option<Region>, percent: u32) {
    let Some((xs, ys)) = spans(clip) else { return };
    let light = 100 - percent.clamp(5, 90);
    let darken = |slice: &mut [u8]| {
        for pixel in slice.chunks_exact_mut(4) {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * light + 50) / 100) as u8;
            }
            pixel[3] = 255;
        }
    };
    darken(&mut data[..ys.start * w * 4]);
    darken(&mut data[ys.end * w * 4..]);
    for y in ys {
        darken(row(data, w, y, 0..xs.start));
        darken(row(data, w, y, xs.end..w));
    }
}

pub(super) fn pixelate(data: &mut [u8], w: usize, clip: Option<Region>, size: u32) {
    let Some((xs, ys)) = spans(clip) else { return };
    let size = size.clamp(2, 80) as usize;
    for top in (ys.start..ys.end).step_by(size) {
        let bottom = (top + size).min(ys.end);
        for left in (xs.start..xs.end).step_by(size) {
            let right = (left + size).min(xs.end);
            let mut sum = [0_u32; 3];
            for y in top..bottom {
                for pixel in row(data, w, y, left..right).chunks_exact(4) {
                    for c in 0..3 {
                        sum[c] += pixel[c] as u32;
                    }
                }
            }
            let n = ((right - left) * (bottom - top)) as u32;
            let [b, g, r] = sum.map(|v| ((v + n / 2) / n) as u8);
            for y in top..bottom {
                for dst in row(data, w, y, left..right).chunks_exact_mut(4) {
                    dst.copy_from_slice(&[b, g, r, 255]);
                }
            }
        }
    }
}

/// Два скользящих средних образуют треугольное ядро. Считаем сначала
/// по строкам, затем по столбцам. Нужна память только для одной линии.
pub(super) fn blur(data: &mut [u8], w: usize, clip: Option<Region>, radius: u32) {
    let Some((xs, ys)) = spans(clip) else { return };
    let radius = radius.clamp(2, 48) as usize;
    let mut line = vec![[0u16; 3]; xs.len().max(ys.len()) + 2 * radius];
    if xs.len() > 1 {
        for y in ys.clone() {
            let start = 4 * (y * w + xs.start);
            blur_line(&mut data[start..], 4, xs.len(), radius, &mut line);
        }
    }
    if ys.len() > 1 {
        for x in xs {
            let start = 4 * (ys.start * w + x);
            blur_line(&mut data[start..], 4 * w, ys.len(), radius, &mut line);
        }
    }
}

fn blur_line(data: &mut [u8], stride: usize, n: usize, r: usize, line: &mut [[u16; 3]]) {
    for (i, dst) in line[r..r + n].iter_mut().enumerate() {
        let p = i * stride;
        *dst = [data[p] as u16, data[p + 1] as u16, data[p + 2] as u16];
    }
    // Отражаем края внутри выделения, в том числе если оно уже радиуса.
    for i in 0..r {
        let phase = i % (2 * n);
        let mirror = phase.min(2 * n - 1 - phase);
        line[r - i - 1] = line[r + mirror];
        line[r + n + i] = line[r + n - 1 - mirror];
    }

    // Сумма первого окна не больше 49 * 255. Деление откладываем до конца
    // второго прохода, чтобы не накапливать ошибку округления.
    let mut sum = [0u16; 3];
    for sample in &line[..r] {
        for c in 0..3 {
            sum[c] += sample[c];
        }
    }
    for i in 0..n + r {
        let old = line[i];
        for c in 0..3 {
            sum[c] += line[i + r][c];
            line[i][c] = sum[c];
            sum[c] -= old[c];
        }
    }
    let mut sum = [0u32; 3];
    for sample in &line[..r] {
        for c in 0..3 {
            sum[c] += sample[c] as u32;
        }
    }
    let weight = ((r + 1) * (r + 1)) as u32;
    for i in 0..n {
        let dst = &mut data[i * stride..i * stride + 4];
        for c in 0..3 {
            sum[c] += line[i + r][c] as u32;
            dst[c] = ((sum[c] + weight / 2) / weight) as u8;
            sum[c] -= line[i][c] as u32;
        }
        dst[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Mark, Tool};
    use std::sync::Arc;

    fn effect(tool: Tool, width: u32, start: (i32, i32), end: (i32, i32)) -> Mark {
        let mut m = Mark::new(tool, Point::new(start.0, start.1), [220, 130, 0], width);
        m.points.push(Point::new(end.0, end.1));
        m
    }

    #[test]
    fn stamps_use_straight_alpha_and_the_first_point_as_origin() {
        let mut stamp = Bitmap::sample(3, 3);
        stamp.pixels[16..24].copy_from_slice(&[80, 90, 100, 0, 120, 20, 220, 128]);
        stamp.pixels[28..36].copy_from_slice(&[5, 17, 200, 255, 0, 255, 255, 64]);
        let stamp = Arc::new(stamp);
        for tool in [Tool::Text, Tool::Step] {
            let mut m = effect(tool, 35, (-1, -1), (12, 12));
            m.stamp = Some(stamp.clone());
            let mut buf = [20, 40, 60, 255].repeat(6);
            m.draw(&mut buf, 3, 2);
            assert_eq!(buf[..8], [20, 40, 60, 255, 70, 30, 140, 255]);
            assert_eq!(buf[12..20], [5, 17, 200, 255, 15, 94, 109, 255]);
            assert_eq!(buf[8..12], [20, 40, 60, 255]);
            assert_eq!(buf[20..24], [20, 40, 60, 255]);
            let old = buf.clone();
            m.points[0] = Point::new(2, 1);
            m.draw(&mut buf, 3, 2);
            assert_eq!(buf[..20], old[..20]);
            assert_eq!(buf[20..], stamp.pixels[..4]);
        }
    }

    #[test]
    fn invalid_or_out_of_bounds_stamps_do_nothing() {
        let mut m = effect(Tool::Text, 18, (0, 0), (1, 1));
        m.stamp = Some(Arc::new(Bitmap {
            width: u32::MAX,
            height: u32::MAX,
            pixels: vec![255; 4],
        }));
        let mut buf = [47; 16];
        m.draw(&mut buf, 2, 2);
        m.stamp = Some(Arc::new(Bitmap::sample(2, 2)));
        for x in [i32::MIN, -2, 2, i32::MAX] {
            m.points[0].x = x;
            m.draw(&mut buf, 2, 2);
        }
        assert_eq!(buf, [47; 16]);
    }

    #[test]
    fn highlight_and_spotlight_change_opposite_areas() {
        let base = [40, 90, 120, 255];
        for tool in [Tool::Highlight, Tool::Spotlight] {
            let mut buf = base.repeat(17);
            effect(tool, 25, (2, 2), (1, 1)).draw(&mut buf, 4, 4);
            for (i, pixel) in buf.chunks_exact(4).enumerate() {
                let inside = matches!(i, 5 | 6 | 9 | 10);
                let expected = match (tool, inside) {
                    (Tool::Highlight, true) => [30, 100, 145, 255],
                    (Tool::Spotlight, false) if i < 16 => [30, 68, 90, 255],
                    _ => base,
                };
                assert_eq!(pixel, expected);
            }
        }
    }

    #[test]
    fn mosaic_averages_partial_blocks_at_both_edges() {
        let mut buf = Vec::new();
        for y in 0..5 {
            for x in 0..5 {
                buf.extend([10 * x, 10 * y, x + y, 255]);
            }
        }
        let old = buf.clone();
        effect(Tool::Pixelate, 2, (1, 1), (3, 3)).draw(&mut buf, 5, 5);
        for (i, pixel) in buf.chunks_exact(4).enumerate() {
            let expected = match (i % 5, i / 5) {
                (1..=2, 1..=2) => [15, 15, 3, 255],
                (3, 1..=2) => [30, 15, 5, 255],
                (1..=2, 3) => [15, 30, 5, 255],
                _ => old[i * 4..i * 4 + 4].try_into().unwrap(),
            };
            assert_eq!(pixel, expected);
        }
    }

    #[test]
    fn blur_preserves_the_triangular_kernel_on_each_axis() {
        for (w, h) in [(9, 1), (1, 9)] {
            let mut buf = [0, 0, 0, 255].repeat(9);
            buf[16..20].copy_from_slice(&[225, 90, 9, 255]);
            effect(Tool::Blur, 2, (-4, -4), (12, 12)).draw(&mut buf, w, h);
            for (i, k) in [0, 0, 1, 2, 3, 2, 1, 0, 0].into_iter().enumerate() {
                assert_eq!(buf[4 * i..4 * i + 4], [k * 25, k * 10, k, 255]);
            }
        }
    }

    #[test]
    fn filters_do_not_read_or_write_outside_the_selection() {
        for tool in [Tool::Blur, Tool::Pixelate] {
            let mut buf = [245, 100, 55, 255].repeat(30);
            for i in [8, 9, 14, 15, 20, 21] {
                buf[i * 4..i * 4 + 4].copy_from_slice(&[11, 222, 42, 255]);
            }
            let old = buf.clone();
            effect(tool, u32::MAX, (3, 3), (2, 1)).draw(&mut buf, 6, 5);
            assert_eq!(buf, old);
        }
    }

    #[test]
    fn intensity_radius_and_block_size_are_bounded() {
        for (tool, min, max) in [
            (Tool::Highlight, 5, 90),
            (Tool::Spotlight, 5, 90),
            (Tool::Blur, 2, 48),
            (Tool::Pixelate, 2, 80),
        ] {
            let render = |width| {
                let mut image = Bitmap::sample(93, 7);
                effect(tool, width, (1, 1), (91, 4)).draw(&mut image.pixels, 93, 7);
                image
            };
            assert_eq!(render(0), render(min));
            assert_eq!(render(u32::MAX), render(max));
            assert_ne!(render(min), render(max));
        }
    }
}
