//! Each WASAPI session lives entirely on its caller's worker thread.
//! Listing endpoints does not activate the microphone or start a stream.

mod convert;
#[cfg(test)]
mod tests;
mod wasapi;

use convert::Resampler;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
pub use wasapi::{default_microphone, microphones};
use wasapi::{Packet, Session, Source, Stream};

/// Windows endpoint IDs are opaque and distinct even for identical models.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
struct Meter {
    peak: f32,
    shown: f32,
}

impl Meter {
    fn observe(&mut self, frames: &[Stereo]) {
        for &sample in frames.as_flattened() {
            if sample.is_finite() {
                self.peak = self.peak.max(sample.abs());
            }
        }
    }

    fn read(&mut self, elapsed: Duration) -> f32 {
        // Map -60..0 dBFS to 0..1. Catch short peaks immediately, but
        // release at 60 dB per second regardless of the polling interval.
        let peak = std::mem::take(&mut self.peak).clamp(0.001, 1.0);
        let level = (1.0 + peak.log10() / 3.0).clamp(0.0, 1.0);
        self.shown = level.max(self.shown - elapsed.as_secs_f32());
        self.shown
    }
}

/// Live preview only. Read the selected capture stream at its native rate
/// and return one scalar per update. No audio leaves this worker thread.
pub fn monitor_microphone(
    id: Option<&str>,
    stop: &AtomicBool,
    level: impl FnMut(f32),
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let result = run_monitor(id, stop, level);
    // Unchecking the box or selecting a different endpoint during setup
    // is a normal end to this preview, including for a slow Bluetooth mic.
    if stop.load(Ordering::Acquire) {
        Ok(())
    } else {
        result
    }
}

fn run_monitor(
    id: Option<&str>,
    stop: &AtomicBool,
    mut level: impl FnMut(f32),
) -> Result<(), String> {
    const INTERVAL: Duration = Duration::from_millis(33);
    let session = Session::open(id)?;
    let mut stream = session.stream(Source::Mic(id), stop)?;
    session.check(&stream)?;
    stream.start(stop)?;
    let mut meter = Meter::default();
    let mut last = Instant::now();
    while !stop.load(Ordering::Acquire) {
        session.check(&stream)?;
        stream.drain(stop, |packet| meter.observe(packet.frames))?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(last);
        if elapsed >= INTERVAL {
            level(meter.read(elapsed));
            last = now;
        }
        thread::sleep(Duration::from_millis(10).min(INTERVAL.saturating_sub(last.elapsed())));
    }
    Ok(())
}

const RATE: u32 = 48_000;
type Stereo = [f32; 2];

// Keep late packets and the sinc filter's look-ahead in a small output
// buffer. Never move a packet on the presentation timeline to buy time.
const HOLD_BACK: u64 = 120 * 48;
const CAPACITY: usize = RATE as usize / 2;

pub struct Mixer {
    streams: Vec<Stream>,
    // Drop the streams before unregistering notifications and leaving COM.
    session: Option<Session>,
    // Independent of the native streams so Stop can release the devices
    // immediately and still drain every sample we have already collected.
    tracks: Vec<Track>,
    origin: u64,
    cursor: i64,
    limiter: Limiter,
}

fn check_running(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err(tr!("Запись отменена.", "Recording canceled.").into())
    } else {
        Ok(())
    }
}

// Starting one endpoint can take noticeable time, especially over Bluetooth.
// Check for cancellation between starts and again before announcing success.
fn start_sources<T>(
    sources: &mut [T],
    stop: &AtomicBool,
    mut start: impl FnMut(&mut T) -> Result<(), String>,
) -> Result<(), String> {
    for source in sources {
        check_running(stop)?;
        start(source)?;
    }
    check_running(stop)
}

impl Mixer {
    pub fn open(
        microphone: bool,
        system: bool,
        microphone_id: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Self, String> {
        check_running(stop)?;
        let mut mixer = Self {
            streams: Vec::new(),
            tracks: Vec::new(),
            session: None,
            origin: 0,
            cursor: 0,
            limiter: Limiter::default(),
        };
        if !microphone && !system {
            return Ok(mixer);
        }
        let selected = if microphone { microphone_id } else { None };
        let session = mixer.session.insert(Session::open(selected)?);
        for (enabled, source) in [
            (microphone, Source::Mic(microphone_id)),
            (system, Source::System),
        ] {
            if enabled {
                check_running(stop)?;
                let stream = session.stream(source, stop)?;
                let track = Track::new(stream.rate());
                mixer.streams.push(stream);
                mixer.tracks.push(track);
            }
        }
        // Configure both devices before starting either of them.
        start_sources(&mut mixer.streams, stop, |stream| {
            session.check(stream)?;
            stream.start(stop)
        })?;
        // The video clock starts on return. Do not include startup delays
        // (e.g. bringing up a Bluetooth headset) in the audio timeline.
        mixer.origin = wasapi::qpc_100ns()?;
        Ok(mixer)
    }

    /// Poll independently of the target frame rate. Even at 10 fps the last
    /// packets before Stop should already be in our own bounded timeline.
    pub fn poll(&mut self, stop: &AtomicBool) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let now = wasapi::qpc_100ns()?.saturating_sub(self.origin);
        let elapsed = (u128::from(now) * u128::from(RATE) / 10_000_000) as i64;
        for (stream, track) in self.streams.iter_mut().zip(&mut self.tracks) {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            session.check(stream)?;
            stream.drain(stop, |packet| track.push(packet, self.origin, elapsed))?;
            if !stop.load(Ordering::Acquire) {
                session.check(stream)?;
            }
        }
        Ok(())
    }

    /// Produce PCM up to the number of submitted video samples, less a
    /// fixed *delivery* delay. The first actual sample still has PTS zero.
    pub fn block(&mut self, through: u64) -> Result<Vec<u8>, String> {
        self.mix(through.saturating_sub(HOLD_BACK))
    }

    /// No more reads from either endpoint. Complete filter look-ahead using
    /// zero extension, then output exactly the tail belonging to the video.
    pub fn finish(mut self, through: u64) -> Result<Vec<u8>, String> {
        self.streams.clear();
        drop(self.session.take());
        for track in &mut self.tracks {
            track.finish();
        }
        self.mix(through)
    }

    fn mix(&mut self, through: u64) -> Result<Vec<u8>, String> {
        let end = i64::try_from(through)
            .map_err(|_| tr!("Запись слишком длинная.", "Recording is too long."))?;
        let frames = usize::try_from(end - self.cursor).map_err(|_| {
            tr!(
                "Нарушена последовательность звуковых блоков.",
                "Audio blocks are out of sequence."
            )
        })?;
        let bytes = frames.checked_mul(4).ok_or(tr!(
            "Слишком большой блок звука.",
            "The audio block is too large."
        ))?;
        let mut out = Vec::new();
        out.try_reserve_exact(bytes).map_err(|_| {
            tr!(
                "Не удалось выделить память для звука.",
                "Could not allocate memory for audio."
            )
        })?;
        for track in &mut self.tracks {
            track.flush_if_idle(end);
        }
        for time in self.cursor..end {
            let mut samples = self.tracks.iter_mut().map(|track| track.audio.take(time));
            let primary = samples.next().unwrap_or([0.0; 2]);
            self.limiter.write(primary, samples.next(), &mut out);
        }
        self.cursor = end;
        Ok(out)
    }
}

// A timestamped bounded queue. No packets at all is normal for an idle
// loopback source, and must not delay audio from the microphone.
struct Timeline {
    frames: VecDeque<Stereo>,
    end: i64,
}

impl Timeline {
    fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(CAPACITY),
            end: 0,
        }
    }

    fn seek(&mut self, frame: i64) {
        if frame < self.end {
            self.frames.truncate(
                self.frames
                    .len()
                    .saturating_sub((self.end - frame) as usize),
            );
        } else if !self.frames.is_empty() {
            let gap = (frame - self.end) as usize;
            if gap >= CAPACITY {
                self.frames.clear();
            } else {
                let keep = self.frames.len().min(CAPACITY - gap);
                self.frames.drain(..self.frames.len() - keep);
                self.frames.resize(keep + gap, [0.0; 2]);
            }
        }
        self.end = frame;
    }

    fn put(&mut self, sample: Stereo) {
        if self.frames.len() == CAPACITY {
            self.frames.pop_front();
        }
        self.frames.push_back(sample);
        self.end += 1;
    }

    fn take(&mut self, time: i64) -> Stereo {
        let pending = self.end.saturating_sub(time).max(0) as usize;
        if pending > self.frames.len() {
            return [0.0; 2];
        }
        if pending < self.frames.len() {
            self.frames.drain(..self.frames.len() - pending);
        }
        self.frames.pop_front().unwrap_or([0.0; 2])
    }
}

struct Track {
    audio: Timeline,
    resampler: Resampler,
    device_end: Option<u64>,
    drift: f64,
}

impl Track {
    fn new(rate: u32) -> Self {
        Self {
            audio: Timeline::new(),
            resampler: Resampler::new(rate),
            device_end: None,
            drift: 0.0,
        }
    }

    fn finish(&mut self) {
        self.resampler.finish(&mut self.audio);
        self.device_end = None;
        self.drift = 0.0;
    }

    fn flush_if_idle(&mut self, until: i64) {
        if self.device_end.is_some() && self.audio.end < until {
            // Return the filter tail even if the render device went idle.
            self.finish();
        }
    }

    fn push(&mut self, mut packet: Packet<'_>, origin: u64, elapsed: i64) {
        let rate = self.resampler.rate();
        let scale = RATE as f64 / rate;
        let expected = self.audio.end as f64 + self.resampler.pending();
        // The first endpoint can already be sending packets while the
        // second is starting. Discard its pre-roll, even at sub-packet granularity.
        if let Some(t) = packet
            .qpc
            .filter(|&t| t != 0 && t < origin && origin - t < 50_000_000)
        {
            let skip = ((origin - t) * rate as u64).div_ceil(10_000_000) as usize;
            if skip >= packet.frames.len() {
                return;
            }
            packet.frames = &packet.frames[skip..];
            packet.position = packet.position.saturating_add(skip as u64);
            packet.qpc = Some(origin);
        }
        // WASAPI reports the first sample in 100 ns units on the same QPC
        // clock for both endpoints. Never treat a bad timestamp as time zero.
        let timestamp = packet
            .qpc
            .filter(|&t| t != 0)
            .map(|t| (i128::from(t) - i128::from(origin)) as f64 * RATE as f64 / 10_000_000.0)
            .filter(|&t| (t - elapsed as f64).abs() < 5.0 * RATE as f64);
        let jump = self
            .device_end
            .map(|last| (i128::from(packet.position) - i128::from(last)) as f64 * scale);
        let target = timestamp.unwrap_or_else(|| {
            if let Some(delta) = jump {
                if delta.abs() < RATE as f64 {
                    return expected + delta;
                }
            }
            // No reliable position on an initial or discontinuous packet.
            // Its last sample has already arrived on the capture clock.
            (elapsed as f64 - packet.frames.len() as f64 * scale).max(0.0)
        });
        let diff = target - expected;
        if self.device_end.is_none() || packet.discontinuous || diff.abs() > 0.015 * RATE as f64 {
            if self.device_end.is_some() {
                self.resampler.finish(&mut self.audio);
            }
            self.audio.seek(target.round() as i64);
            self.drift = 0.0;
        } else if timestamp.is_some() {
            // Device crystals need not follow QPC exactly. Smooth packet
            // jitter, then slew by at most 0.2% instead of dropping samples.
            let alpha = (packet.frames.len() as f64 / (0.5 * rate)).min(1.0);
            self.drift += (diff - self.drift) * alpha;
        }
        let adjust = if self.drift.abs() < 0.5 {
            0.0
        } else {
            (self.drift / (2.0 * RATE as f64)).clamp(-0.002, 0.002)
        };
        self.resampler
            .append(packet.frames, adjust, &mut self.audio);
        self.device_end = packet.position.checked_add(packet.frames.len() as u64);
    }
}

// Linked stereo peak limiter. Immediate attack preserves headroom, slow
// release (~80 ms) avoids hard clipping and shifts in the stereo image.
struct Limiter(f32);

impl Default for Limiter {
    fn default() -> Self {
        Self(1.0)
    }
}

impl Limiter {
    fn write(&mut self, mut sample: Stereo, other: Option<Stereo>, out: &mut Vec<u8>) {
        if let Some(other) = other {
            for i in 0..2 {
                sample[i] = (sample[i] + other[i]) * std::f32::consts::FRAC_1_SQRT_2;
            }
        }
        let peak = sample[0].abs().max(sample[1].abs());
        self.0 += (1.0 - self.0) / (0.080 * RATE as f32);
        if peak * self.0 > 0.98 {
            self.0 = 0.98 / peak;
        }
        for channel in sample {
            let value = (channel * self.0 * 32768.0).round() as i16;
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
}
