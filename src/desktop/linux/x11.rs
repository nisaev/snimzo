//! One connection for a single root-window read. Never change Xlib's
//! process-wide error handler or the GPUI connection's event selection.
use super::{memory_error, pixel_count, Raw};
use crate::bitmap::Bitmap;
use std::ffi::{c_char, c_int, c_ulong};

const ZPIXMAP: i32 = 2;
const LSB_FIRST: i32 = 0;
const MSB_FIRST: i32 = 1;

// Common prefix of XImage, allocated and destroyed by Xlib. The remaining
// private data and function pointers are never copied or interpreted here.
#[repr(C)]
struct Image {
    width: i32,
    height: i32,
    xoffset: i32,
    format: i32,
    data: *const u8,
    order: i32,
    bitmap_unit: i32,
    bitmap_bit_order: i32,
    bitmap_pad: i32,
    depth: i32,
    stride: i32,
    bpp: i32,
    red: c_ulong,
    green: c_ulong,
    blue: c_ulong,
}

#[link(name = "X11")]
unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> Raw;
    fn XCloseDisplay(display: Raw) -> c_int;
    fn XDefaultScreen(display: Raw) -> c_int;
    fn XRootWindow(display: Raw, screen: c_int) -> c_ulong;
    fn XDisplayWidth(display: Raw, screen: c_int) -> c_int;
    fn XDisplayHeight(display: Raw, screen: c_int) -> c_int;
    fn XGetImage(
        display: Raw,
        drawable: c_ulong,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        planes: c_ulong,
        format: c_int,
    ) -> *mut Image;
    fn XDestroyImage(image: *mut Image) -> c_int;
}

struct Display(Raw);
impl Drop for Display {
    fn drop(&mut self) {
        unsafe {
            XCloseDisplay(self.0);
        }
    }
}

struct Frame(*mut Image);
impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            XDestroyImage(self.0);
        }
    }
}

#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    max: u32,
}

impl Channel {
    fn new(mask: c_ulong, bits: i32) -> Option<Self> {
        let mask = u32::try_from(mask).ok()?;
        if mask == 0 || 32 - mask.leading_zeros() > bits as u32 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        // TrueColor visuals use adjacent bits, including RGB565 and RGB30.
        (max & max.wrapping_add(1) == 0).then_some(Self { shift, max })
    }

    fn read(self, pixel: u32) -> u8 {
        let value = u64::from((pixel >> self.shift) & self.max);
        let max = u64::from(self.max);
        ((value * 255 + max / 2) / max) as u8
    }
}

fn invalid() -> &'static str {
    tr!(
        "Формат экрана X11 не поддерживается.",
        "Unsupported X11 screen format."
    )
}

impl Image {
    fn row_bytes(&self) -> Result<usize, String> {
        if self.xoffset != 0
            || self.format != ZPIXMAP
            || self.width <= 0
            || self.height <= 0
            || !matches!(self.bpp, 16 | 24 | 32)
            || !matches!(self.order, LSB_FIRST | MSB_FIRST)
            || self.red & self.green != 0
            || self.blue & (self.red | self.green) != 0
        {
            return Err(invalid().into());
        }
        let width_bytes = self.width as usize * (self.bpp as usize / 8);
        let stride = usize::try_from(self.stride).map_err(|_| invalid())?;
        if !(width_bytes..=width_bytes + 3).contains(&stride) {
            return Err(invalid().into());
        }
        Ok(width_bytes)
    }

    fn bitmap(&self, bytes: &[u8]) -> Result<Bitmap, String> {
        let row_bytes = self.row_bytes()?;
        let (width, height) = (self.width as u32, self.height as u32);
        let count = pixel_count(width, height)?;
        let stride = self.stride as usize;
        if stride.checked_mul(height as usize) != Some(bytes.len()) {
            return Err(invalid().into());
        }
        let channel = |mask| Channel::new(mask, self.bpp).ok_or_else(invalid);
        let colors = [
            channel(self.blue)?,
            channel(self.green)?,
            channel(self.red)?,
        ];
        let bgr = self.order == LSB_FIRST
            && self.bpp == 32
            && (self.red, self.green, self.blue) == (0xff0000, 0xff00, 0xff);
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count * 4)
            .map_err(|_| memory_error())?;
        for row in bytes.chunks_exact(stride) {
            if bgr {
                for pixel in row[..row_bytes].chunks_exact(4) {
                    pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
                }
                continue;
            }
            for pixel in row[..row_bytes].chunks_exact(self.bpp as usize / 8) {
                let push = |v: u32, b: &u8| (v << 8) | u32::from(*b);
                let value = if self.order == LSB_FIRST {
                    pixel.iter().rev().fold(0, push)
                } else {
                    pixel.iter().fold(0, push)
                };
                pixels.extend_from_slice(&colors.map(|channel| channel.read(value)));
                pixels.push(255);
            }
        }
        Ok(Bitmap {
            width,
            height,
            pixels,
        })
    }
}

pub(super) fn capture() -> Result<Bitmap, String> {
    let display = unsafe { XOpenDisplay(std::ptr::null()) };
    if display.is_null() {
        return Err(tr!(
            "Не удалось подключиться к X11.",
            "Could not connect to X11."
        )
        .into());
    }
    let display = Display(display);
    let (screen, width, height) = unsafe {
        let screen = XDefaultScreen(display.0);
        (
            screen,
            XDisplayWidth(display.0, screen),
            XDisplayHeight(display.0, screen),
        )
    };
    pixel_count(width as u32, height as u32)?;
    let frame = unsafe {
        XGetImage(
            display.0,
            XRootWindow(display.0, screen),
            0,
            0,
            width as u32,
            height as u32,
            c_ulong::MAX,
            ZPIXMAP,
        )
    };
    if frame.is_null() {
        return Err(tr!(
            "Не удалось получить снимок X11.",
            "Could not capture the X11 desktop."
        )
        .into());
    }
    let frame = Frame(frame);
    let image = unsafe { &*frame.0 };
    if image.width != width || image.height != height || image.data.is_null() {
        return Err(invalid().into());
    }
    image.row_bytes()?;
    // The returned ZPixmap owns exactly height scanlines, including padding.
    let len = (image.stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(invalid)?;
    image.bitmap(unsafe { std::slice::from_raw_parts(image.data, len) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_ximage_handles_padding_endianness_and_nonstandard_masks() {
        let mut image = Image {
            width: 1,
            height: 2,
            xoffset: 0,
            format: ZPIXMAP,
            data: std::ptr::null(),
            order: LSB_FIRST,
            bitmap_unit: 32,
            bitmap_bit_order: 0,
            bitmap_pad: 32,
            depth: 16,
            stride: 4,
            bpp: 16,
            red: 0xf800,
            green: 0x7e0,
            blue: 0x1f,
        };
        let expected = [0, 0, 255, 255, 255, 0, 0, 255];
        assert_eq!(
            image.bitmap(&[0, 248, 1, 1, 31, 0, 2, 2]).unwrap().pixels,
            expected
        );
        image.order = MSB_FIRST;
        assert_eq!(
            image.bitmap(&[248, 0, 1, 1, 0, 31, 2, 2]).unwrap().pixels,
            expected
        );
        image.red = image.green;
        assert!(image.bitmap(&[0; 8]).is_err());
        assert_eq!(Channel::new(0x3ff, 32).unwrap().read(512), 128);
        assert!(Channel::new(0x5050, 16).is_none());
    }
}
