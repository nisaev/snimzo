//! Encode only the flattened pixels. ImageIO never receives the capture file
//! or any of its metadata, thumbnails or editing history.
use super::foundation::{Owned, Ref};
use crate::bitmap::Bitmap;
use std::{ffi::c_void, ptr, slice};

#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
unsafe extern "C" {
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFDataCreateMutable(allocator: Ref, capacity: isize) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: Ref) -> Ref;
}

#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
unsafe extern "C" {
    static kCGColorSpaceSRGB: Ref;
    fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
    fn CGDataProviderCreateWithCFData(data: Ref) -> Ref;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        color_space: Ref,
        bitmap_info: u32,
        provider: Ref,
        decode: *const f64,
        interpolate: bool,
        rendering_intent: i32,
    ) -> Ref;
}

#[cfg_attr(target_os = "macos", link(name = "ImageIO", kind = "framework"))]
unsafe extern "C" {
    static kCGImageDestinationLossyCompressionQuality: Ref;
    fn CGImageDestinationCreateWithData(
        data: *mut c_void,
        image_type: Ref,
        count: usize,
        options: Ref,
    ) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
}

fn image(bitmap: &Bitmap) -> Result<Owned, String> {
    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let bytes = width.checked_mul(height).and_then(|n| n.checked_mul(4));
    if width == 0 || height == 0 || bytes != Some(bitmap.pixels.len()) {
        return Err(tr!(
            "Повреждены данные снимка.",
            "The screenshot data is damaged."
        )
        .into());
    }
    // CGImage may retain its provider. Give it its own CFData instead of
    // allowing a framework cache to keep a pointer into a Rust Vec.
    unsafe {
        let data = Owned::take(CFDataCreate(
            ptr::null(),
            bitmap.pixels.as_ptr(),
            bitmap.pixels.len() as isize,
        ))?;
        let provider = Owned::take(CGDataProviderCreateWithCFData(data.raw()))?;
        let space = Owned::take(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
        // On both supported CPUs, an unassociated XRGB word in little-endian
        // storage is B, G, R, X. The fourth byte is intentionally ignored.
        const BYTE_ORDER_32_LITTLE: u32 = 2 << 12;
        const ALPHA_NONE_SKIP_FIRST: u32 = 6;
        Owned::take(CGImageCreate(
            width,
            height,
            8,
            32,
            width * 4,
            space.raw(),
            BYTE_ORDER_32_LITTLE | ALPHA_NONE_SKIP_FIRST,
            provider.raw(),
            ptr::null(),
            false,
            0,
        ))
    }
}

pub fn jpeg(bitmap: &Bitmap, quality: u32) -> Result<Vec<u8>, String> {
    let error = tr!(
        "Не удалось создать JPEG.",
        "Could not encode the JPEG image."
    );
    let output = unsafe { Owned::take(CFDataCreateMutable(ptr::null(), 0)) }?;
    unsafe {
        let source = image(bitmap)?;
        let format = Owned::string("public.jpeg")?;
        let destination = Owned::take(CGImageDestinationCreateWithData(
            output.raw().cast_mut(),
            format.raw(),
            1,
            ptr::null(),
        ))?;
        let ratio = f64::from(quality.min(100)) / 100.;
        const CF_NUMBER_DOUBLE: isize = 13;
        let number = Owned::take(CFNumberCreate(
            ptr::null(),
            CF_NUMBER_DOUBLE,
            ptr::from_ref(&ratio).cast(),
        ))?;
        let options = Owned::property(kCGImageDestinationLossyCompressionQuality, &number)?;
        CGImageDestinationAddImage(destination.raw(), source.raw(), options.raw());
        if !CGImageDestinationFinalize(destination.raw()) {
            return Err(error.into());
        }
    }
    // The destination is finalized and released. CFData cannot mutate while
    // copying these bytes back to the caller.
    let length = unsafe { CFDataGetLength(output.raw()) };
    let data = unsafe { CFDataGetBytePtr(output.raw()) };
    if length <= 0 || data.is_null() {
        return Err(error.into());
    }
    let mut result = Vec::new();
    result.try_reserve_exact(length as usize).map_err(|_| {
        tr!(
            "Недостаточно памяти для JPEG.",
            "Not enough memory to encode a JPEG image."
        )
    })?;
    result.extend_from_slice(unsafe { slice::from_raw_parts(data, length as usize) });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    unsafe extern "C" {
        fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
        fn CGImageSourceCreateImageAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits: usize,
            stride: usize,
            color_space: Ref,
            bitmap_info: u32,
        ) -> Ref;
        fn CGContextDrawImage(context: Ref, rect: Rect, image: Ref);
    }

    #[test]
    fn jpeg_roundtrip_preserves_red_green_and_row_order() {
        let mut bitmap = Bitmap::sample(32, 32);
        for (i, pixel) in bitmap.pixels.chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(if i < 32 * 16 {
                &[0, 0, 255, 0]
            } else {
                &[0, 255, 0, 0]
            });
        }
        let encoded = jpeg(&bitmap, 95).unwrap();
        let mut rgba = [0u8; 32 * 32 * 4];
        unsafe {
            let data = Owned::take(CFDataCreate(
                ptr::null(),
                encoded.as_ptr(),
                encoded.len() as isize,
            ))
            .unwrap();
            let source = Owned::take(CGImageSourceCreateWithData(data.raw(), ptr::null())).unwrap();
            let decoded = Owned::take(CGImageSourceCreateImageAtIndex(
                source.raw(),
                0,
                ptr::null(),
            ))
            .unwrap();
            let space = Owned::take(CGColorSpaceCreateWithName(kCGColorSpaceSRGB)).unwrap();
            // Read back into a different format, RGBA with premultiplied alpha.
            let context = Owned::take(CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                32,
                32,
                8,
                128,
                space.raw(),
                (4 << 12) | 1,
            ))
            .unwrap();
            CGContextDrawImage(
                context.raw(),
                Rect {
                    x: 0.,
                    y: 0.,
                    width: 32.,
                    height: 32.,
                },
                decoded.raw(),
            );
        }
        let top = &rgba[(4 * 32 + 16) * 4..];
        let bottom = &rgba[(28 * 32 + 16) * 4..];
        assert!(top[0] > 220 && top[1] < 35 && top[2] < 35);
        assert!(bottom[0] < 35 && bottom[1] > 220 && bottom[2] < 35);
    }

    #[test]
    fn jpeg_ignores_alpha_and_rejects_truncated_pixels() {
        let mut bitmap = Bitmap::sample(16, 16);
        let data = jpeg(&bitmap, 92).unwrap();
        assert!(data.starts_with(&[0xff, 0xd8]));
        assert!(data.ends_with(&[0xff, 0xd9]));
        for pixel in bitmap.pixels.chunks_exact_mut(4) {
            pixel[3] = 0;
        }
        assert_eq!(jpeg(&bitmap, 92).unwrap(), data);
        bitmap.pixels.pop();
        assert!(image(&bitmap).is_err());
    }
}
