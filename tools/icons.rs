// SPDX-License-Identifier: MIT
//! Rebuild the Snimzo icon set from the repository root with only Rust std.
//! rustc --edition=2021 -O tools/icons.rs -o target/icons.exe
//! target/icons.exe            (write assets)
//! target/icons.exe --check    (compare without writing)

#[path = "../assets/brand.rs"]
mod brand;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::Path;

type Pngs = BTreeMap<usize, Vec<u8>>;

fn main() -> io::Result<()> {
    let check = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err(io::Error::other("usage: icons [--check]")),
    };
    let mut pngs = raster_set();
    for (name, bytes) in [
        ("snimzo.svg", brand::svg().into_bytes()),
        ("snimzo.ico", ico(&pngs)),
        ("Snimzo.icns", icns(&pngs)),
        ("snimzo.png", pngs.remove(&512).unwrap()),
        ("snimzo-128.png", pngs.remove(&128).unwrap()),
    ] {
        let path = Path::new("assets").join(name);
        if check {
            if fs::read(&path)? != bytes {
                return Err(io::Error::other(format!("{} is stale", path.display())));
            }
        } else {
            fs::write(&path, &bytes)?;
        }
        let action = if check { "Verified" } else { "Wrote" };
        println!("{action} {} ({} bytes)", path.display(), bytes.len());
    }
    Ok(())
}

fn raster_set() -> Pngs {
    [16, 32, 64, 96, 128, 256, 512, 1024]
        .into_iter()
        .map(|side| (side, png(side, &brand::rgba(side))))
        .collect()
}

fn ico(pngs: &Pngs) -> Vec<u8> {
    // Include native taskbar sizes at the common fractional DPI scales.
    const SIZES: [usize; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
    let mut ico = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut images = Vec::new();
    for side in SIZES {
        let dib;
        let image = if side <= 64 {
            dib = icon_bitmap(side);
            &dib
        } else {
            &pngs[&side]
        };
        let offset = 6 + SIZES.len() * 16 + images.len();
        // Width and height bytes wrap to zero for the 256 px entry.
        ico.extend([side as u8, side as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend((image.len() as u32).to_le_bytes());
        ico.extend((offset as u32).to_le_bytes());
        images.extend_from_slice(image);
    }
    ico.extend(images);
    ico
}

fn icon_bitmap(side: usize) -> Vec<u8> {
    // An ICO DIB stores a bottom-up BGRA plane followed by a one-bit AND mask.
    // biHeight counts both planes, and mask rows are padded to whole DWORDs.
    let stride = side.div_ceil(32) * 4;
    let mut mask = vec![0u8; stride * side];
    let mut data = Vec::new();
    let n = side as u32;
    for field in [40, n, 2 * n, 0x0020_0001, 0, 0, 0, 0, 0, 0] {
        data.extend(field.to_le_bytes());
    }
    let pixels = brand::rgba(side);
    for (y, row) in pixels.chunks_exact(4 * side).rev().enumerate() {
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            if pixel[3] == 0 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
            data.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    data.extend(mask);
    data
}

fn icns(pngs: &Pngs) -> Vec<u8> {
    let mut file = b"icns\0\0\0\0".to_vec();
    for (code, size) in [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        // Retina variants at twice the nominal point size.
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
        (b"ic10", 1024),
    ] {
        let payload = &pngs[&size];
        file.extend(code);
        file.extend(((8 + payload.len()) as u32).to_be_bytes());
        file.extend(payload);
    }
    let length = file.len() as u32;
    file[4..8].copy_from_slice(&length.to_be_bytes());
    file
}

fn png(side: usize, pixels: &[u8]) -> Vec<u8> {
    fn chunk(file: &mut Vec<u8>, kind: &[u8; 4], bytes: &[u8]) {
        file.extend((bytes.len() as u32).to_be_bytes());
        let start = file.len();
        file.extend(kind);
        file.extend(bytes);
        let mut crc = u32::MAX;
        for &byte in &file[start..] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        file.extend((!crc).to_be_bytes());
    }

    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let n = (side as u32).to_be_bytes();
    let mut header = [0; 13];
    header[..4].copy_from_slice(&n);
    header[4..8].copy_from_slice(&n);
    header[8..10].copy_from_slice(&[8, 6]); // 8 bits per channel, RGBA
    chunk(&mut file, b"IHDR", &header);
    chunk(&mut file, b"sRGB", &[0]);
    let mut filtered = Vec::with_capacity(side * (4 * side + 1));
    for row in pixels.chunks_exact(4 * side) {
        filtered.push(1); // Sub keeps constant gradients compressible.
        filtered.extend(&row[..4]);
        filtered.extend(
            row[4..]
                .iter()
                .zip(row)
                .map(|(&v, &left)| v.wrapping_sub(left)),
        );
    }
    chunk(&mut file, b"IDAT", &zlib(&filtered));
    chunk(&mut file, b"IEND", &[]);
    file
}

// A single fixed-Huffman DEFLATE block. This small, offline encoder belongs
// to the artwork tool only, so neither the app nor build.rs needs a codec.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    pending: u32,
    used: u32,
}

impl Bits {
    fn push(&mut self, value: u32, count: u32) {
        debug_assert!(value < (1 << count));
        self.pending |= value << self.used;
        self.used += count;
        while self.used >= 8 {
            self.bytes.push(self.pending as u8);
            self.pending >>= 8;
            self.used -= 8;
        }
    }

    fn symbol(&mut self, value: u32) {
        let (code, bits) = match value {
            0..=143 => (48 + value, 8),
            144..=255 => (400 + value - 144, 9),
            256..=279 => (value - 256, 7),
            280..=287 => (192 + value - 280, 8),
            _ => unreachable!(),
        };
        self.push(code.reverse_bits() >> (32 - bits), bits);
    }

    fn reference(&mut self, len: usize, distance: usize) {
        const LENGTHS: [usize; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const DISTANCES: [usize; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        let i = LENGTHS.partition_point(|&v| v <= len) - 1;
        self.symbol(257 + i as u32);
        if len != 258 {
            self.push((len - LENGTHS[i]) as u32, (i as u32 / 4).saturating_sub(1));
        }
        let j = DISTANCES.partition_point(|&v| v <= distance) - 1;
        self.push((j as u32).reverse_bits() >> 27, 5);
        self.push(
            (distance - DISTANCES[j]) as u32,
            (j as u32 / 2).saturating_sub(1),
        );
    }
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut out = Bits::default();
    out.bytes.extend([0x78, 0x01]);
    out.push(3, 3); // BFINAL, BTYPE = 01
    let mut latest = vec![usize::MAX; 65536];
    let mut previous = vec![usize::MAX; 32768];
    let key = |i| {
        let word = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], 0]);
        (word.wrapping_mul(0x9e37_79b1) >> 16) as usize
    };
    let mut pos = 0;
    while pos < bytes.len() {
        let limit = (bytes.len() - pos).min(258);
        let (mut best, mut distance) = (1, 0);
        if limit >= 3 {
            // Same-colour runs frequently hide a much longer match on the
            // preceding row. Keep a bounded chain inside the 32 KiB window.
            let mut from = latest[key(pos)];
            for _ in 0..1024 {
                if from >= pos || pos - from > previous.len() {
                    break;
                }
                if bytes[from + best] != bytes[pos + best] {
                    from = previous[from % previous.len()];
                    continue;
                }
                let mut len = 0;
                while len < limit && bytes[from + len] == bytes[pos + len] {
                    len += 1;
                }
                if len >= 3 && len > best {
                    best = len;
                    distance = pos - from;
                    if best == limit {
                        break;
                    }
                }
                from = previous[from % previous.len()];
            }
            for i in pos..(pos + best).min(bytes.len() - 2) {
                let slot = i % previous.len();
                previous[slot] = std::mem::replace(&mut latest[key(i)], i);
            }
        }
        if best == 1 {
            out.symbol(bytes[pos].into());
        } else {
            out.reference(best, distance);
        }
        pos += best;
    }
    out.symbol(256);
    if out.used > 0 {
        out.bytes.push(out.pending as u8);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.bytes.extend(((b << 16) | a).to_be_bytes());
    out.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be(bytes: &[u8]) -> usize {
        u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize
    }

    fn le(bytes: &[u8]) -> usize {
        u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize
    }

    #[test]
    fn smallest_size_preserves_clear_spaces_and_record_light() {
        let rgba = brand::rgba(16);
        let pixel = |x: usize, y: usize| &rgba[(y * 16 + x) * 4..][..4];
        assert_eq!(pixel(0, 0), [0; 4]);
        assert!(rgba.chunks_exact(4).any(|p| (1..255).contains(&p[3])));
        for y in [3, 7, 12] {
            assert!(pixel(7, y)[1] > 180);
        }
        for (x, y) in [(7, 5), (7, 10), (9, 4)] {
            assert!(pixel(x, y)[1] < 80);
        }
        assert_eq!(pixel(12, 4), [255, 115, 107, 255]);
    }

    #[test]
    fn native_resources_have_correct_sizes_offsets_and_masks() {
        let pngs = raster_set();
        let icon = ico(&pngs);
        assert_eq!(&icon[..6], &[0, 0, 1, 0, 10, 0]);
        let mut offset = 6 + 16 * 10;
        for entry in icon[6..offset].chunks_exact(16) {
            let n = if entry[0] == 0 {
                256
            } else {
                entry[0] as usize
            };
            assert_eq!(entry[0], entry[1]);
            assert_eq!(le(&entry[12..]), offset);
            let data = &icon[offset..][..le(&entry[8..])];
            offset += data.len();
            if n > 64 {
                assert_eq!(data, &pngs[&n]);
                continue;
            }
            assert_eq!((le(data), le(&data[4..]), le(&data[8..])), (40, n, 2 * n));
            let (bgra, mask) = data[40..].split_at(n * n * 4);
            let stride = n.div_ceil(32) * 4;
            assert_eq!(mask.len(), stride * n);
            for (i, p) in brand::rgba(n).chunks_exact(4).enumerate() {
                let (x, y) = (i % n, n - 1 - i / n);
                assert_eq!(bgra[(y * n + x) * 4..][..4], [p[2], p[1], p[0], p[3]]);
                assert_eq!(mask[y * stride + x / 8] & (128 >> (x % 8)) != 0, p[3] == 0);
            }
        }
        assert_eq!(offset, icon.len());

        let mac = icns(&pngs);
        assert_eq!(&mac[..4], b"icns");
        assert_eq!(be(&mac[4..]), mac.len());
        let mut chunk = &mac[8..];
        let mut codes = std::collections::BTreeSet::new();
        while !chunk.is_empty() {
            let code = &chunk[..4];
            assert!(codes.insert(code));
            let side = match code {
                b"icp4" => 16,
                b"icp5" | b"ic11" => 32,
                b"icp6" | b"ic12" => 64,
                b"ic07" => 128,
                b"ic08" | b"ic13" => 256,
                b"ic09" | b"ic14" => 512,
                b"ic10" => 1024,
                _ => panic!("unexpected ICNS type"),
            };
            let length = be(&chunk[4..]);
            let png = &chunk[8..length];
            assert_eq!(png, &pngs[&side]);
            chunk = &chunk[length..];
        }
        assert_eq!(codes.len(), 11);
    }

    // Independent decoder for our single fixed block. Compute length and
    // distance ranges from the code groups instead of reusing the tables.
    fn inflate_fixed(zlib: &[u8]) -> Vec<u8> {
        assert_eq!(&zlib[..2], &[0x78, 0x01]);
        let mut cursor = 16;
        let mut read = |n: usize| {
            let mut value = 0usize;
            for i in 0..n {
                let bit = (zlib[cursor / 8] >> (cursor % 8)) & 1;
                value |= usize::from(bit) << i;
                cursor += 1;
            }
            value
        };
        assert_eq!(read(3), 3);
        let mut raw = Vec::new();
        loop {
            let short = read(7).reverse_bits() >> (usize::BITS - 7);
            let code = if short < 24 {
                short + 256
            } else {
                match 2 * short + read(1) {
                    n @ 48..=191 => n - 48,
                    n @ 192..=199 => n + 88,
                    n => 2 * n + read(1) - 256,
                }
            };
            if code < 256 {
                raw.push(code as u8);
            } else if code == 256 {
                break;
            } else {
                let range = |index: usize, group: usize, bits: &mut dyn FnMut(usize) -> usize| {
                    if index < 2 * group {
                        return index;
                    }
                    let extra = index / group - 1;
                    ((group + index % group) << extra) + bits(extra)
                };
                let len = if code == 285 {
                    258
                } else {
                    3 + range(code - 257, 4, &mut read)
                };
                let index = read(5).reverse_bits() >> (usize::BITS - 5);
                let distance = 1 + range(index, 2, &mut read);
                assert!(distance <= 32768);
                for _ in 0..len {
                    raw.push(raw[raw.len() - distance]);
                }
            }
        }
        assert_eq!(cursor.div_ceil(8) + 4, zlib.len());
        let mut a = 1u64;
        let mut b = raw.len() as u64;
        for (i, &v) in raw.iter().rev().enumerate() {
            a += u64::from(v);
            b += u64::from(v) * (i as u64 + 1);
        }
        assert_eq!(
            be(&zlib[zlib.len() - 4..]),
            ((b % 65521) << 16 | a % 65521) as usize
        );
        raw
    }

    #[test]
    fn every_png_round_trips_to_the_original_straight_rgba() {
        for (side, png) in raster_set() {
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!((be(&png[16..]), be(&png[20..])), (side, side));
            assert_eq!(&png[24..29], &[8, 6, 0, 0, 0]);
            let mut chunks = &png[8..];
            let mut rows = Vec::new();
            for kind in [b"IHDR", b"sRGB", b"IDAT", b"IEND"] {
                let length = be(chunks);
                assert_eq!(&chunks[4..8], kind);
                // Verify each PNG checksum with the forward polynomial.
                let mut crc = u32::MAX;
                for &byte in &chunks[4..8 + length] {
                    crc ^= u32::from(byte.reverse_bits()) << 24;
                    for _ in 0..8 {
                        crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c1_1db7 };
                    }
                }
                assert_eq!((!crc).reverse_bits() as usize, be(&chunks[8 + length..]));
                if kind == b"IDAT" {
                    rows = inflate_fixed(&chunks[8..8 + length]);
                }
                chunks = &chunks[12 + length..];
            }
            assert!(chunks.is_empty());
            assert_eq!(rows.len(), side * (side * 4 + 1));
            let pixels = brand::rgba(side);
            for (row, expected) in rows
                .chunks_exact_mut(1 + 4 * side)
                .zip(pixels.chunks_exact(4 * side))
            {
                assert_eq!(row[0], 1);
                for i in 5..row.len() {
                    row[i] = row[i].wrapping_add(row[i - 4]);
                }
                assert_eq!(&row[1..], expected);
            }
        }
    }
}
