//! Offscreen GDI glyph masks. A stamp is BGRA with *straight* alpha.
//! Inputs use RGB. Coverage comes from white glyphs on black, never from
//! the undefined fourth byte of a GDI pixel.

use crate::bitmap::Bitmap;
use std::{ffi::c_void, ptr, slice};

const MAX_UNITS: usize = 4096;
const MAX_SIDE: u32 = 16_000;
const MAX_PIXELS: usize = 4 * 1024 * 1024;

fn too_large() -> &'static str {
    tr!(
        "Слишком большая подпись. Уменьшите шрифт или сократите текст.",
        "The label is too large. Use a smaller font or shorten the text."
    )
}

fn too_narrow() -> &'static str {
    tr!(
        "Подпись не помещается по ширине. Уменьшите шрифт.",
        "The label is too wide. Use a smaller font."
    )
}

fn too_high() -> &'static str {
    tr!(
        "Подпись не помещается по высоте. Уменьшите шрифт или сократите текст.",
        "The label is too tall. Use a smaller font or shorten the text."
    )
}

fn gdi_error() -> &'static str {
    tr!(
        "Windows не удалось отрисовать подпись.",
        "Windows couldn't render the label."
    )
}

fn memory_error() -> &'static str {
    tr!(
        "Недостаточно памяти для подписи.",
        "Not enough memory to render the label."
    )
}

#[repr(C)]
#[derive(Default)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Default)]
struct DibHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    image_size: u32,
    x_ppm: i32,
    y_ppm: i32,
    colors_used: u32,
    colors_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: DibHeader,
    colors: [u32; 1],
}

const _: [(); 44] = [(); std::mem::size_of::<BitmapInfo>()];

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: isize) -> isize;
    fn DeleteDC(dc: isize) -> i32;
    fn SelectObject(dc: isize, object: isize) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn CreateDIBSection(
        dc: isize,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: isize,
        offset: u32,
    ) -> isize;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        output_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> isize;
    fn GetTextExtentExPointW(
        dc: isize,
        text: *const u16,
        len: i32,
        max_width: i32,
        fit: *mut i32,
        extents: *mut i32,
        size: *mut Size,
    ) -> i32;
    fn SetTextColor(dc: isize, color: u32) -> u32;
    fn SetBkColor(dc: isize, color: u32) -> u32;
    fn SetBkMode(dc: isize, mode: i32) -> i32;
    fn TextOutW(dc: isize, x: i32, y: i32, text: *const u16, len: i32) -> i32;
    fn GdiFlush() -> i32;
}

struct Dc(isize);

impl Drop for Dc {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

// Each selection borrows its DC and owns exactly one GDI object. The
// previous stock object must be restored before freeing our object.
struct Selection<'a> {
    dc: &'a Dc,
    object: isize,
    previous: isize,
}

impl Drop for Selection<'_> {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc.0, self.previous);
            DeleteObject(self.object);
        }
    }
}

impl Dc {
    fn new() -> Result<Self, String> {
        let dc = unsafe { CreateCompatibleDC(0) };
        if dc == 0 {
            return Err(gdi_error().into());
        }
        Ok(Self(dc))
    }

    fn select(&self, object: isize) -> Result<Selection<'_>, String> {
        if object == 0 {
            return Err(gdi_error().into());
        }
        let previous = unsafe { SelectObject(self.0, object) };
        if previous == 0 || previous == -1 {
            unsafe { DeleteObject(object) };
            return Err(gdi_error().into());
        }
        Ok(Selection {
            dc: self,
            object,
            previous,
        })
    }

    fn font(&self, height: u32, bold: bool) -> Result<Selection<'_>, String> {
        const ANTIALIASED_QUALITY: u32 = 4;
        const OUT_TT_ONLY_PRECIS: u32 = 7;
        let face: Vec<_> = "Segoe UI\0".encode_utf16().collect();
        let font = unsafe {
            CreateFontW(
                -(height as i32),
                0,
                0,
                0,
                if bold { 700 } else { 400 },
                0,
                0,
                0,
                0,
                OUT_TT_ONLY_PRECIS,
                0,
                ANTIALIASED_QUALITY,
                0,
                face.as_ptr(),
            )
        };
        self.select(font)
    }

    fn measure(&self, units: &[u16], width: u32) -> Result<(Size, usize), String> {
        let mut size = Size::default();
        let mut fit = 0;
        let ok = unsafe {
            GetTextExtentExPointW(
                self.0,
                units.as_ptr(),
                units.len() as i32,
                width as i32,
                &mut fit,
                ptr::null_mut(),
                &mut size,
            )
        };
        if ok == 0 || size.cx < 0 || size.cy <= 0 || fit < 0 || fit as usize > units.len() {
            return Err(gdi_error().into());
        }
        Ok((size, fit as usize))
    }

    // The mask is sampled at either native resolution or 2x2 supersampling.
    // At 2x the largest temporary DIB is 64 MiB. It is released before
    // allocating the outline and final stamp.
    fn mask(&self, layout: &Layout<'_>, scale: u32) -> Result<Mask, String> {
        const TRANSPARENT: i32 = 1;
        debug_assert!(matches!(scale, 1 | 2));
        let width = layout.width.div_ceil(scale);
        let height = layout.height.div_ceil(scale);
        let count = checked_area(width, height)?;
        let w = width * scale;
        let h = height * scale;
        let info = BitmapInfo {
            header: DibHeader {
                size: 40,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                ..DibHeader::default()
            },
            colors: [0],
        };
        let mut raw = ptr::null_mut();
        let dib = unsafe { CreateDIBSection(self.0, &info, 0, &mut raw, 0, 0) };
        let _section = self.select(dib)?;
        if raw.is_null() {
            return Err(memory_error().into());
        }
        let len = (w * h * 4) as usize;
        let bytes = raw.cast::<u8>();
        // The freshly created top-down BI_RGB surface has exactly w*4 bytes
        // per row. No drawing commands are pending for this surface yet.
        unsafe {
            ptr::write_bytes(bytes, 0, len);
            if SetTextColor(self.0, 0x00ff_ffff) == u32::MAX
                || SetBkColor(self.0, 0) == u32::MAX
                || SetBkMode(self.0, TRANSPARENT) == 0
            {
                return Err(gdi_error().into());
            }
            for (index, line) in layout.lines.iter().enumerate() {
                let y = layout.top + layout.pitch * index as u32;
                if !line.is_empty()
                    && TextOutW(
                        self.0,
                        layout.left as i32,
                        y as i32,
                        line.as_ptr(),
                        line.len() as i32,
                    ) == 0
                {
                    return Err(gdi_error().into());
                }
            }
            if GdiFlush() == 0 {
                return Err(gdi_error().into());
            }
        }
        // GDI is idle and the selected DIB stays alive through this read.
        let data = unsafe { slice::from_raw_parts(bytes, len) };
        let mut alpha = Vec::new();
        alpha.try_reserve_exact(count).map_err(|_| memory_error())?;
        let stride = w as usize * 4;
        for rows in data.chunks_exact(stride * scale as usize) {
            for x in (0..stride).step_by(4 * scale as usize) {
                // Grayscale only, including any fallback glyphs.
                let gray =
                    |p: usize| (rows[p] as u16 + rows[p + 1] as u16 + rows[p + 2] as u16 + 1) / 3;
                let coverage = if scale == 2 {
                    (gray(x) + gray(x + 4) + gray(x + stride) + gray(x + stride + 4) + 2) / 4
                } else {
                    gray(x)
                };
                alpha.push(coverage as u8);
            }
        }
        if !alpha.iter().any(|&a| a > 0) {
            return Err(tr!(
                "В подписи нет видимых символов.",
                "The label has no visible characters."
            )
            .into());
        }
        Ok(Mask {
            width,
            height,
            alpha,
        })
    }
}

fn checked_area(width: u32, height: u32) -> Result<usize, String> {
    let area = u64::from(width) * u64::from(height);
    if area == 0 || area > MAX_PIXELS as u64 || width.max(height) > MAX_SIDE {
        return Err(too_large().into());
    }
    Ok(area as usize)
}

struct Mask {
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

struct Layout<'a> {
    lines: Vec<&'a [u16]>,
    left: u32,
    top: u32,
    pitch: u32,
    width: u32,
    height: u32,
}

// Preserve whitespace, including leading and trailing spaces and empty
// lines. Normalize Windows CRLF as a single break. Keep '&' literal.
fn utf16(value: &str) -> Result<Vec<u16>, String> {
    let mut units = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                units.push(10);
            }
            '\n' | '\u{2028}' | '\u{2029}' => units.push(10),
            '\t' => units.extend([32; 4]),
            c if c.is_control() => {
                return Err(tr!(
                    "Недопустимый управляющий символ в тексте.",
                    "The text contains an unsupported control character."
                )
                .into())
            }
            _ => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
        }
        if units.len() > MAX_UNITS {
            return Err(tr!(
                "Слишком длинная подпись. Допустимо до 4096 единиц UTF-16.",
                "The label exceeds the limit of 4,096 UTF-16 code units."
            )
            .into());
        }
    }
    if value.trim().is_empty() {
        return Err(tr!("Введите текст подписи.", "Enter text for the label.").into());
    }
    Ok(units)
}

// Avoid splitting a surrogate pair, a combining accent or a joined glyph.
fn break_at(line: &[u16], mut fit: usize) -> Result<(usize, usize), String> {
    if fit == line.len() {
        return Ok((fit, fit));
    }
    while fit > 0
        && (matches!(line[fit], 0xdc00..=0xdfff | 0x0300..=0x036f | 0xfe00..=0xfe0f | 0x200d)
            || line[fit - 1] == 0x200d)
    {
        fit -= 1;
    }
    if fit == 0 {
        return Err(too_narrow().into());
    }
    // A single separator becomes the break. Retain any additional spaces.
    if let Some(space) = line[..=fit].iter().rposition(|&u| u == 32) {
        if line[..space].iter().any(|&u| u != 32) {
            return Ok((space, space + 1));
        }
    }
    Ok((fit, fit))
}

fn layout<'a>(
    dc: &Dc,
    units: &'a [u16],
    left: u32,
    top: u32,
    max_width: u32,
    max_height: u32,
) -> Result<Layout<'a>, String> {
    let available = max_width
        .checked_sub(left * 2)
        .filter(|&n| n > 0)
        .ok_or_else(too_narrow)?;
    let (sample, _) = dc.measure(&[77, 103], MAX_SIDE)?;
    let mut pitch = sample.cy as u32;
    let mut lines = Vec::new();
    let mut width = 0;
    for mut rest in units.split(|&v| v == 10) {
        loop {
            let (line, consumed) = if rest.is_empty() {
                (rest, 0)
            } else {
                let (size, fit) = dc.measure(rest, available)?;
                let (end, consumed) = break_at(rest, fit)?;
                let line = &rest[..end];
                let actual = if end == rest.len() {
                    size
                } else {
                    dc.measure(line, available)?.0
                };
                if actual.cx as u32 > available {
                    return Err(too_narrow().into());
                }
                pitch = pitch.max(actual.cy as u32);
                width = width.max(actual.cx as u32);
                (line, consumed)
            };
            lines.push(line);
            let height = pitch * lines.len() as u32 + top * 2;
            if height > max_height {
                return Err(too_high().into());
            }
            rest = &rest[consumed..];
            if rest.is_empty() {
                break;
            }
        }
    }
    let height = pitch * lines.len() as u32 + top * 2;
    Ok(Layout {
        lines,
        left,
        top,
        pitch,
        width: width + left * 2,
        height,
    })
}

// Two chamfer passes grow the antialiased edge by the requested radius.
// The distance unit is 1/256 px. Cost stays linear even for large fonts.
fn outline(mask: &Mask, radius: u32) -> Result<Vec<u16>, String> {
    let mut field = Vec::new();
    field
        .try_reserve_exact(mask.alpha.len())
        .map_err(|_| memory_error())?;
    let extra = (radius * 256) as u16;
    field.extend(
        mask.alpha
            .iter()
            .map(|&a| if a == 0 { 0 } else { extra + u16::from(a) }),
    );
    let w = mask.width as usize;
    for _ in 0..2 {
        for i in 0..field.len() {
            let x = i % w;
            let mut here = field[i];
            if x != 0 {
                here = here.max(field[i - 1].saturating_sub(256));
            }
            if i >= w {
                here = here.max(field[i - w].saturating_sub(256));
                if x != 0 {
                    here = here.max(field[i - w - 1].saturating_sub(362));
                }
                if x + 1 < w {
                    here = here.max(field[i - w + 1].saturating_sub(362));
                }
            }
            field[i] = here;
        }
        field.reverse();
    }
    Ok(field)
}

// Choose the stronger black/white contrast in linear sRGB.
fn contrast(color: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = color.map(|v| {
        let t = f32::from(v) / 255.0;
        if t <= 0.04045 {
            t / 12.92
        } else {
            ((t + 0.055) / 1.055).powf(2.4)
        }
    });
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.179 {
        [0; 3]
    } else {
        [255; 3]
    }
}

fn mix(a: [u8; 3], b: [u8; 3], amount: u8) -> [u8; 3] {
    let t = u16::from(amount);
    std::array::from_fn(|i| ((u16::from(a[i]) * (255 - t) + u16::from(b[i]) * t + 127) / 255) as u8)
}

fn coverage(inset: f32) -> u8 {
    ((inset + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
}

fn stamp(
    width: u32,
    height: u32,
    mut sample: impl FnMut(usize, f32, f32) -> ([u8; 3], u8),
) -> Result<Bitmap, String> {
    let mut pixels = Vec::new();
    let count = checked_area(width, height)?;
    pixels
        .try_reserve_exact(count * 4)
        .map_err(|_| memory_error())?;
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) as usize;
            let ([r, g, b], alpha) = sample(i, x as f32 + 0.5, y as f32 + 0.5);
            let bgra = if alpha == 0 { [0; 4] } else { [b, g, r, alpha] };
            pixels.extend_from_slice(&bgra);
        }
    }
    Ok(Bitmap {
        width,
        height,
        pixels,
    })
}

/// Render a text annotation with either a rounded plate or a contrasting
/// outline. All dimensions refer to pixels in the original screenshot.
pub fn text(
    value: &str,
    size: u32,
    color: [u8; 3],
    bold: bool,
    plate: bool,
    max_width: u32,
    max_height: u32,
) -> Result<Bitmap, String> {
    if !(8..=192).contains(&size) {
        return Err(tr!(
            "Размер шрифта должен быть от 8 до 192 пикселей.",
            "Font size must be between 8 and 192 pixels."
        )
        .into());
    }
    let units = utf16(value)?;
    let stroke = ((size + 9) / 18).clamp(1, 8);
    let (pad_x, pad_y) = if plate {
        (size.div_ceil(3), size.div_ceil(7) + 1)
    } else {
        (stroke + size.div_ceil(10), stroke + 1)
    };
    let mask = {
        let dc = Dc::new()?;
        let _font = dc.font(size * 2, bold)?;
        let lines = layout(
            &dc,
            &units,
            pad_x * 2,
            pad_y * 2,
            max_width.min(MAX_SIDE) * 2,
            max_height.min(MAX_SIDE) * 2,
        )?;
        dc.mask(&lines, 2)?
    };
    let base = contrast(color);
    let border = if plate {
        None
    } else {
        Some(outline(&mask, stroke)?)
    };
    let half_w = mask.width as f32 * 0.5;
    let half_h = mask.height as f32 * 0.5;
    let radius = (size as f32 * 0.25)
        .clamp(3.0, 28.0)
        .min(half_w)
        .min(half_h);
    stamp(mask.width, mask.height, |i, x, y| {
        let alpha = if let Some(border) = &border {
            border[i].min(255) as u8
        } else {
            let dx = ((x - half_w).abs() - half_w + radius).max(0.0);
            let dy = ((y - half_h).abs() - half_h + radius).max(0.0);
            coverage(radius - (dx * dx + dy * dy).sqrt())
        };
        // Glyphs are fully backed by the plate or by the outline. In the
        // translucent fringe the RGB value is the unattenuated base color.
        (mix(base, color, mask.alpha[i]), alpha)
    })
}

impl Mask {
    // Ink bounds exclude left and right font bearings and vertical leading.
    // Centering these keeps e.g. "1" and "88" optically on the same axis.
    fn ink_bounds(&self) -> (f32, f32, f32, f32) {
        let (mut left, mut top) = (self.width, self.height);
        let (mut right, mut bottom) = (0, 0);
        for (y, row) in self.alpha.chunks_exact(self.width as usize).enumerate() {
            if let Some(x) = row.iter().position(|&a| a > 0) {
                left = left.min(x as u32);
                right = right.max(row.iter().rposition(|&a| a > 0).unwrap() as u32 + 1);
                top = top.min(y as u32);
                bottom = y as u32 + 1;
            }
        }
        (
            (left + right) as f32 * 0.5,
            (top + bottom) as f32 * 0.5,
            (right - left) as f32,
            (bottom - top) as f32,
        )
    }

    fn sample_digit(&self, x: f32, y: f32, footprint: f32) -> u8 {
        // Average a 4x4 grid in the original high-resolution mask.
        let mut sum = 0u16;
        for dy in [-0.375, -0.125, 0.125, 0.375] {
            let sy = (y + dy * footprint).floor() as i32;
            if !(0..self.height as i32).contains(&sy) {
                continue;
            }
            for dx in [-0.375, -0.125, 0.125, 0.375] {
                let sx = (x + dx * footprint).floor() as i32;
                if (0..self.width as i32).contains(&sx) {
                    let index = sy as usize * self.width as usize + sx as usize;
                    sum += self.alpha[index] as u16;
                }
            }
        }
        ((sum + 8) / 16) as u8
    }
}

/// Draw the entire marker, including its white and black rings, inside
/// the requested diameter. Four or more digits get a wider capsule.
pub fn step(number: u32, diameter: u32, color: [u8; 3]) -> Result<Bitmap, String> {
    if !(16..=256).contains(&diameter) {
        return Err(tr!(
            "Диаметр метки должен быть от 16 до 256 пикселей.",
            "Marker diameter must be between 16 and 256 pixels."
        )
        .into());
    }
    let units: Vec<_> = number.to_string().encode_utf16().collect();
    let digits = units.len();
    let mask = {
        let dc = Dc::new()?;
        let _font = dc.font(diameter * if digits == 1 { 3 } else { 2 }, true)?;
        let line = layout(&dc, &units, 8, 8, MAX_SIDE, MAX_SIDE)?;
        dc.mask(&line, 1)?
    };
    let (cx, cy, ink_w, ink_h) = mask.ink_bounds();
    let d = diameter as f32;
    let edge = (d * 0.026).max(1.0);
    let rim = (d * 0.043).max(1.0);
    let height_fraction = match digits {
        1 => 0.57,
        2 => 0.45,
        3 => 0.33,
        _ => 0.42,
    };
    let mut scale = height_fraction * d / ink_h;
    let width = if digits <= 3 {
        // The entire glyph rectangle fits inside the colored disk.
        let available = d - 2.0 * (edge + rim) - (0.075 * d).max(1.0);
        scale = scale.min(available / ink_w.hypot(ink_h));
        diameter
    } else {
        (ink_w * scale + d * 0.56).ceil().max(d) as u32
    };
    let foreground = contrast(color);
    let half_w = width as f32 * 0.5;
    let radius = d * 0.5;
    let footprint = scale.recip();
    stamp(width, diameter, |_, x, y| {
        let dx = x - half_w;
        let dy = y - radius;
        let end = (dx.abs() - (half_w - radius)).max(0.0);
        let inset = radius - (end * end + dy * dy).sqrt();
        let alpha = coverage(inset);
        let ring = [coverage(inset - edge); 3];
        let fill = mix(ring, color, coverage(inset - edge - rim));
        if dx.abs() > ink_w * scale * 0.5 + 0.5 || dy.abs() > ink_h * scale * 0.5 + 0.5 {
            return (fill, alpha);
        }
        let digit = mask.sample_digit(cx + dx * footprint, cy + dy * footprint, footprint);
        (mix(fill, foreground, digit), alpha)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(image: &Bitmap, x: u32, y: u32) -> &[u8] {
        let start = ((y * image.width + x) * 4) as usize;
        &image.pixels[start..start + 4]
    }

    #[test]
    fn utf16_preserves_whitespace_and_complete_characters() {
        let units = utf16("  Я & A\tБ\r\n\rВ\nЖ 🐈 ").unwrap();
        let normalized = "  Я & A    Б\n\nВ\nЖ 🐈 ";
        assert_eq!(String::from_utf16(&units).unwrap(), normalized);
        let line = utf16("Я🐈Z").unwrap();
        assert_eq!(line.len(), 4);
        assert_eq!(break_at(&line, 2).unwrap(), (1, 1));
        assert_eq!(break_at(&line, 3).unwrap(), (3, 3));
        assert!(break_at(&line[1..], 1).is_err());
        assert_eq!(break_at(&utf16("Aa\u{0301}Я").unwrap(), 2).unwrap(), (1, 1));
        assert_eq!(break_at(&utf16("ABC DEF").unwrap(), 5).unwrap(), (3, 4));
    }

    #[test]
    fn oversized_empty_and_invalid_inputs_are_rejected() {
        for value in ["", "  \t\n", "a\0b"] {
            assert!(utf16(value).is_err());
        }
        assert!(utf16(&"Я".repeat(MAX_UNITS)).is_ok());
        assert!(utf16(&"🐈".repeat(MAX_UNITS / 2 + 1)).is_err());
        assert!(checked_area(4096, 1024).is_ok());
        assert!(checked_area(4096, 1025).is_err());
        assert!(checked_area(u32::MAX, u32::MAX).is_err());
        for size in [0, 7, 193, u32::MAX] {
            assert!(text("А", size, [0; 3], false, false, 300, 300).is_err());
        }
        for diameter in [0, 15, 257, u32::MAX] {
            assert!(step(1, diameter, [0; 3]).is_err());
        }
    }

    #[test]
    fn both_font_limits_work_and_extreme_bounds_cannot_overflow() {
        for size in [8, 192] {
            let image = text("Ёж", size, [255; 3], false, false, u32::MAX, u32::MAX).unwrap();
            assert!(image.width > size && image.height >= size);
            assert_eq!(
                image.pixels.len(),
                (image.width * image.height * 4) as usize
            );
        }
        assert_eq!(
            text("A", 8, [0; 3], false, true, 80, 0).unwrap_err(),
            too_high()
        );
    }

    #[test]
    fn outline_is_symmetric_and_does_not_wrap_between_rows() {
        let mut mask = Mask {
            width: 7,
            height: 7,
            alpha: vec![0; 49],
        };
        mask.alpha[24] = 255;
        let field = outline(&mask, 1).unwrap();
        assert_eq!(field[24], 511);
        for i in [17, 23, 25, 31] {
            assert_eq!(field[i], 255);
        }
        for i in [16, 18, 30, 32] {
            assert_eq!(field[i], 149);
        }
        mask.alpha.fill(0);
        mask.alpha[6] = 128;
        let field = outline(&mask, 1).unwrap();
        assert_eq!(field[5], 128);
        assert_eq!(field[7], 0);
    }

    #[test]
    fn multiline_wrap_preserves_blank_lines_and_checks_height() {
        let label = |s: &str, w, h| text(s, 24, [51, 74, 90], false, false, w, h);
        let single = label("Съёмка", 800, 120).unwrap();
        let plain = label("Съёмка\nСъёмка", 800, 250).unwrap();
        let spaced = label("Съёмка\r\n\r\nСъёмка", 800, 250).unwrap();
        assert_eq!(plain.width, single.width);
        assert_eq!(spaced.width, single.width);
        assert!(single.height < plain.height && plain.height < spaced.height);
        let wrapped = label("Съёмка Съёмка", single.width, 250).unwrap();
        assert_eq!(wrapped, plain);
        assert!(label("  Съёмка  ", 800, 120).unwrap().width > single.width);
        let long_word = label("WWWWWWWWWW", 70, 800).unwrap();
        assert!(long_word.width <= 70 && long_word.height > single.height);
        assert_eq!(
            label("Съёмка", 800, single.height - 1).unwrap_err(),
            too_high()
        );
        assert_eq!(label("Съёмка", 1, 800).unwrap_err(), too_narrow());
        assert_eq!(
            label("Съёмка Съёмка", single.width, single.height).unwrap_err(),
            too_high()
        );
    }

    #[test]
    fn text_has_contrast_in_both_modes_and_straight_alpha() {
        for plate in [false, true] {
            for color in [[10, 30, 70], [248, 230, 160]] {
                let image = text("Я & ABC", 44, color, true, plate, 800, 250).unwrap();
                let [r, g, b] = color;
                let fg = [b, g, r, 255];
                let base = if r == 10 { 255 } else { 0 };
                let bg = [base, base, base, 255];
                let pixels = image.pixels.chunks_exact(4);
                assert!(pixels.clone().any(|p| p == fg));
                assert!(pixels.clone().any(|p| p == bg));
                assert!(pixels.clone().any(|p| p == [0; 4]));
                assert!(pixels
                    .clone()
                    .any(|p| (1..255).contains(&p[3]) && p[..3] == [base; 3]));
                assert_ne!(
                    image,
                    text("Я & ABC", 44, color, false, plate, 800, 250).unwrap()
                );
            }
        }
        assert_eq!(contrast([0, 255, 0]), [0; 3]);
        assert_eq!(contrast([0, 0, 255]), [255; 3]);
    }

    #[test]
    fn step_uses_side_by_side_rings_and_contrasting_digits() {
        for color in [[14, 33, 75], [255, 224, 120]] {
            let image = step(8, 64, color).unwrap();
            let [r, g, b] = color;
            assert_eq!(at(&image, 0, 0), [0; 4]);
            assert_eq!(&at(&image, 32, 0)[..3], [0; 3]);
            assert!(at(&image, 32, 0)[3] > 220);
            assert_eq!(at(&image, 32, 2), [255; 4]);
            assert_eq!(at(&image, 32, 8), [b, g, r, 255]);
            let digit = if r == 14 { 255 } else { 0 };
            let center = (20..44).flat_map(|y| (20..44).map(move |x| (x, y)));
            let count = center
                .filter(|&(x, y)| at(&image, x, y) == [digit, digit, digit, 255])
                .count();
            assert!(count > 10);
        }
    }

    #[test]
    fn step_extends_into_a_capsule_for_long_numbers_only() {
        for (number, d) in [
            (1, 16),
            (12, 32),
            (123, 16),
            (888, 256),
            (1234, 48),
            (u32::MAX, 16),
        ] {
            let image = step(number, d, [0, 64, 128]).unwrap();
            assert_eq!(image.height, d);
            assert_eq!(
                image.pixels.len(),
                (image.width * image.height * 4) as usize
            );
            if number <= 999 {
                assert_eq!(image.width, d);
            } else {
                assert!(image.width > d);
            }
            assert_eq!(at(&image, 0, 0), [0; 4]);
            assert_eq!(at(&image, image.width - 1, d - 1), [0; 4]);
            assert!(image
                .pixels
                .chunks_exact(4)
                .any(|p| (1..255).contains(&p[3])));
        }
    }
}
