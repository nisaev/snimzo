//! Shape and wrap with Core Text. Coverage is a top-down, tightly packed A8
//! plane. The shared label compositor adds outlines, color and padding.
use super::foundation::{Owned, Ref};
use std::{ffi::c_void, ptr};

const MAX_SIDE: u32 = 16_000;
const MAX_AREA: u32 = 4 * 1024 * 1024;

#[repr(C)]
struct Range {
    location: isize,
    length: isize,
}

// CGFloat is double on both x86_64 and arm64 macOS.
#[repr(C)]
#[derive(Default)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[repr(C)]
struct Transform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
unsafe extern "C" {
    fn CFAttributedStringCreate(allocator: Ref, value: Ref, attributes: Ref) -> Ref;
    fn CFStringGetRangeOfComposedCharactersAtIndex(string: Ref, index: isize) -> Range;
}

#[cfg_attr(target_os = "macos", link(name = "CoreText", kind = "framework"))]
unsafe extern "C" {
    static kCTFontAttributeName: Ref;
    fn CTFontCreateUIFontForLanguage(kind: u32, size: f64, language: Ref) -> Ref;
    fn CTFontGetAscent(font: Ref) -> f64;
    fn CTFontGetDescent(font: Ref) -> f64;
    fn CTFontGetLeading(font: Ref) -> f64;
    fn CTTypesetterCreateWithAttributedString(text: Ref) -> Ref;
    fn CTTypesetterSuggestLineBreak(setter: Ref, start: isize, width: f64) -> isize;
    fn CTTypesetterSuggestClusterBreak(setter: Ref, start: isize, width: f64) -> isize;
    fn CTTypesetterCreateLine(setter: Ref, range: Range) -> Ref;
    fn CTLineGetTypographicBounds(
        line: Ref,
        ascent: *mut f64,
        descent: *mut f64,
        leading: *mut f64,
    ) -> f64;
    fn CTLineGetBoundsWithOptions(line: Ref, options: usize) -> Rect;
    fn CTLineDraw(line: Ref, context: Ref);
}

#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
unsafe extern "C" {
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        stride: usize,
        color_space: Ref,
        bitmap_info: u32,
    ) -> Ref;
    fn CGContextSaveGState(context: Ref);
    fn CGContextRestoreGState(context: Ref);
    fn CGContextSetShouldAntialias(context: Ref, enabled: bool);
    fn CGContextSetShouldSmoothFonts(context: Ref, enabled: bool);
    fn CGContextSetTextMatrix(context: Ref, matrix: Transform);
    fn CGContextSetTextPosition(context: Ref, x: f64, y: f64);
    fn CGContextFlush(context: Ref);
}

fn too_large() -> &'static str {
    tr!(
        "Подпись не помещается. Уменьшите шрифт или сократите текст.",
        "The label does not fit. Reduce the font size or shorten the text."
    )
}

#[derive(Clone, Copy, Default)]
struct Vertical {
    ascent: f64,
    descent: f64,
    leading: f64,
}

struct Row {
    line: Option<Owned>,
    x: f64,
    width: u32,
    above: u32,
    below: u32,
    leading: u32,
}

impl Row {
    fn measure(line: Option<Owned>, font: Vertical) -> Result<Self, String> {
        let mut metrics = Vertical::default();
        let mut ink = Rect::default();
        let mut advance = 0.;
        if let Some(line) = &line {
            const USE_GLYPH_PATH_BOUNDS: usize = 1 << 3;
            unsafe {
                advance = CTLineGetTypographicBounds(
                    line.raw(),
                    &mut metrics.ascent,
                    &mut metrics.descent,
                    &mut metrics.leading,
                );
                ink = CTLineGetBoundsWithOptions(line.raw(), USE_GLYPH_PATH_BOUNDS);
            }
        }
        // Spaces have an advance but no path. Empty lines have the normal
        // font height. Combining marks and fallback fonts can overhang both.
        if !(ink.width > 0. && ink.height > 0. && ink.x.is_finite() && ink.y.is_finite()) {
            ink = Rect::default();
        }
        let left = ink.x.min(0.).floor();
        let right = advance.max(ink.x + ink.width).ceil();
        let above = font
            .ascent
            .max(metrics.ascent)
            .max(ink.y + ink.height)
            .ceil();
        let below = font.descent.max(metrics.descent).max(-ink.y).ceil();
        let leading = font.leading.max(metrics.leading).max(0.).ceil();
        if ![above, below, leading]
            .iter()
            .all(|n| (0.0..=f64::from(MAX_SIDE)).contains(n))
            || !advance.is_finite()
            || !(right - left).is_finite()
        {
            return Err(too_large().into());
        }
        Ok(Self {
            line,
            x: -left,
            width: (right - left) as u32,
            above: above as u32,
            below: below as u32,
            leading: leading as u32,
        })
    }
}

struct Typesetter {
    text: Owned,
    setter: Owned,
    font: Vertical,
}

impl Typesetter {
    fn new(text: &str, size: u32, bold: bool) -> Result<Self, String> {
        let text = Owned::string(text)?;
        // kCTFontUIFontSystem / kCTFontUIFontEmphasizedSystem
        let style = if bold { 3 } else { 2 };
        unsafe {
            let face = Owned::take(CTFontCreateUIFontForLanguage(
                style,
                size.into(),
                ptr::null(),
            ))?;
            let font = Vertical {
                ascent: CTFontGetAscent(face.raw()),
                descent: CTFontGetDescent(face.raw()),
                leading: CTFontGetLeading(face.raw()),
            };
            let attrs = Owned::property(kCTFontAttributeName, &face)?;
            let attributed = Owned::take(CFAttributedStringCreate(
                ptr::null(),
                text.raw(),
                attrs.raw(),
            ))?;
            let setter = Owned::take(CTTypesetterCreateWithAttributedString(attributed.raw()))?;
            Ok(Self { text, setter, font })
        }
    }

    // All Core Text ranges are UTF-16 offsets, never Rust byte offsets.
    fn next(&self, start: isize, remaining: isize, width: u32) -> Result<(Row, isize), String> {
        let available = f64::from(width);
        let setter = self.setter.raw();
        let mut count = unsafe { CTTypesetterSuggestLineBreak(setter, start, available) };
        if count <= 0 {
            count = unsafe { CTTypesetterSuggestClusterBreak(setter, start, available) };
        }
        count = count.min(remaining);
        while count > 0 {
            let range = Range {
                location: start,
                length: count,
            };
            let line = unsafe { Owned::take(CTTypesetterCreateLine(setter, range)) }?;
            let row = Row::measure(Some(line), self.font)?;
            if row.width <= width {
                return Ok((row, count));
            }
            // A suggested break can include trailing whitespace or a glyph
            // overhang beyond the advance. Retry at an earlier whole cluster.
            let last = unsafe {
                CFStringGetRangeOfComposedCharactersAtIndex(self.text.raw(), start + count - 1)
            };
            if last.location <= start || last.location >= start + count {
                break;
            }
            let clusters = unsafe { CTTypesetterSuggestClusterBreak(setter, start, available) };
            count = (last.location - start).min(clusters);
        }
        Err(too_large().into())
    }
}

#[derive(Default)]
struct Layout {
    rows: Vec<(Row, u32)>,
    width: u32,
    height: u32,
    leading: u32,
}

impl Layout {
    fn push(&mut self, row: Row, max_height: u32) -> Result<(), String> {
        let baseline = self.height + self.leading + row.above;
        self.width = self.width.max(row.width);
        self.height = baseline + row.below;
        self.leading = row.leading;
        if self.height > max_height || self.width * self.height > MAX_AREA {
            return Err(too_large().into());
        }
        self.rows.push((row, baseline));
        Ok(())
    }

    fn draw(self) -> Result<(u32, u32, Vec<u8>), String> {
        let count = (self.width * self.height) as usize;
        if count == 0 {
            return Err(tr!(
                "В подписи нет видимых символов.",
                "The label has no visible characters."
            )
            .into());
        }
        let mut alpha = Vec::<u8>::new();
        alpha.try_reserve_exact(count).map_err(|_| {
            tr!(
                "Недостаточно памяти для подписи.",
                "Not enough memory to render the label."
            )
        })?;
        alpha.resize(count, 0);
        // The context borrows this allocation only within this block. An
        // alpha-only context needs no color space or subpixel RGB smoothing.
        unsafe {
            const ALPHA_ONLY: u32 = 7;
            let context = Owned::take(CGBitmapContextCreate(
                alpha.as_mut_ptr().cast(),
                self.width as usize,
                self.height as usize,
                8,
                self.width as usize,
                ptr::null(),
                ALPHA_ONLY,
            ))?;
            let ctx = context.raw();
            CGContextSetShouldAntialias(ctx, true);
            CGContextSetShouldSmoothFonts(ctx, false);
            for (row, baseline) in self.rows {
                if let Some(line) = row.line {
                    // Quartz positions text from the bottom. Row zero in
                    // the caller's bitmap remains the top of the label.
                    CGContextSaveGState(ctx);
                    CGContextSetTextMatrix(
                        ctx,
                        Transform {
                            a: 1.,
                            b: 0.,
                            c: 0.,
                            d: 1.,
                            tx: 0.,
                            ty: 0.,
                        },
                    );
                    CGContextSetTextPosition(ctx, row.x, f64::from(self.height - baseline));
                    CTLineDraw(line.raw(), ctx);
                    CGContextRestoreGState(ctx);
                }
            }
            CGContextFlush(ctx);
        }
        Ok((self.width, self.height, alpha))
    }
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
        return Err(too_large().into());
    }
    let setter = Typesetter::new(text, size, bold)?;
    let mut layout = Layout::default();
    let mut start = 0;
    for paragraph in text.split('\n') {
        let mut remaining = paragraph.encode_utf16().count() as isize;
        if remaining == 0 {
            layout.push(Row::measure(None, setter.font)?, max_height.min(MAX_SIDE))?;
        }
        while remaining > 0 {
            let (row, consumed) = setter.next(start, remaining, max_width.min(MAX_SIDE))?;
            layout.push(row, max_height.min(MAX_SIDE))?;
            start += consumed;
            remaining -= consumed;
        }
        start += 1; // explicit LF, including an empty final paragraph
    }
    layout.draw()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_blank_lines_are_preserved_and_masks_are_top_down() {
        let (w, h, first) = text_mask("Привет\n\n", 26, false, 800, 500).unwrap();
        let (w2, h2, last) = text_mask("\n\nПривет", 26, false, 800, 500).unwrap();
        assert_eq!((w, h), (w2, h2));
        assert_eq!(first.len(), (w * h) as usize);
        let middle = first.len() / 2;
        assert!(first[..middle].iter().any(|&v| v != 0));
        assert!(first[middle..].iter().all(|&v| v == 0));
        assert!(last[..middle].iter().all(|&v| v == 0));
        assert!(last[middle..].iter().any(|&v| v != 0));
    }

    #[test]
    fn word_wrap_cluster_wrap_spacing_and_size_limits() {
        let (w, h, _) = text_mask("Word", 24, true, 600, 500).unwrap();
        assert!(text_mask(" Word ", 24, true, 600, 500).unwrap().0 > w);
        let wrapped = text_mask("Word Word", 24, true, w + 9, 500).unwrap();
        assert!(wrapped.0 <= w + 9 && wrapped.1 > h);
        let text = "e\u{301}СнимокСнимокСнимок";
        assert!(text_mask(text, 24, true, 64, 500).unwrap().1 > h);
        assert!(text_mask("W", 24, false, 1, 200).is_err());
        assert!(text_mask(text, 24, true, 64, 10).is_err());
        assert!(text_mask(&"🙂".repeat(2049), 24, true, 400, 400).is_err());
        let (w, h, digits) = text_mask("4294967295", 160, true, 4096, 512).unwrap();
        assert_eq!(digits.len(), (w * h) as usize);
        assert!(digits.iter().any(|&a| a > 0));
    }
}
