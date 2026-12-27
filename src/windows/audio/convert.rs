//! Decode shared-engine formats to stereo float, then resample with a
//! streaming windowed sinc. Keep full precision until the final s16le mix.

use super::{Stereo, Timeline, RATE};
use std::f64::consts::PI;

#[derive(Clone, Copy)]
pub(super) enum Sample {
    Unsigned8,
    Signed16,
    Signed24,
    Signed32,
    Float32,
    Float64,
}

impl Sample {
    fn read(self, data: &[u8]) -> f32 {
        let value = match self {
            Self::Unsigned8 => (data[0] as f32 - 128.0) / 128.0,
            Self::Signed16 => i16::from_le_bytes([data[0], data[1]]) as f32 / 32768.0,
            Self::Signed24 => {
                i32::from_le_bytes([0, data[0], data[1], data[2]]) as f32 / 2147483648.0
            }
            Self::Signed32 => i32::from_le_bytes(data.try_into().unwrap()) as f32 / 2147483648.0,
            Self::Float32 => f32::from_le_bytes(data.try_into().unwrap()),
            Self::Float64 => f64::from_le_bytes(data.try_into().unwrap()) as f32,
        };
        // Float mixes may legitimately exceed unity. Reject broken samples
        // before they can poison the resampler state or the peak limiter.
        if value.is_finite() {
            value.clamp(-8.0, 8.0)
        } else {
            0.0
        }
    }
}

pub(super) struct Format {
    pub rate: u32,
    pub stride: usize,
    sample: Sample,
    matrix: Vec<Stereo>,
    bytes: usize,
}

impl Format {
    pub fn new(
        rate: u32,
        channels: u16,
        mask: u32,
        bits: u16,
        float: bool,
        stride: u16,
    ) -> Result<Self, String> {
        let sample = match (float, bits) {
            (false, 8) => Sample::Unsigned8,
            (false, 16) => Sample::Signed16,
            (false, 24) => Sample::Signed24,
            (false, 32) => Sample::Signed32,
            (true, 32) => Sample::Float32,
            (true, 64) => Sample::Float64,
            _ => {
                return Err(trf!(
                    "Неподдерживаемая разрядность звука ({bits} бит).",
                    "Unsupported audio bit depth ({bits} bits)."
                ))
            }
        };
        let bytes = (bits / 8) as usize;
        if !(8_000..=384_000).contains(&rate)
            || !(1..=32).contains(&channels)
            || stride as usize != channels as usize * bytes
        {
            return Err(tr!(
                "Не удалось определить формат звука устройства.",
                "Could not determine the device's audio format."
            )
            .into());
        }
        let matrix = match channels {
            1 => vec![[1.0, 1.0]],
            2 => vec![[1.0, 0.0], [0.0, 1.0]],
            _ => {
                // WAVEFORMATEXTENSIBLE orders speakers by increasing mask
                // bits. Fall back to the usual channel layout if unspecified.
                let mask = if mask.count_ones() == u32::from(channels) {
                    mask
                } else {
                    match channels {
                        4 => 0x33,
                        5 => 0x37,
                        7 => 0x70f,
                        8 => 0x63f,
                        _ => u32::MAX >> (32 - channels),
                    }
                };
                (0..32)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| {
                        let k = std::f32::consts::FRAC_1_SQRT_2;
                        match i {
                            0 => [1.0, 0.0],
                            1 => [0.0, 1.0],
                            2 => [k, k],
                            4 | 6 | 9 | 12 | 15 => [k, 0.0],
                            5 | 7 | 10 | 14 | 17 => [0.0, k],
                            _ => [0.5, 0.5],
                        }
                    })
                    .collect()
            }
        };
        Ok(Self {
            rate,
            stride: stride as usize,
            sample,
            matrix,
            bytes,
        })
    }

    pub fn decode(&self, data: &[u8], out: &mut Vec<Stereo>) {
        out.clear();
        out.extend(data.chunks_exact(self.stride).map(|frame| {
            let mut stereo = [0.0; 2];
            for (sample, weights) in frame.chunks_exact(self.bytes).zip(&self.matrix) {
                let value = self.sample.read(sample);
                stereo[0] += value * weights[0];
                stereo[1] += value * weights[1];
            }
            stereo
        }));
    }
}

const PHASES: usize = 512;
// Integer phase keeps 44.1/48 and 8/48 exact across packet boundaries.
// The extra 16 bits allow sub-ppm drift correction without float summation.
const FINE: u64 = 1 << 16;
const TICKS: u64 = RATE as u64 * FINE;

pub(super) struct Resampler {
    rate: f64,
    radius: usize,
    filters: Vec<f32>,
    samples: Vec<Stereo>,
    position: u64,
}

impl Resampler {
    pub fn new(rate: u32) -> Self {
        // Increase the support for decimation to keep the transition band
        // narrow at 96/192 kHz. At 48 kHz we only interpolate clock drift.
        let radius = if rate == RATE {
            12
        } else {
            32 * rate.div_ceil(RATE) as usize
        };
        let cutoff = if rate == RATE {
            1.0
        } else {
            0.93 * (RATE as f64 / rate as f64).min(1.0)
        };
        let mut filters = Vec::with_capacity((PHASES + 1) * 2 * radius);
        for phase in 0..=PHASES {
            let base = filters.len();
            let mut total = 0.0;
            for tap in 0..2 * radius {
                let x = PI * ((tap + 1) as f64 - radius as f64 - phase as f64 / PHASES as f64);
                let sinc = if x == 0.0 {
                    cutoff
                } else {
                    (x * cutoff).sin() / x
                };
                let angle = x / radius as f64;
                let blackman = 0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos();
                let coefficient = sinc * blackman;
                total += coefficient;
                filters.push(coefficient as f32);
            }
            for tap in &mut filters[base..] {
                *tap /= total as f32;
            }
        }
        Self {
            rate: rate as f64,
            radius,
            filters,
            samples: vec![[0.0; 2]; radius],
            position: radius as u64 * TICKS,
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn pending(&self) -> f64 {
        let pending = self.samples.len() as u64 * TICKS - self.position;
        pending as f64 / (self.rate * FINE as f64)
    }

    pub fn append(&mut self, frames: &[Stereo], drift: f64, output: &mut Timeline) {
        self.samples.extend_from_slice(frames);
        let step = (self.rate * FINE as f64 / (1.0 + drift)).round() as u64;
        self.emit(step, output);
    }

    fn emit(&mut self, step: u64, output: &mut Timeline) {
        let limit = (self.samples.len() - self.radius) as u64 * TICKS;
        while self.position < limit {
            let center = (self.position / TICKS) as usize;
            let fraction = self.position % TICKS;
            let phase = ((fraction * PHASES as u64 + TICKS / 2) / TICKS) as usize;
            if self.rate == RATE as f64 && phase == 0 {
                output.put(self.samples[center]);
            } else {
                let start = center + 1 - self.radius;
                let width = 2 * self.radius;
                let kernel = &self.filters[phase * width..(phase + 1) * width];
                let mut sum = [0.0; 2];
                for (frame, weight) in self.samples[start..].iter().zip(kernel) {
                    sum[0] += frame[0] * weight;
                    sum[1] += frame[1] * weight;
                }
                output.put(sum);
            }
            self.position += step;
        }
        // Keep only the history and look-ahead needed by the next output.
        let consumed = (self.position / TICKS) as usize - self.radius;
        self.samples.drain(..consumed);
        self.position -= consumed as u64 * TICKS;
    }

    pub fn finish(&mut self, output: &mut Timeline) {
        self.samples
            .resize(self.samples.len() + self.radius, [0.0; 2]);
        self.emit(self.rate as u64 * FINE, output);
        self.samples.clear();
        self.samples.resize(self.radius, [0.0; 2]);
        self.position = self.radius as u64 * TICKS;
    }
}
