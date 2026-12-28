//! Each WASAPI session lives entirely on its caller's worker thread.
//! Listing endpoints does not activate the microphone or start a stream.

mod convert;
#[cfg(test)]
mod tests;
mod wasapi;
mod worker;
#[cfg(test)]
pub(crate) use worker::tests::recovery_audio;

use convert::Resampler;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub use wasapi::{default_microphone, microphones};
use wasapi::{Packet, Session, Source};
use worker::Input;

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
    inputs: Vec<Input>,
    stop: Arc<AtomicBool>,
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

impl Mixer {
    pub fn open(
        microphone: bool,
        system: bool,
        microphone_id: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Self, String> {
        check_running(stop)?;
        let mut mixer = Self {
            inputs: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            cursor: 0,
            limiter: Limiter::default(),
        };
        if !microphone && !system {
            return Ok(mixer);
        }

        let sources = [
            microphone.then_some(Source::Mic(microphone_id)),
            system.then_some(Source::System),
        ];
        // Prepare the filters before starting the clock. Opening even the
        // first device is asynchronous, so an unavailable endpoint starts
        // with silence at PTS zero and can return during this recording.
        for _ in sources.into_iter().flatten() {
            mixer.inputs.push(Input::new(Track::new(RATE)));
        }
        let origin = wasapi::qpc_100ns()?;
        for (input, source) in mixer.inputs.iter_mut().zip(sources.into_iter().flatten()) {
            check_running(stop)?;
            input.start(source, origin, mixer.stop.clone())?;
        }
        check_running(stop)?;
        Ok(mixer)
    }

    /// The video thread never calls WASAPI or waits for a source to return.
    pub fn poll(&mut self, stop: &AtomicBool) -> Result<(), String> {
        if stop.load(Ordering::Acquire) {
            self.stop_inputs();
        }
        for input in &mut self.inputs {
            input.collect(None);
        }
        Ok(())
    }

    fn stop_inputs(&self) {
        self.stop.store(true, Ordering::Release);
        for input in &self.inputs {
            input.wake();
        }
    }

    /// Produce PCM up to the number of submitted video samples, less a
    /// fixed *delivery* delay. The first actual sample still has PTS zero.
    pub fn block(&mut self, through: u64) -> Result<Vec<u8>, String> {
        self.mix(through.saturating_sub(HOLD_BACK))
    }

    /// No more reads from either endpoint. Complete filter look-ahead using
    /// zero extension, then output exactly the tail belonging to the video.
    pub fn finish(mut self, through: u64) -> Result<Vec<u8>, String> {
        self.stop_inputs();
        // Give an already running GetBuffer/ReleaseBuffer pair a chance to
        // deliver its last packet. Both inputs share a single short deadline.
        let deadline = Instant::now() + Duration::from_millis(20);
        for input in &mut self.inputs {
            input.finish(deadline);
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
        for input in &mut self.inputs {
            input.collect(Some(end));
        }
        for time in self.cursor..end {
            let mut samples = self.inputs.iter_mut().map(|input| input.audio.take(time));
            let primary = samples.next().unwrap_or([0.0; 2]);
            self.limiter.write(primary, samples.next(), &mut out);
        }
        self.cursor = end;
        Ok(out)
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        // Also cancel any threads launched before a later startup failure.
        self.stop_inputs();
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

    fn transfer(&mut self, output: &mut Self) {
        if self.frames.is_empty() {
            return;
        }
        // Keep the worker's absolute output position for further packets,
        // even though the samples now belong to the video thread.
        output.seek(self.end - self.frames.len() as i64);
        for sample in self.frames.drain(..) {
            output.put(sample);
        }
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
        // Discard any driver pre-roll, even at sub-packet granularity.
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
