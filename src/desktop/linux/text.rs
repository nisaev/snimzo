//! Pango shapes plain UTF-8 and wraps by word, falling back to characters.
//! Cairo draws only coverage into A8. The editor applies colors and effects.
use super::{memory_error, Object, Raw};
use std::ffi::{c_char, c_int};

const PANGO_SCALE: i32 = 1024;
const WRAP_WORD_CHAR: i32 = 2;
const FORMAT_A8: i32 = 2;
const MASK_LIMIT: i64 = 4 * 1024 * 1024;

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
#[repr(C)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[link(name = "pango-1.0")]
unsafe extern "C" {
    fn pango_font_description_new() -> Raw;
    fn pango_font_description_free(font: Raw);
    fn pango_font_description_set_family(font: Raw, family: *const c_char);
    fn pango_font_description_set_weight(font: Raw, weight: c_int);
    fn pango_font_description_set_absolute_size(font: Raw, size: f64);
    fn pango_layout_set_font_description(layout: Raw, font: Raw);
    fn pango_layout_set_width(layout: Raw, width: c_int);
    fn pango_layout_set_wrap(layout: Raw, wrap: c_int);
    fn pango_layout_set_text(layout: Raw, text: *const c_char, len: c_int);
    fn pango_layout_get_pixel_extents(layout: Raw, ink: *mut Rect, logical: *mut Rect);
}

#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: Raw) -> Raw;
    fn pango_cairo_show_layout(cr: Raw, layout: Raw);
}

#[link(name = "cairo")]
unsafe extern "C" {
    fn cairo_image_surface_create(format: c_int, width: c_int, height: c_int) -> Raw;
    fn cairo_image_surface_get_data(surface: Raw) -> *mut u8;
    fn cairo_image_surface_get_stride(surface: Raw) -> c_int;
    fn cairo_surface_flush(surface: Raw);
    fn cairo_surface_status(surface: Raw) -> c_int;
    fn cairo_surface_destroy(surface: Raw);
    fn cairo_create(surface: Raw) -> Raw;
    fn cairo_move_to(cr: Raw, x: f64, y: f64);
    fn cairo_status(cr: Raw) -> c_int;
    fn cairo_destroy(cr: Raw);
}

fn render_error() -> &'static str {
    tr!("Не удалось отрисовать текст.", "Could not render the text.")
}

struct Font(Raw);
impl Drop for Font {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { pango_font_description_free(self.0) }
        }
    }
}

struct Canvas {
    surface: Raw,
    cr: Raw,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Result<Self, String> {
        // Cairo returns non-null error objects even on allocation failure.
        let surface = unsafe { cairo_image_surface_create(FORMAT_A8, width, height) };
        let cr = unsafe { cairo_create(surface) };
        let canvas = Self { surface, cr };
        canvas.check()?;
        Ok(canvas)
    }

    fn check(&self) -> Result<(), String> {
        if unsafe { cairo_status(self.cr) != 0 || cairo_surface_status(self.surface) != 0 } {
            return Err(render_error().into());
        }
        Ok(())
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            cairo_destroy(self.cr);
            cairo_surface_destroy(self.surface);
        }
    }
}

fn bounds(ink: Rect, logical: Rect, max_width: u32, max_height: u32) -> Result<Rect, String> {
    if ink.width <= 0 || ink.height <= 0 {
        return Err(render_error().into());
    }
    // Include overhangs as well as requested spaces and empty lines.
    let x = ink.x.min(logical.x);
    let y = ink.y.min(logical.y);
    let right = |r: Rect| i64::from(r.x) + i64::from(r.width);
    let bottom = |r: Rect| i64::from(r.y) + i64::from(r.height);
    let width = right(ink).max(right(logical)) - i64::from(x);
    let height = bottom(ink).max(bottom(logical)) - i64::from(y);
    if width > i64::from(max_width.min(16_000))
        || height > i64::from(max_height.min(16_000))
        || width * height > MASK_LIMIT
    {
        return Err(tr!(
            "Текст не помещается в область.",
            "The text does not fit in the available area."
        )
        .into());
    }
    Ok(Rect {
        x,
        y,
        width: width as i32,
        height: height as i32,
    })
}

pub fn text_mask(
    text: &str,
    size: u32,
    bold: bool,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    if text.is_empty()
        || text.contains('\0')
        || text.encode_utf16().take(4097).count() > 4096
        || !(8..=192).contains(&size)
        || max_width == 0
        || max_height == 0
    {
        return Err(render_error().into());
    }
    let measure = Canvas::new(1, 1)?;
    let layout =
        unsafe { Object::take(pango_cairo_create_layout(measure.cr)) }.ok_or_else(render_error)?;
    let font = Font(unsafe { pango_font_description_new() });
    if font.0.is_null() {
        return Err(memory_error().into());
    }
    let (mut ink, mut logical) = (Rect::default(), Rect::default());
    unsafe {
        pango_font_description_set_family(font.0, c"Sans".as_ptr());
        pango_font_description_set_weight(font.0, if bold { 700 } else { 400 });
        pango_font_description_set_absolute_size(font.0, f64::from(size) * f64::from(PANGO_SCALE));
        pango_layout_set_font_description(layout.raw(), font.0);
        pango_layout_set_width(layout.raw(), max_width.min(16_000) as i32 * PANGO_SCALE);
        pango_layout_set_wrap(layout.raw(), WRAP_WORD_CHAR);
        pango_layout_set_text(layout.raw(), text.as_ptr().cast(), text.len() as i32);
        pango_layout_get_pixel_extents(layout.raw(), &mut ink, &mut logical);
    }
    let area = bounds(ink, logical, max_width, max_height)?;
    let image = Canvas::new(area.width, area.height)?;
    unsafe {
        cairo_move_to(image.cr, -f64::from(area.x), -f64::from(area.y));
        pango_cairo_show_layout(image.cr, layout.raw());
        cairo_surface_flush(image.surface);
    }
    image.check()?;
    let stride = unsafe { cairo_image_surface_get_stride(image.surface) };
    let data = unsafe { cairo_image_surface_get_data(image.surface) };
    if data.is_null() || stride < area.width {
        return Err(render_error().into());
    }
    let mut alpha = Vec::new();
    alpha
        .try_reserve_exact((area.width * area.height) as usize)
        .map_err(|_| memory_error())?;
    for row in 0..area.height as usize {
        // Include only active bytes. Cairo pads each A8 row to a word boundary.
        alpha.extend_from_slice(unsafe {
            std::slice::from_raw_parts(data.add(row * stride as usize), area.width as usize)
        });
    }
    Ok((area.width as u32, area.height as u32, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_utf8_mask_preserves_blank_lines_and_wraps_words() {
        let (_, one_line, _) = text_mask("Привет", 24, true, 600, 512).unwrap();
        let (width, height, mask) = text_mask("Привет\n\nLinux", 24, true, 600, 512).unwrap();
        assert!(height > one_line * 2);
        assert_eq!(mask.len(), (width * height) as usize);
        assert!(mask.iter().any(|&v| v != 0));
        assert!(mask.contains(&0));
        let (_, wrapped, _) = text_mask("Привет Привет Привет", 24, true, width + 2, 512).unwrap();
        assert!(wrapped > one_line);
        assert!(text_mask("Привет", 24, true, 600, 1).is_err());
    }

    #[test]
    fn ink_overhang_and_blank_lines_fit_or_fail_together() {
        let ink = Rect {
            x: -2,
            y: 1,
            width: 31,
            height: 12,
        };
        let logical = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 48,
        };
        let area = bounds(ink, logical, 42, 48).unwrap();
        assert_eq!(
            area,
            Rect {
                x: -2,
                y: 0,
                width: 42,
                height: 48
            }
        );
        assert!(bounds(ink, logical, 41, 48).is_err());
        assert!(bounds(ink, logical, 42, 47).is_err());
        assert!(bounds(Rect::default(), logical, 42, 48).is_err());
    }
}
