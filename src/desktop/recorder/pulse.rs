//! PulseAudio and PipeWire's Pulse server expose the same FFmpeg interface.
//! Keep source names opaque and bind selections by ID, never by list index.

use super::{child, x11};
use crate::{desktop::Microphone, video::Settings};
use std::{
    path::Path,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Source {
    device: Microphone,
    default: bool,
}

fn sources(text: &str) -> Vec<Source> {
    // FFmpeg -sources/-sinks pulse prints "* name [description] (audio)"
    // for the default and two leading spaces for all other devices.
    text.lines()
        .filter_map(|line| {
            let default = line.starts_with("* ");
            let row = line
                .strip_prefix("* ")
                .or_else(|| line.strip_prefix("  "))?;
            let (id, description) = row.split_once(" [")?;
            let (description, kind) = description.rsplit_once(']')?;
            if !matches!(kind, "" | " (audio)" | " (none)")
                || id.is_empty()
                || id.len() > 255
                || id.starts_with('-')
                || id == "default"
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return None;
            }
            let name: String = description
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect();
            Some(Source {
                device: Microphone {
                    id: id.into(),
                    name: if name.trim().is_empty() {
                        id.into()
                    } else {
                        name
                    },
                },
                default,
            })
        })
        .collect()
}

fn list(path: &Path) -> Result<Vec<Source>, String> {
    let rows = child::query(path, &["-sources", "pulse"])?;
    let devices = sources(&rows);
    if devices.is_empty() {
        return Err(tr!(
            "Нет доступных источников звука. Проверьте PulseAudio или PipeWire с поддержкой PulseAudio.",
            "No audio sources are available. Check PulseAudio or PipeWire's PulseAudio service."
        ).into());
    }
    Ok(devices)
}

fn microphone(devices: &[Source], id: Option<&str>) -> Result<Microphone, String> {
    devices
        .iter()
        .find(|s| {
            !s.device.id.ends_with(".monitor") && id.map_or(s.default, |id| id == s.device.id)
        })
        .map(|s| Microphone {
            id: s.device.id.clone(),
            name: s.device.name.clone(),
        })
        .ok_or_else(|| {
            tr!(
                "Выбранный микрофон недоступен. Проверьте устройство и разрешения.",
                "The selected microphone is unavailable. Check the device and permissions."
            )
            .into()
        })
}

fn monitor(devices: &[Source], sinks: &[Source]) -> Result<String, String> {
    // Never use a default input as a substitute for the speaker monitor.
    sinks
        .iter()
        .find(|s| s.default)
        .map(|sink| format!("{}.monitor", sink.device.id))
        .filter(|id| devices.iter().any(|d| d.device.id == *id))
        .ok_or_else(|| {
            tr!(
                "У системного аудиовыхода нет доступного источника для записи.",
                "The default audio output has no available monitor source."
            )
            .into()
        })
}

pub fn microphones() -> Result<Vec<Microphone>, String> {
    let devices = list(&x11::encoder()?)?;
    Ok(devices
        .into_iter()
        .filter(|s| !s.device.id.ends_with(".monitor"))
        .map(|s| s.device)
        .collect())
}

pub fn default_microphone() -> Result<Microphone, String> {
    microphone(&list(&x11::encoder()?)?, None)
}

pub(super) fn selected(path: &Path, s: Settings, id: Option<&str>) -> Result<Vec<String>, String> {
    if !s.audio() {
        return Ok(Vec::new());
    }
    let devices = list(path)?;
    let mut ids = Vec::new();
    if s.microphone {
        ids.push(microphone(&devices, id)?.id);
    }
    if s.system {
        let sinks = sources(&child::query(path, &["-sinks", "pulse"])?);
        ids.push(monitor(&devices, &sinks)?);
    }
    Ok(ids)
}

pub(super) fn input(cmd: &mut Command, id: &str) {
    cmd.args([
        "-thread_queue_size",
        "64",
        "-f",
        "pulse",
        "-name",
        "Snimzo",
        "-sample_rate",
        "48000",
        "-channels",
        "2",
        "-fragment_size",
        "5760",
        "-i",
        id,
    ]);
}

#[derive(Default)]
struct Meter {
    pending: Option<u8>,
    peak: u16,
    displayed: f32,
}

impl Meter {
    fn observe(&mut self, data: &[u8]) {
        for &byte in data {
            if let Some(low) = self.pending.take() {
                self.peak = self
                    .peak
                    .max(i16::from_le_bytes([low, byte]).unsigned_abs());
            } else {
                self.pending = Some(byte);
            }
        }
    }

    fn sample(&mut self, elapsed: Duration) -> f32 {
        let peak = f32::from(std::mem::take(&mut self.peak)) / 32768.;
        let value = 1. + peak.clamp(0.001, 1.).log10() / 3.;
        self.displayed = value
            .max(self.displayed - elapsed.as_secs_f32())
            .clamp(0., 1.);
        self.displayed
    }
}

pub fn monitor_microphone(
    id: Option<&str>,
    stop: &AtomicBool,
    level: impl FnMut(f32),
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let result = preview(id, stop, level);
    if stop.load(Ordering::Acquire) {
        Ok(())
    } else {
        result
    }
}

fn preview(id: Option<&str>, stop: &AtomicBool, mut level: impl FnMut(f32)) -> Result<(), String> {
    let path = x11::encoder()?;
    let mic = microphone(&list(&path)?, id)?;
    let mut cmd = child::command(&path);
    cmd.arg("-nostdin");
    input(&mut cmd, &mic.id);
    cmd.args([
        "-vn",
        "-c:a",
        "pcm_s16le",
        "-flush_packets",
        "1",
        "-f",
        "s16le",
        "pipe:1",
    ]);
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut process = child::Process::start(cmd, None)?;
    let mut meter = Meter::default();
    let mut update = Instant::now();
    let mut seen = update;
    let mut buf = [0; 8192];
    while !stop.load(Ordering::Acquire) {
        let n = process.read(&mut buf)?;
        if stop.load(Ordering::Acquire) {
            break;
        }
        if n > 0 {
            seen = Instant::now();
            meter.observe(&buf[..n]);
        } else if process.status()?.is_some() || seen.elapsed() > Duration::from_secs(8) {
            return Err(tr!(
                "Нет сигнала от микрофона. Проверьте доступ к устройству.",
                "No data from the microphone. Check access to the device."
            )
            .into());
        }
        if update.elapsed() >= Duration::from_millis(32) {
            level(meter.sample(update.elapsed()));
            update = Instant::now();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_does_not_mix_up_inputs_with_output_monitors() {
        let devices = sources(
            "Auto-detected sources for pulse:\n* usb.mic-2 [Mic [USB]] (audio)\n  card.monitor [Monitor] (none)\n  usb.mic-1 [Other]\n  -invalid [x]\n",
        );
        assert_eq!(devices.len(), 3);
        assert_eq!(microphone(&devices, None).unwrap().name, "Mic [USB]");
        assert_eq!(
            microphone(&devices, Some("usb.mic-1")).unwrap().name,
            "Other"
        );
        assert!(microphone(&devices, Some("missing")).is_err());
        assert!(microphone(&devices, Some("card.monitor")).is_err());
        assert!(microphone(&sources("* card.monitor [Monitor]"), None).is_err());
        assert!(monitor(&devices, &sources("* other [other]")).is_err());
        assert_eq!(
            monitor(&devices, &sources("* card [Card]")).unwrap(),
            "card.monitor"
        );
    }

    #[test]
    fn level_handles_split_samples_negative_full_scale_and_decay() {
        let mut meter = Meter::default();
        meter.observe(&[0]);
        meter.observe(&[128]);
        assert_eq!(meter.sample(Duration::ZERO), 1.);
        assert!((meter.sample(Duration::from_millis(500)) - 0.5).abs() < 0.001);
        assert_eq!(meter.sample(Duration::from_secs(1)), 0.);
        meter.observe(&1036i16.to_le_bytes()); // Approximately -30 dBFS.
        assert!((meter.sample(Duration::ZERO) - 0.5).abs() < 0.001);
    }
}
