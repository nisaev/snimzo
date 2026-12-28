//! One recording worker per enabled endpoint. Native calls, including COM
//! teardown and reactivation, must never hold the PCM queue lock.
use super::{wasapi, Packet, Resampler, Session, Source, Timeline, Track, RATE};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver},
    Arc, Mutex,
};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(5);
const RETRY: Duration = Duration::from_millis(500);

#[cfg(test)]
pub(super) mod tests;

// Taking the track at Stop seals the queue even if a driver returns later.
type Pending = Mutex<Option<Track>>;

struct Worker {
    thread: Thread,
    done: Receiver<()>,
}

pub(super) struct Input {
    // The video thread owns this timeline. It remains usable even while
    // the worker is in a driver call or is converting a new packet.
    pub audio: Timeline,
    pending: Arc<Pending>,
    worker: Option<Worker>,
}

impl Input {
    pub fn new(track: Track) -> Self {
        Self {
            audio: Timeline::new(),
            pending: Arc::new(Mutex::new(Some(track))),
            worker: None,
        }
    }

    pub fn start(
        &mut self,
        source: Source<'_>,
        origin: u64,
        stop: Arc<AtomicBool>,
    ) -> Result<(), String> {
        match source {
            Source::Mic(id) => {
                // Keep an explicit ID fixed for all attempts. Only None
                // resolves the current default on each new session.
                let id = id.map(str::to_owned);
                self.spawn("snimzo-microphone", stop, RETRY, move |pending, stop| {
                    capture(Source::Mic(id.as_deref()), origin, pending, stop)
                })
            }
            Source::System => self.spawn("snimzo-loopback", stop, RETRY, move |pending, stop| {
                capture(Source::System, origin, pending, stop)
            }),
        }
    }

    fn spawn(
        &mut self,
        name: &str,
        stop: Arc<AtomicBool>,
        retry: Duration,
        mut attempt: impl FnMut(&Pending, &AtomicBool) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        let pending = self.pending.clone();
        let (finished, done) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    // Device errors are local to this input. The next session
                    // gets fresh COM objects, notifications and device clocks.
                    if attempt(&pending, &stop).is_ok() {
                        break;
                    }
                    let retry_at = Instant::now() + retry;
                    while !stop.load(Ordering::Acquire) {
                        let remaining = retry_at.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        thread::park_timeout(remaining);
                    }
                }
                let _ = finished.send(());
            })
            .map_err(|e| {
                trf!(
                    "Не удалось создать поток записи звука. {e}",
                    "Could not start the audio capture thread. {e}"
                )
            })?;
        self.worker = Some(Worker {
            thread: worker.thread().clone(),
            done,
        });
        Ok(())
    }

    pub fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread.unpark();
        }
    }

    pub fn collect(&mut self, until: Option<i64>) {
        if let Ok(mut pending) = self.pending.try_lock() {
            let Some(track) = pending.as_mut() else {
                return;
            };
            if let Some(end) = until {
                track.flush_if_idle(end);
            }
            track.audio.transfer(&mut self.audio);
        }
    }

    pub fn finish(&mut self, deadline: Instant) {
        if let Some(worker) = self.worker.take() {
            let _ = worker
                .done
                .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        // Only a bounded, already acquired PCM packet can be in flight under
        // this lock. Taking the track closes the queue to late driver returns.
        if let Some(mut track) = self.pending.lock().unwrap().take() {
            track.finish();
            track.audio.transfer(&mut self.audio);
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // A failed startup or an early return can bypass finish. Do not
        // leave PCM queued for a worker stuck in a system call.
        if self.worker.is_some() {
            if let Ok(mut pending) = self.pending.lock() {
                *pending = None;
            }
        }
    }
}

fn capture(
    source: Source<'_>,
    origin: u64,
    pending: &Pending,
    stop: &AtomicBool,
) -> Result<(), String> {
    let selected = match source {
        Source::Mic(id) => id,
        Source::System => None,
    };
    let session = Session::open(selected)?;
    let mut stream = session.stream(source, stop)?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    reconnect(pending, stream.rate());
    session.check(&stream)?;
    stream.start(stop)?;
    while !stop.load(Ordering::Acquire) {
        session.check(&stream)?;
        stream.drain(stop, |packet| {
            // GetBuffer can block. Measure arrival *after* the call even for
            // devices that occasionally return AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.
            let Ok(now) = wasapi::qpc_100ns() else {
                return;
            };
            publish(pending, packet, origin, now);
        })?;
        if !stop.load(Ordering::Acquire) {
            thread::park_timeout(POLL);
        }
    }
    Ok(())
}

fn publish(pending: &Pending, packet: Packet<'_>, origin: u64, now: u64) {
    let elapsed = (u128::from(now.saturating_sub(origin)) * u128::from(RATE) / 10_000_000) as i64;
    if let Some(track) = pending.lock().unwrap().as_mut() {
        track.push(packet, origin, elapsed);
    }
}

fn reconnect(pending: &Pending, rate: u32) {
    // A freshly opened client can restart its device position at zero, even
    // on the same endpoint. Preserve queued PCM but never carry filter history,
    // a guessed device position or drift estimates across sessions.
    let changed = pending
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|track| track.resampler.rate() != f64::from(rate));
    let resampler = changed.then(|| Resampler::new(rate));
    if let Some(track) = pending.lock().unwrap().as_mut() {
        track.finish();
        if let Some(resampler) = resampler {
            track.resampler = resampler;
        }
    }
}
