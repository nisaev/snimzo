//! One-way AVI transport to FFmpeg on stdin. The caller supplies frames in
//! presentation order and interleaves audio as it arrives. Video time advances
//! by 1/fps per frame, audio time by 1/48000 per stereo sample. EOF finishes
//! the transport without seeking, rewriting a header or appending an index.

use std::io::{self, Write};

pub const FORMAT: &str = "avi";

const SAMPLE_RATE: u32 = 48_000;
const BLOCK_ALIGN: u32 = 4; // Two little-endian i16 samples.
const AUDIO_BYTES_PER_SECOND: u32 = SAMPLE_RATE * BLOCK_ALIGN;
const AUDIO_CHUNK: u32 = AUDIO_BYTES_PER_SECOND / 30;
const AVIF_ISINTERLEAVED: u32 = 0x100;

pub struct Stream<W: Write> {
    out: W,
    frame_bytes: u32,
    audio: bool,
}

impl<W: Write> Stream<W> {
    pub fn new(mut out: W, width: u32, height: u32, fps: u32, audio: bool) -> io::Result<Self> {
        // FFmpeg uses signed packet sizes. Only an individual chunk is
        // bounded by that type, not the cumulative size of the pipe.
        let frame_bytes = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| n != 0 && n <= i32::MAX as u32 - 8)
            .ok_or_else(|| invalid(tr!("Недопустимый размер кадра.", "Invalid frame size.")))?;
        if !(1..=1_000_000).contains(&fps) {
            return Err(invalid(tr!(
                "Недопустимая частота кадров.",
                "Invalid frame rate."
            )));
        }
        out.write_all(&header(width, height, fps, frame_bytes, audio))?;
        Ok(Self {
            out,
            frame_bytes,
            audio,
        })
    }

    /// One packed BGRX32 frame, rows in top-to-bottom order.
    pub fn video(&mut self, pixels: &[u8]) -> io::Result<()> {
        if pixels.len() != self.frame_bytes as usize {
            return Err(invalid(tr!(
                "Размер кадра не совпадает с размером записи.",
                "The frame size does not match the recording size."
            )));
        }
        self.packet(b"00db", pixels)
    }

    /// Advance the AVI video clock by one tick without resending the image.
    /// With FFmpeg's passthrough timestamps the next real frame carries the
    /// gap. Always send actual frames at the start and end of the recording.
    pub fn skip_video(&mut self) -> io::Result<()> {
        self.packet(b"00db", &[])
    }

    /// Interleaved stereo PCM, signed 16-bit little-endian at 48 kHz.
    pub fn audio(&mut self, pcm: &[u8]) -> io::Result<()> {
        if !self.audio {
            return Err(invalid(tr!(
                "В этой записи нет звуковой дорожки.",
                "This recording has no audio track."
            )));
        }
        if !pcm.len().is_multiple_of(BLOCK_ALIGN as usize) {
            return Err(invalid(tr!(
                "Неполный стереосэмпл звуковой дорожки.",
                "The audio track contains an incomplete stereo sample."
            )));
        }
        for samples in pcm.chunks(AUDIO_CHUNK as usize) {
            self.packet(b"01wb", samples)?;
        }
        Ok(())
    }

    fn packet(&mut self, tag: &[u8; 4], bytes: &[u8]) -> io::Result<()> {
        // Both packet types are already word-aligned. Send the original
        // payload directly so a large desktop never needs a second buffer.
        let mut prefix = [0; 8];
        prefix[..4].copy_from_slice(tag);
        prefix[4..].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        self.out.write_all(&prefix)?;
        self.out.write_all(bytes)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn header(width: u32, height: u32, fps: u32, frame_bytes: u32, audio: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(326);
    // FFmpeg libavformat/avidec.c: for a non-seekable input, RIFF size 0
    // selects INT64_MAX and movi size 0 inherits that limit. 0xffffffff would
    // describe a finite list. Only the small metadata lists have known sizes.
    bytes.extend_from_slice(b"RIFF\0\0\0\0AVI ");
    chunk(&mut bytes, b"LIST", |h| {
        h.extend_from_slice(b"hdrl");
        chunk(h, b"avih", |h| {
            let rate = (frame_bytes + 8)
                .saturating_mul(fps)
                .saturating_add(if audio {
                    AUDIO_BYTES_PER_SECOND + 30 * 8
                } else {
                    0
                });
            let buffer = frame_bytes.max(if audio { AUDIO_CHUNK } else { 0 });
            fields(
                h,
                &[
                    (1_000_000 + fps / 2) / fps,
                    rate,
                    0,
                    if audio { AVIF_ISINTERLEAVED } else { 0 },
                    0, // Unknown frame count.
                    0, // Both streams start at zero.
                    1 + u32::from(audio),
                    buffer,
                    width,
                    height,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        });
        chunk(h, b"LIST", |h| {
            h.extend_from_slice(b"strl");
            stream_header(h, b"vidsDIB ", fps, frame_bytes, 0, (width, height));
            chunk(h, b"strf", |h| {
                // BITMAPINFOHEADER. Negative height keeps the first row at
                // the top, avoiding FFmpeg's BottomUp flag for BI_RGB.
                fields(h, &[40, width, (-(height as i32)) as u32]);
                h.extend_from_slice(&1u16.to_le_bytes()); // planes
                h.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
                fields(h, &[0, frame_bytes, 0, 0, 0, 0]);
            });
        });
        if audio {
            chunk(h, b"LIST", |h| {
                h.extend_from_slice(b"strl");
                stream_header(
                    h,
                    b"auds\0\0\0\0",
                    SAMPLE_RATE,
                    AUDIO_CHUNK,
                    BLOCK_ALIGN,
                    (0, 0),
                );
                chunk(h, b"strf", |h| {
                    h.extend_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
                    h.extend_from_slice(&2u16.to_le_bytes()); // channels
                    fields(h, &[SAMPLE_RATE, AUDIO_BYTES_PER_SECOND]);
                    h.extend_from_slice(&(BLOCK_ALIGN as u16).to_le_bytes());
                    h.extend_from_slice(&16u16.to_le_bytes()); // bits per channel
                    h.extend_from_slice(&0u16.to_le_bytes()); // cbSize
                });
            });
        }
    });
    bytes.extend_from_slice(b"LIST\0\0\0\0movi");
    bytes
}

fn stream_header(
    h: &mut Vec<u8>,
    kind: &[u8; 8],
    rate: u32,
    buffer: u32,
    sample_bytes: u32,
    dimensions: (u32, u32),
) {
    chunk(h, b"strh", |h| {
        h.extend_from_slice(kind);
        fields(
            h,
            &[
                0,
                0,
                0, // flags, priority/language, initial frames
                1,
                rate, // scale, rate
                0,
                0, // start, unknown duration
                buffer,
                u32::MAX,
                sample_bytes,
                0, // rcFrame left/top
            ],
        );
        // rcFrame is an optional placement hint with signed 16-bit fields.
        // Full dimensions always come from avih and BITMAPINFOHEADER.
        let (w, hgt) = dimensions;
        if w.max(hgt) <= i16::MAX as u32 {
            h.extend_from_slice(&(w as i16).to_le_bytes());
            h.extend_from_slice(&(hgt as i16).to_le_bytes());
        } else {
            h.extend_from_slice(&[0; 4]);
        }
    });
}

fn chunk(h: &mut Vec<u8>, tag: &[u8; 4], write: impl FnOnce(&mut Vec<u8>)) {
    h.extend_from_slice(tag);
    let at = h.len();
    h.extend_from_slice(&[0; 4]);
    write(h);
    let size = (h.len() - at - 4) as u32;
    h[at..at + 4].copy_from_slice(&size.to_le_bytes());
}

fn fields(h: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        h.extend_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(bytes: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap())
    }

    fn take<'a>(bytes: &'a [u8], tag: &[u8; 4]) -> (&'a [u8], &'a [u8]) {
        assert_eq!(&bytes[..4], tag);
        bytes[8..].split_at(number(bytes, 4) as usize)
    }

    #[test]
    fn streaming_sizes_and_top_down_format_are_independent_of_audio() {
        assert_eq!(FORMAT, "avi");
        for audio in [false, true] {
            let bytes = Stream::new(Vec::new(), 19, 11, 25, audio).unwrap().out;
            assert_eq!(&bytes[..12], b"RIFF\0\0\0\0AVI ");
            let (hdrl, movi) = take(&bytes[12..], b"LIST");
            assert_eq!(movi, b"LIST\0\0\0\0movi");
            assert_eq!(&hdrl[..4], b"hdrl");
            let (avih, streams) = take(&hdrl[4..], b"avih");
            assert_eq!(avih.len(), 56);
            assert_eq!(number(avih, 0), 40_000);
            assert_eq!(number(avih, 24), 1 + u32::from(audio));
            let (video, rest) = take(streams, b"LIST");
            assert_eq!(&video[..4], b"strl");
            let (strh, rest_video) = take(&video[4..], b"strh");
            assert_eq!(strh.len(), 56);
            assert_eq!(&strh[..8], b"vidsDIB ");
            assert_eq!((number(strh, 20), number(strh, 24)), (1, 25));
            let (dib, tail) = take(rest_video, b"strf");
            assert!(tail.is_empty());
            assert_eq!(dib.len(), 40);
            assert_eq!((number(dib, 4), number(dib, 8) as i32), (19, -11));
            assert_eq!(&dib[12..20], &[1, 0, 32, 0, 0, 0, 0, 0]);
            assert_eq!(number(dib, 20), 19 * 11 * 4);
            if !audio {
                assert!(rest.is_empty());
                continue;
            }
            let (sound, tail) = take(rest, b"LIST");
            assert!(tail.is_empty());
            let (strh, rest_audio) = take(&sound[4..], b"strh");
            assert_eq!(&strh[..4], b"auds");
            assert_eq!((number(strh, 20), number(strh, 24)), (1, 48_000));
            assert_eq!(number(strh, 44), 4);
            let (wave, tail) = take(rest_audio, b"strf");
            assert!(tail.is_empty());
            assert_eq!(&wave[..4], &[1, 0, 2, 0]);
            assert_eq!((number(wave, 4), number(wave, 8)), (48_000, 192_000));
            assert_eq!(&wave[12..], &[4, 0, 16, 0, 0, 0]);
        }
    }

    #[test]
    fn interleaving_preserves_bgrx_and_splits_pcm_on_stereo_boundaries() {
        let frame = [
            0, 0, 255, 255, 0, 255, 0, 0, 255, 0, 0, 255, 255, 255, 255, 0,
        ];
        let pcm: Vec<_> = (0..6404).map(|i| i as u8).collect();
        let mut bytes = Vec::new();
        let start;
        {
            let mut s = Stream::new(&mut bytes, 2, 2, 30, true).unwrap();
            start = s.out.len();
            s.video(&frame).unwrap();
            s.audio(&[]).unwrap();
            s.audio(&pcm).unwrap();
            s.video(&[11; 16]).unwrap();
        }
        let (first, rest) = take(&bytes[start..], b"00db");
        assert_eq!(first, frame);
        let (a, rest) = take(rest, b"01wb");
        assert_eq!(a, &pcm[..6400]);
        let (b, rest) = take(rest, b"01wb");
        assert_eq!(b, &pcm[6400..]);
        let (last, tail) = take(rest, b"00db");
        assert_eq!(last, [11; 16]);
        assert!(tail.is_empty());
    }

    #[test]
    fn dropped_frame_ticks_are_empty_video_chunks_and_keep_audio_in_order() {
        let mut s = Stream::new(Vec::new(), 1, 1, 30, true).unwrap();
        let start = s.out.len();
        assert!(s.video(&[]).is_err());
        s.video(&[11; 4]).unwrap();
        s.skip_video().unwrap();
        s.audio(&[22; 4]).unwrap();
        s.skip_video().unwrap();
        s.video(&[33; 4]).unwrap();
        let (first, rest) = take(&s.out[start..], b"00db");
        let (skip1, rest) = take(rest, b"00db");
        let (sound, rest) = take(rest, b"01wb");
        let (skip2, rest) = take(rest, b"00db");
        let (last, tail) = take(rest, b"00db");
        assert_eq!(first, [11; 4]);
        assert_eq!(sound, [22; 4]);
        assert_eq!(last, [33; 4]);
        assert!(skip1.is_empty() && skip2.is_empty() && tail.is_empty());
    }

    #[test]
    fn rejects_invalid_input_before_writing_and_propagates_pipe_errors() {
        for (w, h, fps) in [(0, 2, 30), (2, 0, 30), (1, 1, 0), (u32::MAX, 2, 30)] {
            let mut bytes = Vec::new();
            assert!(Stream::new(&mut bytes, w, h, fps, false).is_err());
            assert!(bytes.is_empty());
        }
        for audio in [false, true] {
            let mut s = Stream::new(Vec::new(), 2, 2, 60, audio).unwrap();
            let before = s.out.len();
            assert!(s.video(&[0; 15]).is_err());
            assert!(s.video(&[0; 17]).is_err());
            assert!(s.audio(&[0; 3]).is_err());
            if !audio {
                assert!(s.audio(&[0; 4]).is_err());
            }
            assert_eq!(s.out.len(), before);
        }
        let mut limited = [0; 230];
        let mut s = Stream::new(&mut limited[..], 2, 2, 60, false).unwrap();
        assert_eq!(
            s.video(&[0; 16]).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }

    #[test]
    fn never_rolls_over_at_four_gibibytes() {
        struct Count(u64);
        impl Write for Count {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0 += data.len() as u64;
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut s = Stream::new(Count(0), 512, 512, 60, false).unwrap();
        let start = s.out.0;
        let frame = vec![0; 512 * 512 * 4];
        for _ in 0..4097 {
            s.video(&frame).unwrap();
        }
        assert_eq!(s.out.0 - start, 4097 * (frame.len() as u64 + 8));
        assert!(s.out.0 > u32::MAX as u64);
    }
}
