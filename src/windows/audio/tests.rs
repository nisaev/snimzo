//! No device activation, audio playback or access to the user's data.
use super::{convert::Format, *};
use std::f64::consts::TAU;

const ORIGIN: u64 = 10_000_000;

fn packet(frames: &[Stereo], index: u64) -> Packet<'_> {
    Packet {
        frames,
        position: index * 480,
        qpc: Some(ORIGIN + index * 100_000),
        discontinuous: false,
    }
}

#[test]
fn meter_tracks_both_channels_and_handles_silence_and_clipping() {
    let mut meter = Meter::default();
    let interval = Duration::from_millis(33);
    meter.observe(&[[0.0, 0.0001], [f32::NAN, f32::INFINITY]]);
    assert_eq!(meter.read(interval), 0.0);
    meter.observe(&[[0.0, -0.01]]);
    assert!((meter.read(interval) - 1.0 / 3.0).abs() < 1e-5);
    meter.observe(&[[0.1, 0.0], [0.0, 0.0]]);
    assert!((meter.read(interval) - 2.0 / 3.0).abs() < 1e-5);
    meter.observe(&[[0.0, -4.0]]);
    assert_eq!(meter.read(interval), 1.0);
}

#[test]
fn meter_releases_even_without_new_packets_and_independently_of_frame_rate() {
    for steps in [1, 5, 25] {
        let mut meter = Meter::default();
        meter.observe(&[[1.0, 0.0]]);
        assert_eq!(meter.read(Duration::ZERO), 1.0);
        for _ in 0..steps {
            meter.read(Duration::from_millis(500 / steps));
        }
        assert!((meter.shown - 0.5).abs() < 1e-5);
        assert_eq!(meter.read(Duration::from_secs(2)), 0.0);
    }
}

#[test]
fn disabled_sources_need_no_com_and_always_produce_exact_silence() {
    let stop = AtomicBool::new(false);
    let mut mixer = Mixer::open(false, false, Some("ignored"), &stop).unwrap();
    assert!(mixer.session.is_none());
    let mut through = HOLD_BACK;
    for n in [0, 1, 800, 1600, 4800] {
        through += n as u64;
        assert_eq!(mixer.block(through).unwrap(), vec![0; n * 4]);
    }
    assert!(mixer.block(u64::MAX).is_err());
    assert_eq!(
        mixer.finish(through).unwrap(),
        vec![0; HOLD_BACK as usize * 4]
    );
}

#[test]
fn cancelled_setup_cannot_start_another_source() {
    let stop = AtomicBool::new(false);
    let mut activated = [false; 2];
    let result = start_sources(&mut activated, &stop, |active| {
        *active = true;
        stop.store(true, Ordering::Release);
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(activated, [true, false]);
    // Both flags deliberately remain disabled even for a cancelled open.
    assert!(Mixer::open(false, false, None, &stop).is_err());
}

#[test]
fn packed_pcm_mono_stereo_and_nonfinite_float() {
    let mut out = Vec::new();
    let mono = Format::new(16_000, 1, 0, 24, false, 3).unwrap();
    mono.decode(&[0, 0, 128, 0, 0, 64], &mut out);
    assert_eq!(out, [[-1.0; 2], [0.5; 2]]);
    let stereo = Format::new(RATE, 2, 0, 16, false, 4).unwrap();
    stereo.decode(&[0, 64, 0, 192], &mut out);
    assert_eq!(out, [[0.5, -0.5]]);
    let float = Format::new(RATE, 2, 3, 32, true, 8).unwrap();
    let bytes = [f32::NAN, f32::INFINITY, -0.25, 0.75].map(f32::to_le_bytes);
    float.decode(bytes.as_flattened(), &mut out);
    assert_eq!(out, [[0.0; 2], [-0.25, 0.75]]);
    assert!(Format::new(RATE, 1, 0, 24, false, 4).is_err());
    assert!(Format::new(0, 2, 3, 32, true, 8).is_err());
}

#[test]
fn surround_keeps_dialogue_and_routes_side_channels() {
    let surround = Format::new(RATE, 6, 0x60f, 32, true, 24).unwrap();
    let mut out = Vec::new();
    let frames = [0f32, 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 1.].map(f32::to_le_bytes);
    surround.decode(frames.as_flattened(), &mut out);
    let k = std::f32::consts::FRAC_1_SQRT_2;
    assert_eq!(out, [[k, k], [0.0, k]]);
}

#[test]
fn summing_is_stereo_little_endian_and_limits_peaks_without_wraparound() {
    let mut out = Vec::new();
    let mut limiter = Limiter::default();
    limiter.write([0.5, -0.25], None, &mut out);
    assert_eq!(out, [0, 64, 0, 224]);
    limiter.write([1.0, 0.5], Some([-1.0, -0.5]), &mut out);
    assert_eq!(out[4..], [0; 4]);
    limiter.write([1.0, -0.5], Some([1.0, -0.5]), &mut out);
    let l = i16::from_le_bytes([out[8], out[9]]);
    let r = i16::from_le_bytes([out[10], out[11]]);
    assert!((32_000..32_767).contains(&l));
    assert!((l + r * 2).abs() <= 1);
    for _ in 0..RATE {
        limiter.write([0.0; 2], None, &mut out);
    }
    assert!(limiter.0 > 0.999);
}

fn convert(rate: u32, chunk: usize, input: &[Stereo]) -> Vec<Stereo> {
    let mut r = Resampler::new(rate);
    let mut timeline = Timeline::new();
    for part in input.chunks(chunk) {
        r.append(part, 0.0, &mut timeline);
    }
    r.finish(&mut timeline);
    timeline.frames.into_iter().collect()
}

#[test]
fn changing_packet_boundaries_preserves_phase_and_duration() {
    for rate in [8_000, 16_000, 44_100, 48_000, 96_000, 192_000] {
        let input: Vec<_> = (0..rate / 10)
            .map(|i| {
                let value = (TAU * 1133.0 * i as f64 / rate as f64).sin() as f32;
                [value, -value]
            })
            .collect();
        let split = convert(rate, 137, &input);
        let whole = convert(rate, input.len(), &input);
        assert_eq!(split.len(), 4800, "{rate} Hz, split");
        assert_eq!(whole.len(), 4800, "{rate} Hz, whole");
        for (a, b) in split.iter().zip(whole) {
            assert!((a[0] - b[0]).abs() < 0.0005, "{rate} Hz");
            assert_eq!(a[1], -a[0]);
        }
    }
}

#[test]
fn downsampling_rejects_ultrasonic_aliases() {
    let input: Vec<_> = (0..9600)
        .map(|i| {
            let phase = TAU * i as f64 / 96000.0;
            [(1000. * phase).sin() as f32, (30000. * phase).sin() as f32]
        })
        .collect();
    let frames = convert(96_000, 480, &input);
    let peak = |chan: usize| {
        frames[200..4600]
            .iter()
            .map(|s| s[chan].abs())
            .fold(0.0_f32, f32::max)
    };
    assert!(peak(0) > 0.99);
    assert!(peak(1) < 0.001);
}

#[test]
fn loopback_gaps_keep_their_timestamp_and_mic_stays_continuous() {
    let mut system = Track::new(RATE);
    let mut mic = Track::new(RATE);
    let sound = [[0.5, -0.5]; 480];
    for i in 0..10 {
        mic.push(packet(&sound, i), ORIGIN, 0);
        if i == 0 || i == 7 {
            let mut p = packet(&sound, i);
            p.discontinuous = i == 7;
            system.push(p, ORIGIN, 0);
        }
    }
    mic.flush_if_idle(4800);
    system.flush_if_idle(4800);
    for i in 0..4800 {
        let track_index = i / 480;
        let value = |on| if on { sound[0] } else { [0.0; 2] };
        assert_eq!(mic.audio.take(i), sound[0]);
        assert_eq!(system.audio.take(i), value(matches!(track_index, 0 | 7)));
    }
}

#[test]
fn discontinuity_and_unreliable_timestamps_do_not_replay_stale_audio() {
    let mut track = Track::new(RATE);
    let frames = [[0.25, -0.25]; 480];
    track.push(packet(&frames, 0), ORIGIN, 0);
    track.push(
        Packet {
            qpc: None,
            ..packet(&frames, 1)
        },
        ORIGIN,
        0,
    );
    track.flush_if_idle(960);
    assert_eq!(track.audio.take(959), frames[0]);
    assert_eq!(track.audio.take(960), [0.0; 2]);
    track.push(
        Packet {
            qpc: Some(u64::MAX),
            ..packet(&frames, 1000)
        },
        ORIGIN,
        480_000,
    );
    assert_eq!(track.audio.take(480_000 - 481), [0.0; 2]);
    assert_eq!(track.audio.take(480_000 - 480), frames[0]);
    assert_eq!(track.audio.take(480_000), [0.0; 2]);
}

#[test]
fn pre_roll_is_excluded_when_the_second_device_took_time_to_start() {
    let mut track = Track::new(RATE);
    let mut frames = [[0.5; 2]; 480];
    frames[..240].fill([-0.5; 2]);
    for (index, diff) in [150_000, 50_000].into_iter().enumerate() {
        let p = Packet {
            qpc: Some(ORIGIN - diff),
            ..packet(&frames, index as u64)
        };
        track.push(p, ORIGIN, 0);
    }
    track.flush_if_idle(480);
    assert_eq!(track.audio.frames.len(), 240);
    assert_eq!(track.audio.take(-1), [0.0; 2]);
    assert_eq!(track.audio.take(0), [0.5; 2]);
    assert_eq!(track.audio.take(240), [0.0; 2]);
}

#[test]
fn backlog_discards_oldest_data_and_keeps_absolute_sync() {
    let mut audio = Timeline::new();
    for i in 0..2 * CAPACITY {
        audio.put([i as f32; 2]);
    }
    assert_eq!(audio.frames.len(), CAPACITY);
    assert_eq!(audio.take(1), [0.0; 2]);
    assert_eq!(audio.take(CAPACITY as i64), [CAPACITY as f32; 2]);
    audio.seek(4 * CAPACITY as i64);
    assert!(audio.frames.is_empty());
}

#[test]
fn delayed_capture_packets_keep_the_same_pts_and_both_endpoints_of_the_signal() {
    for latency in [0, 2, 6, 11] {
        let stop = AtomicBool::new(false);
        let mut mixer = Mixer::open(false, false, None, &stop).unwrap();
        mixer.tracks.push(Track::new(RATE));
        let mut result = Vec::new();
        for i in 0..100u64 {
            let elapsed = (i + 1) * 480;
            if i >= latency {
                let frames = [[0.25, 0.5]; 480];
                mixer.tracks[0].push(packet(&frames, i - latency), ORIGIN, elapsed as i64);
            }
            result.extend(mixer.block(elapsed).unwrap());
            assert_eq!(result.len(), elapsed.saturating_sub(HOLD_BACK) as usize * 4);
        }
        let delivered = ((100 - latency) * 480) as usize;
        stop.store(true, Ordering::Release);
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
fn stop_flushes_sinc_lookahead_even_if_no_initial_block_was_emitted() {
    for rate in [8_000, 44_100, 48_000, 96_000] {
        let mut mixer = Mixer::open(false, false, None, &AtomicBool::new(false)).unwrap();
        let mut track = Track::new(rate);
        let mut sound = vec![[0.0; 2]; (rate / 100) as usize];
        sound[0] = [0.75; 2];
        *sound.last_mut().unwrap() = [0.5; 2];
        track.push(packet(&sound, 0), ORIGIN, 480);
        assert!(track.resampler.pending() > 0.0);
        mixer.tracks.push(track);
        assert!(mixer.block(480).unwrap().is_empty());
        let pcm = mixer.finish(480).unwrap();
        assert_eq!(pcm.len(), 480 * 4);
        assert_ne!(&pcm[..4], &[0; 4]);
        assert_ne!(&pcm[pcm.len() - 4..], &[0; 4], "lost tail at {rate} Hz");
    }
}

#[test]
fn two_independent_device_clocks_stay_synchronized() {
    let frames = [[0.25; 2]; 480];
    for period in [99_950u64, 100_050] {
        let mut track = Track::new(RATE);
        for i in 0..1500 {
            let p = Packet {
                qpc: Some(ORIGIN + i * period),
                ..packet(&frames, i)
            };
            track.push(p, ORIGIN, i as i64 * 480);
        }
        let expected = (period * 1500) as f64 * RATE as f64 / 10_000_000.0;
        let actual = track.audio.end as f64 + track.resampler.pending();
        assert!(
            (expected - actual).abs() < 65.0,
            "drift {} frames",
            expected - actual
        );
        assert!(track.audio.frames.len() <= CAPACITY);
    }
}
