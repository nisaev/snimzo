//! Native glyph rasters on Linux and macOS share the same compositing rules.
//! Colors are RGB on input. Stamps are top-down BGRA with straight alpha.

use crate::bitmap::Bitmap;
use crate::desktop::host;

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

fn memory_error() -> &'static str {
    tr!(
        "Недостаточно памяти для подписи.",
        "Not enough memory to render the label."
    )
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

// Match the editor's limit in UTF-16 code units, even on UTF-8 hosts.
// Leading/trailing spaces, empty lines and literal '&' are significant.
fn normalized(value: &str) -> Result<String, String> {
    let mut result = String::new();
    let mut chars = value.chars().peekable();
    let mut units = 0;
    while let Some(c) = chars.next() {
        let c = match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                '\n'
            }
            '\n' | '\u{2028}' | '\u{2029}' => '\n',
            c if c != '\t' && c.is_control() => {
                return Err(tr!(
                    "Недопустимый управляющий символ в тексте.",
                    "The text contains an unsupported control character."
                )
                .into());
            }
            _ => c,
        };
        if c == '\t' {
            result.push_str("    ");
            units += 4;
        } else {
            result.push(c);
            units += c.len_utf16();
        }
        if units > MAX_UNITS {
            return Err(tr!(
                "Слишком длинная подпись. Допустимо до 4096 единиц UTF-16.",
                "The label exceeds the limit of 4,096 UTF-16 code units."
            )
            .into());
        }
    }
    if result.trim().is_empty() {
        return Err(tr!("Введите текст подписи.", "Enter text for the label.").into());
    }
    Ok(result)
}

impl Mask {
    fn from_host(
        (width, height, alpha): (u32, u32, Vec<u8>),
        max_width: u32,
        max_height: u32,
    ) -> Result<Self, String> {
        if width > max_width {
            return Err(too_narrow().into());
        }
        if height > max_height {
            return Err(too_high().into());
        }
        if checked_area(width, height)? != alpha.len() {
            return Err(tr!(
                "Не удалось получить пиксели подписи.",
                "Could not read the label pixels."
            )
            .into());
        }
        if !alpha.iter().any(|&a| a > 0) {
            return Err(tr!(
                "В подписи нет видимых символов.",
                "The label has no visible characters."
            )
            .into());
        }
        Ok(Self {
            width,
            height,
            alpha,
        })
    }

    fn padded(self, x: u32, y: u32) -> Result<Self, String> {
        let width = self.width + 2 * x;
        let height = self.height + 2 * y;
        let count = checked_area(width, height)?;
        let mut alpha = Vec::new();
        alpha.try_reserve_exact(count).map_err(|_| memory_error())?;
        alpha.resize(count, 0);
        let start = (width * y + x) as usize;
        for (src, dst) in self
            .alpha
            .chunks_exact(self.width as usize)
            .zip(alpha[start..].chunks_mut(width as usize))
        {
            dst[..src.len()].copy_from_slice(src);
        }
        Ok(Self {
            width,
            height,
            alpha,
        })
    }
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
    let value = normalized(value)?;
    let stroke = ((size + 9) / 18).clamp(1, 8);
    let (pad_x, pad_y) = if plate {
        (size.div_ceil(3), size.div_ceil(7) + 1)
    } else {
        (stroke + size.div_ceil(10), stroke + 1)
    };
    let w = max_width
        .min(MAX_SIDE)
        .checked_sub(2 * pad_x)
        .filter(|&n| n != 0)
        .ok_or_else(too_narrow)?;
    let h = max_height
        .min(MAX_SIDE)
        .checked_sub(2 * pad_y)
        .filter(|&n| n != 0)
        .ok_or_else(too_high)?;
    let mask = Mask::from_host(host::text_mask(&value, size, bold, w, h)?, w, h)?;
    paint_text(mask.padded(pad_x, pad_y)?, size, color, plate, stroke)
}

fn paint_text(
    mask: Mask,
    size: u32,
    color: [u8; 3],
    plate: bool,
    stroke: u32,
) -> Result<Bitmap, String> {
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
    let number = number.to_string();
    // A single large, bold mask keeps the glyphs legible even for small steps.
    let mask = Mask::from_host(host::text_mask(&number, 160, true, 4096, 512)?, 4096, 512)?;
    paint_step(mask, number.len(), diameter, color)
}

fn paint_step(mask: Mask, digits: usize, diameter: u32, color: [u8; 3]) -> Result<Bitmap, String> {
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
    fn text_normalization_keeps_blank_lines_and_supplementary_characters() {
        let input = "  Я & A\tБ\r\n\rВ\u{2028}Ж 🐈 ";
        assert_eq!(normalized(input).unwrap(), "  Я & A    Б\n\nВ\nЖ 🐈 ");
        for value in ["", "  \t\n", "a\0b"] {
            assert!(normalized(value).is_err());
        }
        assert!(normalized(&"Я".repeat(MAX_UNITS)).is_ok());
        assert!(normalized(&"🐈".repeat(MAX_UNITS / 2 + 1)).is_err());
        assert!(normalized(&format!("a{}", "\t".repeat(MAX_UNITS / 4))).is_err());
    }

    #[test]
    fn invalid_or_truncated_masks_are_rejected_before_sampling() {
        assert!(Mask::from_host((2, 2, vec![255; 3]), 3, 3).is_err());
        assert!(Mask::from_host((2, 2, vec![0; 4]), 3, 3).is_err());
        assert!(Mask::from_host((0, 0, vec![]), 3, 3).is_err());
        assert!(Mask::from_host((2, 2, vec![255; 4]), 1, 2).is_err());
        assert!(Mask::from_host((2, 2, vec![255; 4]), 2, 1).is_err());
        assert!(checked_area(4096, 1024).is_ok());
        assert!(checked_area(4096, 1025).is_err());
        assert!(checked_area(u32::MAX, u32::MAX).is_err());
        for size in [0, 7, 193, u32::MAX] {
            assert!(text("А", size, [0; 3], false, false, 300, 300).is_err());
        }
        assert!(text("A", 8, [0; 3], false, true, 100, 1).is_err());
        assert!(text("A", 8, [0; 3], false, true, 1, 100).is_err());
        for diameter in [0, 15, 257, u32::MAX] {
            assert!(step(1, diameter, [0; 3]).is_err());
        }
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
    fn padding_and_both_caption_styles_keep_straight_alpha() {
        for color in [[10, 30, 70], [248, 230, 160]] {
            let [r, g, b] = color;
            let base = if r == 10 { 255 } else { 0 };
            for plate in [false, true] {
                let mask = Mask::from_host((2, 2, vec![255, 0, 0, 128]), 2, 2)
                    .unwrap()
                    .padded(6, 5)
                    .unwrap();
                let result = paint_text(mask, 24, color, plate, 1).unwrap();
                assert_eq!((result.width, result.height), (14, 12));
                assert_eq!(at(&result, 6, 5), [b, g, r, 255]);
                assert_eq!(at(&result, 5, 5), [base, base, base, 255]);
                assert_eq!(at(&result, 0, 0), [0; 4]);
                assert!(result
                    .pixels
                    .chunks_exact(4)
                    .any(|p| (1..255).contains(&p[3]) && p[..3] == [base; 3]));
            }
        }
        assert_eq!(contrast([0, 255, 0]), [0; 3]);
        assert_eq!(contrast([0, 0, 255]), [255; 3]);
    }

    #[test]
    fn marker_centers_ink_and_contrasts_on_light_and_dark_backgrounds() {
        for color in [[14, 33, 75], [255, 224, 120]] {
            let [r, g, b] = color;
            // Deliberately asymmetric bearings. Only the ink is centered.
            let glyph = Mask::from_host((12, 12, vec![255; 144]), 12, 12).unwrap();
            let mut glyph = glyph.padded(6, 3).unwrap();
            glyph.alpha.rotate_right(3);
            let image = paint_step(glyph, 1, 64, color).unwrap();
            assert_eq!(at(&image, 0, 0), [0; 4]);
            assert_eq!(&at(&image, 32, 0)[..3], [0; 3]);
            assert_eq!(at(&image, 32, 2), [255; 4]);
            assert_eq!(at(&image, 32, 8), [b, g, r, 255]);
            let digit = if r == 14 { 255 } else { 0 };
            assert_eq!(at(&image, 32, 32), [digit, digit, digit, 255]);
        }
    }

    #[test]
    fn marker_extends_into_a_capsule_for_long_numbers_only() {
        for digits in [1, 2, 3, 4, 10] {
            for d in [16, 48, 256] {
                let w = digits as u32 * 8;
                let glyph = Mask::from_host((w, 12, vec![255; w as usize * 12]), w, 12).unwrap();
                let image = paint_step(glyph, digits, d, [0, 64, 128]).unwrap();
                assert_eq!(image.height, d);
                assert_eq!(
                    image.pixels.len(),
                    (image.width * image.height * 4) as usize
                );
                assert_eq!(image.width == d, digits <= 3);
                assert_eq!(at(&image, 0, 0), [0; 4]);
                assert_eq!(at(&image, image.width - 1, d - 1), [0; 4]);
                assert!(image
                    .pixels
                    .chunks_exact(4)
                    .any(|p| (1..255).contains(&p[3])));
            }
        }
    }
}
