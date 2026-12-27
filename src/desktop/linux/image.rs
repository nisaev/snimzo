//! JPEG output through GdkPixbuf's system encoder, without a temporary file.
use super::{memory_error, pixel_count, Error, Memory, Object, Raw, MAX_BYTES};
use crate::bitmap::Bitmap;
use std::{
    ffi::{c_char, c_int, CString},
    ptr::{null, null_mut},
};

#[link(name = "gdk_pixbuf-2.0")]
unsafe extern "C" {
    fn gdk_pixbuf_new_from_data(
        pixels: *const u8,
        colorspace: c_int,
        has_alpha: c_int,
        bits_per_sample: c_int,
        width: c_int,
        height: c_int,
        rowstride: c_int,
        destroy: Option<unsafe extern "C" fn(*mut u8, Raw)>,
        data: Raw,
    ) -> Raw;
    fn gdk_pixbuf_save_to_bufferv(
        pixbuf: Raw,
        buffer: *mut Raw,
        length: *mut usize,
        kind: *const c_char,
        keys: *const *const c_char,
        values: *const *const c_char,
        error: *mut Raw,
    ) -> c_int;
}

fn rgb(bitmap: &Bitmap) -> Result<Vec<u8>, String> {
    let count = pixel_count(bitmap.width, bitmap.height)?;
    if bitmap.pixels.len() != count * 4 {
        return Err(tr!(
            "Повреждены данные снимка.",
            "The screenshot data is damaged."
        )
        .into());
    }
    let mut rgb = Vec::new();
    rgb.try_reserve_exact(count * 3)
        .map_err(|_| memory_error())?;
    for pixel in bitmap.pixels.chunks_exact(4) {
        rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    Ok(rgb)
}

pub fn jpeg(bitmap: &Bitmap, quality: u32) -> Result<Vec<u8>, String> {
    let problem = tr!(
        "Не удалось создать JPEG.",
        "Could not encode the JPEG image."
    );
    let quality = CString::new(quality.min(100).to_string()).map_err(|_| problem)?;
    let keys = [c"quality".as_ptr(), null()];
    let values = [quality.as_ptr(), null()];
    // The pixbuf borrows the RGB bytes. Its GObject reference drops first.
    let pixels = rgb(bitmap)?;
    let pixbuf = unsafe {
        Object::take(gdk_pixbuf_new_from_data(
            pixels.as_ptr(),
            0, // GDK_COLORSPACE_RGB
            0,
            8,
            bitmap.width as c_int,
            bitmap.height as c_int,
            (bitmap.width * 3) as c_int,
            None,
            null_mut(),
        ))
    }
    .ok_or(problem)?;
    let mut error = Error::default();
    let mut encoded = Memory(null_mut());
    let mut len = 0;
    let ok = unsafe {
        gdk_pixbuf_save_to_bufferv(
            pixbuf.raw(),
            &mut encoded.0,
            &mut len,
            c"jpeg".as_ptr(),
            keys.as_ptr(),
            values.as_ptr(),
            &mut error.0,
        )
    };
    if ok == 0 || encoded.0.is_null() || !(1..=MAX_BYTES).contains(&len) {
        return Err(error.describe(problem));
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| memory_error())?;
    bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(encoded.0.cast::<u8>(), len) });
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_has_start_and_end_markers_without_touching_a_file() {
        let bitmap = Bitmap {
            width: 3,
            height: 2,
            pixels: [37, 162, 231, 255].repeat(6),
        };
        let bytes = jpeg(&bitmap, 85).unwrap();
        assert!(bytes.starts_with(&[0xff, 0xd8, 0xff]));
        assert!(bytes.ends_with(&[0xff, 0xd9]));
    }

    #[test]
    fn jpeg_input_has_rgb_order_and_no_alpha_channel() {
        let mut bitmap = Bitmap {
            width: 2,
            height: 1,
            pixels: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        assert_eq!(rgb(&bitmap).unwrap(), [3, 2, 1, 7, 6, 5]);
        bitmap.pixels.pop();
        assert!(rgb(&bitmap).is_err());
    }
}
