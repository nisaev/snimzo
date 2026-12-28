//! Real-time producer and a bounded pipe writer. The producer owns GDI.
//! Each optional WASAPI input is serviced independently of the video clock.
use super::{encoder::Encoder, stream::Stream, Settings};
use crate::windows::{audio::Mixer, frames::Frames, io, window::Rect};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError},
        Arc, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

const RATE: u64 = 48_000;
const NS: u64 = 1_000_000_000;
const CHUNK_BYTES: usize = 4; // Stereo signed 16-bit PCM.
const FRAME_BUDGET: usize = 64 * 1024 * 1024;
const PIPE_GRACE: Duration = Duration::from_secs(10);
const STOP_POLL: Duration = Duration::from_millis(5);
fn busy() -> &'static str {
    tr!(
        "Кодер не успевает за захватом. Уменьшите частоту кадров или разрешение.",
        "The encoder cannot keep up. Reduce the frame rate or resolution."
    )
}

fn closed() -> &'static str {
    tr!(
        "FFmpeg перестал принимать данные.",
        "FFmpeg stopped accepting data."
    )
}

fn canceled() -> &'static str {
    tr!("Запись отменена.", "Recording canceled.")
}

/// Frame i covers the half-open interval [i/fps, (i+1)/fps). Derive both
/// clocks from absolute indices to avoid accumulating rounded frame periods.
#[derive(Clone, Copy)]
struct Clock {
    fps: u64,
}

impl Clock {
    fn deadline(self, frames: u64) -> Duration {
        Duration::new(
            frames / self.fps,
            ((frames % self.fps) * NS).div_ceil(self.fps) as u32,
        )
    }

    fn due(self, elapsed: Duration) -> u64 {
        elapsed.as_secs() * self.fps + u64::from(elapsed.subsec_nanos()) * self.fps / NS
    }

    fn samples(self, frame: u64) -> usize {
        let cycle = frame % self.fps;
        (((cycle + 1) * RATE / self.fps) - (cycle * RATE / self.fps)) as usize
    }

    fn should_capture(self, frame: u64, now: Duration) -> Result<bool, String> {
        let behind = self.due(now).saturating_sub(frame);
        if behind > self.fps * 2 {
            // In particular, do not synthesize thousands of frames on resume
            // from sleep, or resume capturing an unfamiliar desktop.
            return Err(tr!(
                "Захват был прерван более чем на две секунды.",
                "Capture was interrupted for more than two seconds."
            )
            .into());
        }
        Ok(frame == 0 || behind == 0)
    }
}

struct Packet {
    // Missing pixels advance the AVI timestamp without submitting another
    // expensive raw frame. Audio always advances by the exact sample count.
    pixels: Option<Vec<u8>>,
    sound: Option<Vec<u8>>,
}

// Unlike video, sound is returned a little after its timestamp so that a
// late input packet can still be mixed at the correct point. Reserve a
// separate final slot for that small tail even when the frame queue is full.
type Tail = Arc<OnceLock<Vec<u8>>>;

struct Output {
    tx: SyncSender<Packet>,
    tail: Tail,
    audio: Option<Mixer>,
    timeline: u64,
    delivered: u64,
    rejected: Vec<u8>,
}

impl Output {
    fn new(tx: SyncSender<Packet>, tail: Tail, audio: Option<Mixer>) -> Self {
        Self {
            tx,
            tail,
            audio,
            timeline: 0,
            delivered: 0,
            rejected: Vec::new(),
        }
    }

    fn submit(&mut self, pixels: Option<Vec<u8>>, samples: usize) -> Result<(), String> {
        let next = self.timeline + samples as u64;
        let sound = self
            .audio
            .as_mut()
            .map(|mixer| mixer.block(next))
            .transpose()?;
        let sent = sound.as_ref().map_or(0, Vec::len);
        match self.tx.try_send(Packet { pixels, sound }) {
            Ok(()) => {
                self.timeline = next;
                self.delivered += (sent / CHUNK_BYTES) as u64;
                Ok(())
            }
            Err(TrySendError::Full(packet)) => {
                // This packet's PCM belongs to earlier, accepted frames.
                self.rejected = packet.sound.unwrap_or_default();
                Err(busy().into())
            }
            Err(TrySendError::Disconnected(_)) => Err(closed().into()),
        }
    }

    fn finish(mut self) -> Result<(), String> {
        if let Some(mixer) = self.audio {
            let mut last = mixer.finish(self.timeline)?;
            if !self.rejected.is_empty() {
                self.rejected.append(&mut last);
                last = self.rejected;
            }
            if self.delivered * CHUNK_BYTES as u64 + last.len() as u64
                != self.timeline * CHUNK_BYTES as u64
            {
                return Err(tr!(
                    "Неполный аудиоблок при записи.",
                    "Incomplete audio block during recording."
                )
                .into());
            }
            let _ = self.tail.set(last);
        }
        // Closing the only sender signals that the final PCM slot is ready.
        drop(self.tx);
        Ok(())
    }
}

/// Only these buffers, the DIB and the encoder can contain raw frames.
/// A full queue of missed frames costs only metadata and up to 2s of PCM.
struct Pool {
    free: Receiver<Vec<u8>>,
    remaining: usize,
    bytes: usize,
}

impl Pool {
    fn new(free: Receiver<Vec<u8>>, bytes: usize) -> Self {
        Self {
            free,
            remaining: (FRAME_BUDGET / bytes).clamp(2, 4),
            bytes,
        }
    }

    fn acquire(&mut self) -> Result<Option<Vec<u8>>, String> {
        match self.free.try_recv() {
            Ok(mut buffer) => {
                buffer.clear();
                Ok(Some(buffer))
            }
            Err(TryRecvError::Disconnected) => Err(closed().into()),
            Err(TryRecvError::Empty) if self.remaining == 0 => Ok(None),
            Err(TryRecvError::Empty) => {
                let mut buffer = Vec::new();
                buffer.try_reserve_exact(self.bytes).map_err(|_| {
                    tr!(
                        "Недостаточно памяти для видеокадра.",
                        "Not enough memory for a video frame."
                    )
                })?;
                self.remaining -= 1;
                Ok(Some(buffer))
            }
        }
    }
}

fn write_stream(
    mut stream: Stream<impl Write>,
    packets: Receiver<Packet>,
    recycled: Sender<Vec<u8>>,
    tail: Tail,
) -> Result<(), String> {
    let mut previous = Vec::new();
    let mut pending: Option<Packet> = None;
    for mut packet in packets {
        if let Some(gap) = pending.take() {
            write_slot(&mut stream, None, gap.sound)?;
        }
        let Some(pixels) = packet.pixels.take() else {
            // Hold one empty slot until we know if it's the last. With
            // passthrough timestamps, FFmpeg omits trailing AVI gaps.
            pending = Some(packet);
            continue;
        };
        let old = std::mem::replace(&mut previous, pixels);
        if !old.is_empty() {
            // Disconnection means capture has finished. The encoder must
            // still receive any final frames that were already queued.
            let _ = recycled.send(old);
        }
        write_slot(&mut stream, Some(&previous), packet.sound)?;
    }
    if let Some(last) = pending {
        write_slot(&mut stream, Some(&previous), last.sound)?;
    }
    if let Some(samples) = tail.get() {
        stream.audio(samples).map_err(pipe_error)?;
    }
    Ok(())
}

fn write_slot(
    stream: &mut Stream<impl Write>,
    pixels: Option<&[u8]>,
    sound: Option<Vec<u8>>,
) -> Result<(), String> {
    match pixels {
        Some(frame) => stream.video(frame),
        None => stream.skip_video(),
    }
    .map_err(pipe_error)?;
    if let Some(pcm) = sound {
        stream.audio(&pcm).map_err(pipe_error)?;
    }
    Ok(())
}

fn pipe_error(e: std::io::Error) -> String {
    trf!(
        "Не удалось передать запись в FFmpeg. {e}",
        "Could not send recording data to FFmpeg. {e}"
    )
}

fn capture(
    settings: Settings,
    area: Rect,
    microphone_id: Option<&str>,
    stop: &AtomicBool,
    ready: impl FnOnce(),
    mut output: Output,
    pool: Pool,
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Err(canceled().into());
    }
    let frames = Frames::open(
        area.left,
        area.top,
        area.width() as u32,
        area.height() as u32,
        settings.cursor,
    )?;
    if stop.load(Ordering::Acquire) {
        return Err(canceled().into());
    }
    let clock = Clock {
        fps: u64::from(settings.fps),
    };
    if settings.audio() {
        output.audio = Some(Mixer::open(
            settings.microphone,
            settings.system,
            microphone_id,
            stop,
        )?);
    }
    let status = produce(frames, pool, clock, stop, ready, &mut output);
    let drained = output.finish();
    status.and(drained)
}

fn produce(
    mut frames: Frames,
    mut pool: Pool,
    clock: Clock,
    stop: &AtomicBool,
    ready: impl FnOnce(),
    output: &mut Output,
) -> Result<(), String> {
    let start = Instant::now();
    let mut announce = Some(ready);
    let mut spare = None;
    for index in 0u64.. {
        if stop.load(Ordering::Acquire) {
            return if index == 0 {
                Err(canceled().into())
            } else {
                Ok(())
            };
        }
        let mut pixels = if clock.should_capture(index, start.elapsed())? {
            match spare.take() {
                Some(buffer) => Some(buffer),
                None => pool.acquire()?,
            }
        } else {
            None
        };
        if let Some(buffer) = pixels.as_mut() {
            if stop.load(Ordering::Acquire) {
                return if index == 0 {
                    Err(canceled().into())
                } else {
                    Ok(())
                };
            }
            match frames.next()? {
                Some(frame) => buffer.extend_from_slice(frame),
                None => spare = pixels.take(),
            }
        }
        if let Some(announce) = announce.take() {
            if stop.load(Ordering::Acquire) {
                return Err(canceled().into());
            }
            announce();
        }
        // Collect ready audio without waiting for either device. Stop tells
        // the input workers to close and flushes the bounded in-memory tail.
        let deadline = clock.deadline(index + 1);
        while !stop.load(Ordering::Acquire) {
            if let Some(mixer) = &mut output.audio {
                mixer.poll(stop)?;
            }
            let time_left = deadline.saturating_sub(start.elapsed());
            if time_left.is_zero() {
                break;
            }
            thread::sleep(time_left.min(STOP_POLL));
        }
        output.submit(pixels, clock.samples(index))?;
    }
    unreachable!()
}

/// Synchronous entry point, always invoked on a dedicated recording thread.
/// Failure after startup still sends EOF so FFmpeg can finalize a playable file.
pub fn record(
    settings: Settings,
    area: Rect,
    microphone_id: Option<String>,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(String) + Send + 'static,
) -> Result<PathBuf, String> {
    settings.validate(area)?;
    if stop.load(Ordering::Acquire) {
        return Err(canceled().into());
    }
    let (width, height) = (area.width() as u32, area.height() as u32);
    let bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .filter(|&n| n != 0 && n <= i32::MAX as u32 - 8)
        .ok_or(tr!(
            "Недопустимый размер кадра.",
            "Invalid video frame size."
        ))? as usize;
    let library = io::default_directory()?;
    // Only the explicit record action may create the user's folders. The
    // encoder creates the final subdirectory after validating its executable.
    if !library.is_dir() {
        if let Err(e) = std::fs::create_dir(&library) {
            if e.kind() != std::io::ErrorKind::AlreadyExists || !library.is_dir() {
                return Err(trf!(
                    "Не удалось создать папку для снимков. {e}",
                    "Could not create the screenshots folder. {e}"
                ));
            }
        }
    }
    let mut encoder = Encoder::open(settings, area, &io::video_directory(&library))?;
    if stop.load(Ordering::Acquire) {
        return Err(canceled().into());
    }
    let name = encoder.name().to_owned();
    let stream = Stream::new(
        encoder.take_input()?,
        width,
        height,
        settings.fps,
        settings.audio(),
    )
    .map_err(pipe_error)?;
    let (tx, packets) = mpsc::sync_channel(settings.fps as usize * 2);
    let (recycled, free) = mpsc::channel();
    let tail = Tail::default();
    let final_pcm = tail.clone();
    let writer = thread::Builder::new()
        .name("snimzo-video-pipe".into())
        .spawn(move || write_stream(stream, packets, recycled, final_pcm))
        .map_err(|e| {
            trf!(
                "Не удалось запустить передачу кадров. {e}",
                "Could not start sending video frames. {e}"
            )
        })?;

    let mut started = false;
    let captured = capture(
        settings,
        area,
        microphone_id.as_deref(),
        &stop,
        || {
            started = true;
            ready(name);
        },
        Output::new(tx, tail, None),
        Pool::new(free, bytes),
    );
    // capture owned the only sender. Its return closes the queue. Never wait
    // indefinitely for a blocked Windows WriteFile if FFmpeg stops reading.
    let until = Instant::now() + PIPE_GRACE;
    while !writer.is_finished() {
        if Instant::now() >= until {
            // Kill only our encoder, releasing its read handle. Retain any
            // partial file from an actual recording for the user to recover.
            return Err(encoder.stalled());
        }
        thread::sleep(STOP_POLL);
    }
    let written = writer
        .join()
        .unwrap_or_else(|_| Err(tr!("Сбой потока записи.", "The recording thread failed.").into()));
    if !started {
        return Err(captured.err().unwrap_or_else(|| canceled().into()));
    }
    combine(captured.and(written), encoder.finish())
}

fn combine(
    status: Result<(), String>,
    encoded: Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    match (status, encoded) {
        (Ok(()), path) => path,
        (Err(problem), Ok(path)) => Err(trf!(
            "{problem}\nСохранена часть записи.\n{}",
            "{problem}\nPart of the recording was saved.\n{}",
            path.display()
        )),
        (Err(problem), Err(reason)) => Err(format!("{problem}\n{reason}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_frame_deadlines_do_not_drift() {
        for fps in [10, 15, 24, 25, 29, 30, 50, 59, 60, 120] {
            let clock = Clock { fps };
            for frame in [1, 2, fps, fps + 1, fps * 24 * 3600 + 1] {
                let t = clock.deadline(frame);
                assert_eq!(clock.due(t), frame);
                assert_eq!(clock.due(t - Duration::from_nanos(1)), frame - 1);
            }
            assert_eq!(clock.deadline(fps * 60), Duration::from_secs(60));
            let mut samples = 0;
            for i in 0..fps * 60 {
                samples += clock.samples(i) as u64;
                assert_eq!(samples, (i + 1) * RATE / fps);
            }
            assert_eq!(samples, RATE * 60);
        }
    }

    #[test]
    fn short_stall_skips_only_elapsed_intervals_and_sleep_stops_capture() {
        let clock = Clock { fps: 30 };
        let now = Duration::from_millis(122);
        assert!(clock.should_capture(0, Duration::ZERO).unwrap());
        assert!(!clock.should_capture(1, now).unwrap());
        assert!(!clock.should_capture(2, now).unwrap());
        assert!(clock.should_capture(3, now).unwrap());
        assert!(clock.should_capture(4, Duration::from_secs(5)).is_err());
    }

    #[test]
    fn frame_pool_is_bounded_and_reuses_storage() {
        let (tx, rx) = mpsc::channel();
        let mut pool = Pool::new(rx, 16);
        let mut buffers: Vec<_> = (0..4).map(|_| pool.acquire().unwrap().unwrap()).collect();
        assert!(pool.acquire().unwrap().is_none());
        let mut old = buffers.pop().unwrap();
        old.extend_from_slice(&[42; 16]);
        let address = old.as_ptr();
        tx.send(old).unwrap();
        let next = pool.acquire().unwrap().unwrap();
        assert_eq!(next.as_ptr(), address);
        assert!(next.is_empty());
        drop(tx);
        assert!(pool.acquire().is_err());
    }

    #[test]
    fn dropped_slots_keep_pts_all_pcm_and_a_full_last_frame() {
        let mut bytes = Vec::new();
        let stream = Stream::new(&mut bytes, 1, 1, 30, true).unwrap();
        let (tx, rx) = mpsc::sync_channel(6);
        let (recycle, free) = mpsc::channel();
        let first = vec![40, 60, 80, 0];
        let last = vec![11, 13, 16, 0];
        for i in 0..6 {
            tx.send(Packet {
                pixels: match i {
                    0 => Some(first.clone()),
                    3 => Some(last.clone()),
                    _ => None,
                },
                sound: Some(vec![i; 1600 * 4]),
            })
            .unwrap();
        }
        drop(tx);
        write_stream(stream, rx, recycle, Tail::default()).unwrap();
        let mut expected = Vec::new();
        // Full frames at PTS 0, 3 and 5, plus six stereo blocks covering
        // exactly 9600 samples = 200 ms, even though frame 5 was missed.
        for i in 0..6 {
            if matches!(i, 0 | 3 | 5) {
                expected.extend_from_slice(b"00db\x04\0\0\0");
                expected.extend_from_slice(if i == 0 { &first } else { &last });
            } else {
                expected.extend_from_slice(b"00db\0\0\0\0");
            }
            expected.extend_from_slice(b"01wb");
            expected.extend_from_slice(&6400u32.to_le_bytes());
            expected.extend_from_slice(&[i; 6400]);
        }
        assert!(bytes.ends_with(&expected));
        assert_eq!(free.recv().unwrap(), first);
    }

    #[test]
    fn short_recording_drains_pcm_after_last_real_frame_without_extra_video() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mixer = Mixer::open(false, false, None, &AtomicBool::new(false)).unwrap();
        let tail = Tail::default();
        let mut output = Output::new(tx, tail.clone(), Some(mixer));
        output.submit(Some(vec![4, 5, 6, 0]), 1600).unwrap();
        output.submit(None, 1600).unwrap();
        output.finish().unwrap();
        assert_eq!(tail.get().unwrap().len(), 3200 * CHUNK_BYTES);

        let (recycle, _) = mpsc::channel();
        let mut bytes = Vec::new();
        let stream = Stream::new(&mut bytes, 1, 1, 30, true).unwrap();
        write_stream(stream, rx, recycle, tail).unwrap();
        let chunks: Vec<_> = bytes
            .windows(8)
            .filter(|chunk| matches!(&chunk[..4], b"00db" | b"01wb"))
            .map(|chunk| {
                (
                    &chunk[..4],
                    u32::from_le_bytes(chunk[4..].try_into().unwrap()),
                )
            })
            .collect();
        let video = (b"00db".as_slice(), 4);
        let audio = (b"01wb".as_slice(), 6400);
        assert_eq!(chunks, [video, video, audio, audio]);
    }

    #[test]
    fn full_queue_preserves_audio_up_to_the_last_accepted_frame() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mixer = Mixer::open(false, false, None, &AtomicBool::new(false)).unwrap();
        let tail = Tail::default();
        let mut output = Output::new(tx, tail.clone(), Some(mixer));
        output.submit(Some(vec![1; 4]), 4800).unwrap();
        output.submit(None, 4800).unwrap();
        assert_eq!(output.submit(None, 4800).unwrap_err(), busy());
        assert!(!output.rejected.is_empty());
        output.finish().unwrap();
        let packets: Vec<_> = rx.into_iter().collect();
        assert_eq!(packets.len(), 2);
        let queued: usize = packets.into_iter().map(|p| p.sound.unwrap().len()).sum();
        let remaining = tail.get().unwrap().len();
        assert!(queued > 0 && remaining > 0);
        assert_eq!(queued + remaining, 9600 * CHUNK_BYTES);
    }

    #[test]
    fn partial_results_explain_why_capture_stopped_and_show_the_file() {
        let path = PathBuf::from("часть.mp4");
        let message = combine(Err(busy().into()), Ok(path.clone())).unwrap_err();
        assert!(message.contains(busy()) && message.contains("часть.mp4"));
        assert_eq!(combine(Ok(()), Ok(path.clone())), Ok(path));
        assert_eq!(
            combine(Ok(()), Err("encoder".into())),
            Err("encoder".into())
        );
    }
}
