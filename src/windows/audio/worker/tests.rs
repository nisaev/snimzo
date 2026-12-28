//! Synthetic sources only, including the simulated driver stalls.
use super::*;
use crate::windows::audio::{Mixer, Stereo, CAPACITY, HOLD_BACK};

const ORIGIN: u64 = 10_000_000;
const WAIT: Duration = Duration::from_secs(3);

fn mixer() -> Mixer {
    Mixer::open(false, false, None, &AtomicBool::new(false)).unwrap()
}

fn input() -> Input {
    Input::new(Track::new(RATE))
}

// Two synthetic tones, one per channel. Each device disappears for three
// seconds, with a second of overlap. Both device clocks restart at zero.
pub(crate) fn recovery_audio() -> Vec<u8> {
    let mut mixer = mixer();
    mixer.inputs.extend([input(), input()]);
    let mut bytes = Vec::new();
    let mut positions = [0u64; 2];
    for i in 0..804 {
        for (c, gap) in [(0, 100..400), (1, 300..600)] {
            let pending = &mixer.inputs[c].pending;
            if gap.contains(&i) {
                continue;
            }
            if i == gap.end {
                reconnect(pending, RATE);
                positions[c] = 0;
            }
            let mut frames = [[0.0; 2]; 480];
            for (n, frame) in frames.iter_mut().enumerate() {
                frame[c] = 0.4 * (std::f32::consts::TAU * n as f32 / [48.0, 60.0][c]).sin();
            }
            send(pending, packet(&frames, i, positions[c]), i);
            positions[c] += 480;
        }
        bytes.extend(mixer.block((i + 1) * 480).unwrap());
    }
    bytes.extend(mixer.finish(804 * 480).unwrap());
    assert_eq!(bytes.len(), 201 * 1920 * 4);
    bytes
}

#[test]
fn simultaneous_device_loss_and_recovery_keep_both_clocks() {
    let bytes = recovery_audio();
    for (second, audible) in [
        (0, [true, true]),
        (2, [false, true]),
        (3, [false, false]),
        (5, [true, false]),
        (7, [true, true]),
    ] {
        for (c, expected) in audible.into_iter().enumerate() {
            let start = second * 48000 + 24000;
            assert_eq!(
                (start..start + 480).any(|n| pcm(&bytes, n, c).abs() > 1000),
                expected
            );
        }
    }
}

// One ten-millisecond packet, with a device position that may restart at zero.
fn packet(frames: &[Stereo], index: u64, position: u64) -> Packet<'_> {
    Packet {
        frames,
        position,
        qpc: Some(ORIGIN + index * 100_000),
        discontinuous: false,
    }
}

fn send(pending: &Pending, block: Packet<'_>, index: u64) {
    publish(pending, block, ORIGIN, ORIGIN + (index + 1) * 100_000);
}

fn pcm(bytes: &[u8], frame: usize, channel: usize) -> i16 {
    let i = frame * 4 + channel * 2;
    i16::from_le_bytes([bytes[i], bytes[i + 1]])
}

#[test]
fn unavailable_at_start_then_reconnected_at_a_new_rate_keeps_the_other_source_continuous() {
    let mut mixer = mixer();
    let (ready, received) = mpsc::channel();
    let mut mic = input();
    let mut attempt = 0;
    let active = ready.clone();
    mic.spawn(
        "test-mic",
        mixer.stop.clone(),
        Duration::ZERO,
        move |pending, stop| {
            attempt += 1;
            match attempt {
                1 => Err("offline".into()),
                2 => {
                    reconnect(pending, RATE);
                    send(pending, packet(&[[0.5, 0.0]; 480], 1, 0), 1);
                    Err("removed".into())
                }
                _ => {
                    // Starting at the same device position must never move
                    // the new packet back to the start of the recording.
                    reconnect(pending, 16_000);
                    send(pending, packet(&[[0.5, 0.0]; 160], 8, 0), 8);
                    active.send(()).unwrap();
                    while !stop.load(Ordering::Acquire) {
                        thread::park_timeout(WAIT);
                    }
                    Ok(())
                }
            }
        },
    )
    .unwrap();
    mixer.inputs.push(mic);
    let mut system = input();
    system
        .spawn(
            "test-system",
            mixer.stop.clone(),
            WAIT,
            move |pending, _| {
                for i in 0..10 {
                    send(pending, packet(&[[0.0, 0.25]; 480], i, i * 480), i);
                }
                ready.send(()).unwrap();
                Ok(())
            },
        )
        .unwrap();
    mixer.inputs.push(system);
    received.recv_timeout(WAIT).unwrap();
    received.recv_timeout(WAIT).unwrap();

    mixer.poll(&AtomicBool::new(false)).unwrap();
    let bytes = mixer.block(HOLD_BACK + 4800).unwrap();
    assert_eq!(bytes.len(), 4800 * 4);
    for i in 0..4800 {
        assert_eq!(pcm(&bytes, i, 1), 5793);
        if !matches!(i / 480, 1 | 8) {
            assert_eq!(pcm(&bytes, i, 0), 0);
        }
    }
    for i in [1, 8] {
        assert!((pcm(&bytes, i * 480 + 240, 0) - 11585).abs() <= 1);
    }
    let tail = mixer.finish(HOLD_BACK + 4800).unwrap();
    assert_eq!(tail, vec![0; HOLD_BACK as usize * 4]);
}

#[test]
fn blocked_driver_cannot_delay_another_source_or_hold_stop_hostage() {
    let mut mixer = mixer();
    let mut stalled = input();
    let (entered, waiting) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let (finished, observed) = mpsc::channel();
    stalled
        .spawn(
            "test-blocked",
            mixer.stop.clone(),
            WAIT,
            move |pending, stop| {
                entered.send(()).unwrap();
                if blocked.recv_timeout(WAIT).is_ok() {
                    // Simulate a read returning even after the caller has stopped.
                    send(pending, packet(&[[1.0; 2]; 480], 0, 0), 0);
                    finished
                        .send((
                            stop.load(Ordering::Acquire),
                            pending.lock().unwrap().is_none(),
                        ))
                        .unwrap();
                }
                Ok(())
            },
        )
        .unwrap();
    mixer.inputs.push(stalled);
    waiting.recv_timeout(WAIT).unwrap();
    let mut live = input();
    let (ready, received) = mpsc::channel();
    live.spawn("test-live", mixer.stop.clone(), WAIT, move |pending, _| {
        send(pending, packet(&[[0.0, 0.25]; 480], 0, 0), 0);
        ready.send(()).unwrap();
        Ok(())
    })
    .unwrap();
    mixer.inputs.push(live);
    received.recv_timeout(WAIT).unwrap();
    mixer.poll(&AtomicBool::new(false)).unwrap();
    assert!(mixer.block(480).unwrap().is_empty());
    let last = mixer.finish(480).unwrap();
    // Releasing this barrier only after finish proves there was no join
    // on the blocked worker. Its late packet cannot reach the sealed track.
    resume.send(()).unwrap();
    assert_eq!(observed.recv_timeout(WAIT).unwrap(), (true, true));
    assert_eq!(last.len(), 480 * 4);
    assert_eq!(pcm(&last, 0, 1), 5793);
    assert_eq!(pcm(&last, 479, 1), 5793);
    assert_eq!(pcm(&last, 479, 0), 0);
}

#[test]
fn stop_and_drop_wake_a_sleeping_retry_and_forbid_reopening() {
    for cancel_by_poll in [true, false] {
        let mut mixer = mixer();
        let mut source = input();
        let (entered, events) = mpsc::channel();
        source
            .spawn(
                "test-retry",
                mixer.stop.clone(),
                Duration::from_secs(60),
                move |_, _| {
                    entered.send(()).unwrap();
                    Err("device busy".into())
                },
            )
            .unwrap();
        mixer.inputs.push(source);
        events.recv_timeout(WAIT).unwrap();
        if cancel_by_poll {
            mixer.poll(&AtomicBool::new(true)).unwrap();
        } else {
            drop(mixer);
        }
        // The sender is owned solely by the retry closure.
        assert_eq!(
            events.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

#[test]
fn delayed_capture_packets_keep_the_same_pts_and_both_endpoints_of_the_signal() {
    for latency in [0, 2, 6, 11] {
        let stop = AtomicBool::new(false);
        let mut mixer = Mixer::open(false, false, None, &stop).unwrap();
        mixer.inputs.push(input());
        let mut result = Vec::new();
        for i in 0..100u64 {
            let elapsed = (i + 1) * 480;
            if i >= latency {
                let frames = [[0.25, 0.5]; 480];
                let index = i - latency;
                send(
                    &mixer.inputs[0].pending,
                    packet(&frames, index, 480 * index),
                    i,
                );
            }
            result.extend(mixer.block(elapsed).unwrap());
            assert_eq!(result.len(), elapsed.saturating_sub(HOLD_BACK) as usize * 4);
        }
        let delivered = ((100 - latency) * 480) as usize;
        stop.store(true, Ordering::Release);
        mixer.poll(&stop).unwrap();
        result.extend(mixer.finish(48_000).unwrap());
        assert_eq!(result.len(), 48_000 * 4);
        // The hardware delay affects when we receive samples, never where
        // they land. Only data not delivered by Stop can be missing.
        assert!(result[..delivered * 4]
            .chunks_exact(4)
            .all(|s| s == [0, 32, 0, 64]));
        assert!(result[delivered * 4..].iter().all(|&b| b == 0));
    }
}

#[test]
fn cancelled_worker_never_opens_its_source() {
    let mut source = input();
    let (activated, attempts) = mpsc::channel();
    source
        .spawn(
            "test-cancel",
            Arc::new(AtomicBool::new(true)),
            WAIT,
            move |_, _| {
                activated.send(()).unwrap();
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        attempts.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn several_seconds_offline_emit_silence_then_resume_at_the_video_position() {
    let mut mixer = mixer();
    mixer.inputs.push(input());
    let frames = [[0.25, 0.5]; 480];
    send(&mixer.inputs[0].pending, packet(&frames, 0, 0), 0);
    for tick in 1..=300 {
        let out = mixer.block(HOLD_BACK + tick * 480).unwrap();
        assert_eq!(out.len(), 480 * 4);
        if tick == 1 {
            assert!(out.chunks_exact(4).all(|s| s == [0, 32, 0, 64]));
        } else {
            assert!(out.iter().all(|&b| b == 0));
        }
    }
    reconnect(&mixer.inputs[0].pending, RATE);
    send(&mixer.inputs[0].pending, packet(&frames, 312, 0), 312);
    let last = mixer.finish(313 * 480).unwrap();
    assert_eq!(last.len(), (HOLD_BACK as usize + 480) * 4);
    let (gap, signal) = last.split_at(HOLD_BACK as usize * 4);
    assert!(gap.iter().all(|&b| b == 0));
    assert!(signal.chunks_exact(4).all(|s| s == [0, 32, 0, 64]));
}

#[test]
fn same_rate_reopen_with_invalid_timestamp_starts_on_the_current_clock() {
    let mut source = input();
    send(&source.pending, packet(&[[0.25; 2]; 480], 0, 0), 0);
    source.collect(None);
    reconnect(&source.pending, RATE);
    let block = Packet {
        qpc: None,
        ..packet(&[[0.5; 2]; 480], 20, 480)
    };
    send(&source.pending, block, 20);
    source.finish(Instant::now());
    assert_eq!(source.audio.take(479), [0.25; 2]);
    assert_eq!(source.audio.take(480), [0.0; 2]);
    assert_eq!(source.audio.take(9599), [0.0; 2]);
    assert_eq!(source.audio.take(9600), [0.5; 2]);
    assert_eq!(source.audio.take(10079), [0.5; 2]);
    assert_eq!(source.audio.take(10080), [0.0; 2]);
}

#[test]
fn slow_consumer_has_bounded_queues_and_does_not_replay_old_packets() {
    let mut source = input();
    for index in 0..200 {
        send(
            &source.pending,
            packet(&[[0.25; 2]; 480], index, index * 480),
            index,
        );
        if index % 75 == 74 {
            let queue = source.pending.lock().unwrap();
            assert!(queue.as_ref().unwrap().audio.frames.len() <= CAPACITY);
            drop(queue);
            source.collect(None);
            assert!(source.audio.frames.len() <= CAPACITY);
        }
    }
    source.finish(Instant::now());
    assert_eq!(source.audio.frames.len(), CAPACITY);
    assert_eq!(source.audio.take(0), [0.0; 2]);
    assert_eq!(source.audio.take(95999), [0.25; 2]);
}
