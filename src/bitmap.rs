//! Images stay in memory, top-down in BGRA order, with opaque alpha.
//! Crop and annotation coordinates are physical pixels in the original image.

use crate::ink::Point;

pub const TEXTURE_LIMIT: u32 = 16_384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    /// Both pointer positions denote pixel centers. Include the last pixel so
    /// dragging to the very edge can capture the last row and column.
    pub fn between(a: Point, b: Point, width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
            return None;
        }
        let x = a.x.min(b.x).max(0);
        let y = a.y.min(b.y).max(0);
        let right = a.x.max(b.x).min(width as i32 - 1);
        let bottom = a.y.max(b.y).min(height as i32 - 1);
        if right < x || bottom < y {
            return None;
        }
        Some(Self {
            x: x as u32,
            y: y as u32,
            width: (right - x + 1) as u32,
            height: (bottom - y + 1) as u32,
        })
    }
}

impl Bitmap {
    fn validate(&self) -> Result<(), String> {
        let bytes = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4));
        if self.width == 0
            || self.height == 0
            || self.width > i32::MAX as u32
            || self.height > i32::MAX as u32
            || bytes != Some(self.pixels.len())
        {
            return Err(tr!(
                "Повреждены данные снимка.",
                "The screenshot data is damaged."
            )
            .into());
        }
        Ok(())
    }

    pub fn crop(&self, area: Region) -> Result<Self, String> {
        self.validate()?;
        if area.width == 0
            || area.height == 0
            || area.x >= self.width
            || area.y >= self.height
            || area.width > self.width - area.x
            || area.height > self.height - area.y
        {
            return Err(tr!(
                "Область выходит за границы снимка.",
                "The selection extends beyond the screenshot."
            )
            .into());
        }
        let stride = self.width as usize * 4;
        let width_bytes = area.width as usize * 4;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(width_bytes * area.height as usize)
            .map_err(|_| {
                tr!(
                    "Недостаточно памяти для выделенной области.",
                    "Not enough memory for the selected area."
                )
            })?;
        for y in area.y..area.y + area.height {
            let from = y as usize * stride + area.x as usize * 4;
            pixels.extend_from_slice(&self.pixels[from..from + width_bytes]);
        }
        Ok(Self {
            pixels,
            width: area.width,
            height: area.height,
        })
    }

    /// The public GPUI image decoder accepts encoded images. A BMP file header
    /// plus a top-down DIB lets it consume our pixels without PNG compression
    /// or any additional image library. This buffer is never written to disk.
    pub fn display_bytes(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        // A virtual desktop can exceed the D3D11 atlas limit. Only shrink the
        // display copy, keeping the full-resolution image for drawing/export.
        if self.width.max(self.height) > TEXTURE_LIMIT {
            return self.preview_copy(TEXTURE_LIMIT / 2)?.display_bytes();
        }
        let size = u32::try_from(self.pixels.len())
            .ok()
            .and_then(|n| n.checked_add(54))
            .ok_or_else(|| {
                tr!(
                    "Изображение слишком велико для предпросмотра.",
                    "This image is too large to preview."
                )
            })?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size as usize).map_err(|_| {
            tr!(
                "Недостаточно памяти для предпросмотра.",
                "Not enough memory to preview the image."
            )
        })?;
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&54u32.to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&(-(self.height as i32)).to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]); // BI_RGB
        bytes.extend_from_slice(&(size - 54).to_le_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(&self.pixels);
        Ok(bytes)
    }

    fn preview_copy(&self, longest: u32) -> Result<Self, String> {
        let step = self.width.max(self.height).div_ceil(longest);
        let width = self.width.div_ceil(step);
        let height = self.height.div_ceil(step);
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(width as usize * height as usize * 4)
            .map_err(|_| {
                tr!(
                    "Недостаточно памяти для уменьшенного предпросмотра.",
                    "Not enough memory to create a smaller preview."
                )
            })?;
        // Average each source block so thin strokes do not fall between samples.
        for by in (0..self.height).step_by(step as usize) {
            for bx in (0..self.width).step_by(step as usize) {
                let mut sum = [0_u64; 3];
                let right = (bx + step).min(self.width);
                let bottom = (by + step).min(self.height);
                for y in by..bottom {
                    let start = (y as usize * self.width as usize + bx as usize) * 4;
                    let end = start + (right - bx) as usize * 4;
                    for pixel in self.pixels[start..end].chunks_exact(4) {
                        for k in 0..3 {
                            sum[k] += pixel[k] as u64;
                        }
                    }
                }
                let count = u64::from(right - bx) * u64::from(bottom - by);
                pixels.extend(sum.map(|value| ((value + count / 2) / count) as u8));
                pixels.push(255);
            }
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    #[cfg(test)]
    pub fn sample(width: u32, height: u32) -> Self {
        let pixels = (0..height)
            .flat_map(|y| (0..width).flat_map(move |x| [x as u8, y as u8, 77, 255]))
            .collect();
        Self {
            width,
            height,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_is_symmetric_and_includes_edges() {
        let bmp = Bitmap::sample(7, 5);
        let a = Point::new(6, 4);
        let b = Point::new(3, 1);
        let area = Region::between(a, b, 7, 5).unwrap();
        assert_eq!(Region::between(b, a, 7, 5), Some(area));
        let cropped = bmp.crop(area).unwrap();
        assert_eq!((cropped.width, cropped.height), (4, 4));
        assert_eq!(cropped.pixels.len(), 64);
        assert_eq!(&cropped.pixels[..4], &[3, 1, 77, 255]);
        assert_eq!(&cropped.pixels[60..], &[6, 4, 77, 255]);
    }

    #[test]
    fn clipped_and_invalid_regions_cannot_leak_adjacent_pixels() {
        let mut bmp = Bitmap::sample(3, 2);
        let area = Region::between(Point::new(-8, -3), Point::new(4, 5), 3, 2).unwrap();
        assert_eq!(bmp.crop(area).unwrap(), bmp);
        assert!(Region::between(Point::new(-7, 0), Point::new(-1, 0), 3, 2).is_none());
        for width in [0, 4, u32::MAX] {
            assert!(bmp.crop(Region { width, ..area }).is_err());
        }
        bmp.pixels.pop();
        assert!(bmp.crop(area).is_err());
        assert!(bmp.display_bytes().is_err());
    }

    #[test]
    fn wide_desktop_is_reduced_for_display_only() {
        let bitmap = Bitmap::sample(TEXTURE_LIMIT + 1, 4);
        let preview = bitmap.display_bytes().unwrap();
        let w = u32::from_le_bytes(preview[18..22].try_into().unwrap());
        assert_eq!(w, (TEXTURE_LIMIT + 1).div_ceil(3));
        assert_eq!(&preview[54..58], &[1, 1, 77, 255]);
        // Last block spans x=16383,16384 (blue values 255,0) on row 3.
        assert_eq!(&preview[preview.len() - 4..], &[128, 3, 77, 255]);
        assert_eq!(bitmap.width, TEXTURE_LIMIT + 1);
        assert_eq!(bitmap.pixels.len(), (TEXTURE_LIMIT as usize + 1) * 16);
    }

    #[test]
    fn bmp_has_top_down_rows_and_no_disk_header_in_pixels() {
        let bmp = Bitmap::sample(2, 3);
        let bytes = bmp.display_bytes().unwrap();
        assert_eq!(bytes.len(), 54 + 24);
        assert_eq!(&bytes[22..26], &(-3i32).to_le_bytes());
        assert_eq!(&bytes[54..], &bmp.pixels);
    }
}
