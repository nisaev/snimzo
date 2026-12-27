use super::{child, codec, movie::Movie, pulse, shortcut::StopShortcut};
use crate::{
    desktop::{timestamped_stem, video_directory, Rect},
    video::Settings,
};
use std::{
    env,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

fn local_x11(display: &str, session: Option<&str>, wayland: bool) -> bool {
    if wayland || session.is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("x11")) {
        return false;
    }
    let Some(address) = display.strip_prefix(':') else {
        return false;
    };
    // Exclude remote hosts, SSH forwarding and an injected geometry suffix.
    let numeric = |s: &str| {
        !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u16>().is_ok()
    };
    match address.split_once('.') {
        Some((display, screen)) => numeric(display) && numeric(screen),
        None => numeric(address),
    }
}

fn display() -> Result<String, String> {
    let address = env::var("DISPLAY").unwrap_or_default();
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| env::var_os(key).is_some_and(|s| !s.is_empty()));
    if !local_x11(
        &address,
        env::var("XDG_SESSION_TYPE").ok().as_deref(),
        wayland,
    ) {
        return Err(tr!(
            "Запись видео доступна только в локальном сеансе X11.",
            "Video recording requires a local X11 session."
        )
        .into());
    }
    Ok(address)
}

pub(super) fn encoder() -> Result<PathBuf, String> {
    display()?;
    child::program()
}

pub fn check_encoder() -> Result<(), String> {
    encoder().map(drop)
}

// No subprocess, display connection or audio stream is started by UI checks.
pub fn can_record() -> bool {
    check_encoder().is_ok()
}

fn progress_output(cmd: &mut Command) {
    cmd.args([
        "-stdin",
        "-xerror",
        "-stats_period",
        "0.2",
        "-progress",
        "pipe:2",
    ]);
}

fn capture_input(cmd: &mut Command, display: &str, area: Rect, settings: Settings) {
    cmd.args([
        "-thread_queue_size",
        "3",
        "-f",
        "x11grab",
        "-framerate",
        &settings.fps.to_string(),
        "-draw_mouse",
        if settings.cursor { "1" } else { "0" },
        "-video_size",
        &format!("{}x{}", area.width(), area.height()),
        "-i",
        &format!("{display}+{},{}", area.left, area.top),
    ]);
}

#[derive(Default)]
struct Progress {
    partial: Vec<u8>,
    frames: u64,
    error: String,
}

impl Progress {
    // FFmpeg writes both progress and diagnostics to the drained socket.
    // Only keep the last diagnostic, never unbounded stderr or sample data.
    fn accept(&mut self, data: &[u8]) {
        for &byte in data {
            if byte == b'\n' || byte == b'\r' {
                let raw = String::from_utf8_lossy(&self.partial);
                let line = raw.trim();
                if let Some(frame) = line.strip_prefix("frame=") {
                    if let Ok(n) = frame.trim().parse::<u64>() {
                        self.frames = self.frames.max(n);
                    }
                } else if !line.is_empty()
                    && !line.split_once('=').is_some_and(|(key, _)| {
                        key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    })
                {
                    self.error = line.chars().filter(|c| !c.is_control()).take(512).collect();
                }
                self.partial.clear();
            } else if self.partial.len() < 2048 {
                self.partial.push(byte);
            }
        }
    }
}

fn cancelled() -> String {
    tr!("Запись отменена.", "Recording cancelled.").into()
}

fn run(
    cmd: Command,
    movie: &Movie,
    stop: &AtomicBool,
    name: &'static str,
    register: impl FnOnce() -> Option<StopShortcut>,
    ready: impl FnOnce(String),
) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    let mut ffmpeg = child::Process::start(cmd, Some(&movie.file))?;
    let mut callback = Some((register, ready));
    let mut shortcut: Option<StopShortcut> = None;
    let mut progress = Progress::default();
    let mut buf = [0; 4096];
    let mut last_frame = Instant::now();
    let mut stopping = None;
    loop {
        if let Some(key) = &shortcut {
            match key.pressed() {
                Some(true) => stop.store(true, Ordering::Release),
                Some(false) => {}
                None => shortcut = None,
            }
        }
        if stopping.is_none() && stop.load(Ordering::Acquire) {
            shortcut = None;
            ffmpeg.finish();
            stopping = Some(Instant::now());
        }
        let n = ffmpeg.read(&mut buf)?;
        let previous = progress.frames;
        progress.accept(&buf[..n]);
        if progress.frames > previous {
            last_frame = Instant::now();
            if stopping.is_none() {
                if let Some((register, started)) = callback.take() {
                    // Passive key grabs are valid only after the first frame.
                    // Failure leaves the existing window Stop button usable.
                    shortcut = register();
                    started(name.into());
                }
            }
        }
        if n == 0 {
            if let Some(status) = ffmpeg.status()? {
                if status.success() && progress.frames > 0 {
                    return Ok(());
                }
                if stopping.is_some() && progress.frames == 0 {
                    return Err(cancelled());
                }
                progress.accept(b"\n");
                let reason = progress.error;
                return Err(trf!(
                    "FFmpeg не смог записать видео. Проверьте доступ к X11 и выбранным источникам звука. {reason}",
                    "FFmpeg could not record video. Check access to X11 and the selected audio sources. {reason}"
                ));
            }
        }
        let timed_out = match stopping {
            Some(start) => start.elapsed() > Duration::from_secs(15),
            None => last_frame.elapsed() > Duration::from_secs(20),
        };
        if timed_out {
            return Err(tr!(
                "FFmpeg перестал отвечать. Попробуйте уменьшить частоту кадров или размер видео.",
                "FFmpeg stopped responding. Try a lower frame rate or a smaller video size."
            )
            .into());
        }
    }
}

pub fn record(
    settings: Settings,
    area: Rect,
    microphone_id: Option<String>,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(String) + Send + 'static,
) -> Result<PathBuf, String> {
    if stop.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    // X11 root positions are signed 16-bit offsets in physical pixels.
    if !(0..=32767).contains(&area.left)
        || !(0..=32767).contains(&area.top)
        || area.right <= area.left
        || area.bottom <= area.top
    {
        return Err(tr!("Недопустимая область записи.", "Invalid recording area.").into());
    }
    settings.validate(area)?;
    let address = display()?;
    let path = child::program()?;
    let size = settings.output(area);
    let name = codec::select(settings, size, &child::query(&path, &["-encoders"])?)?;
    let inputs = pulse::selected(&path, settings, microphone_id.as_deref())?;
    let mut cmd = child::command(&path);
    progress_output(&mut cmd);
    capture_input(&mut cmd, &address, area, settings);
    for id in inputs {
        pulse::input(&mut cmd, &id);
    }
    codec::output(&mut cmd, settings, size, name);
    if stop.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    let current = timestamped_stem();
    let timestamp = current
        .split_once('_')
        .map_or(current.as_str(), |(_, suffix)| suffix);
    let stem = trf!("Запись_{timestamp}", "Recording_{timestamp}");
    let movie = Movie::create(&video_directory()?)?;
    run(
        cmd,
        &movie,
        &stop,
        name,
        || StopShortcut::register(&address, &stop),
        ready,
    )?;
    movie.publish(&stem, settings.container.extension())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_xwayland_remote_display_or_appended_offsets() {
        for address in [":0", ":12.0"] {
            assert!(local_x11(address, None, false));
            assert!(local_x11(address, Some("X11"), false));
            assert!(!local_x11(address, Some("wayland"), false));
            assert!(!local_x11(address, Some("x11"), true));
        }
        for address in [
            "",
            ":",
            ":0.",
            ":0.0.1",
            "localhost:10.0",
            ":0+50,70",
            ":1\n",
        ] {
            assert!(!local_x11(address, None, false));
        }
    }

    #[test]
    fn x11_captures_only_the_selected_pixels() {
        let area = Rect {
            left: 19,
            top: 37,
            right: 2019,
            bottom: 2037,
        };
        let settings = Settings {
            cursor: false,
            scale: 25,
            ..Default::default()
        };
        let mut cmd = Command::new("/usr/bin/ffmpeg");
        capture_input(&mut cmd, ":0.0", area, settings);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|p| p == ["-video_size", "2000x2000"]));
        assert!(args.windows(2).any(|p| p == ["-draw_mouse", "0"]));
        assert!(args.windows(2).any(|p| p == ["-i", ":0.0+19,37"]));
        assert_eq!(settings.output(area), (500, 500));
    }

    #[test]
    fn readiness_requires_a_real_frame_report() {
        let mut progress = Progress::default();
        progress.accept(b"frame=0\nprogress=continue\nfra");
        assert_eq!(progress.frames, 0);
        progress.accept(b"me=   12\nPermission denied\nprogress=end\n");
        assert_eq!(progress.frames, 12);
        assert_eq!(progress.error, "Permission denied");
        progress.accept(&[b'x'; 8000]);
        assert_eq!(progress.partial.len(), 2048);
    }

    #[test]
    #[ignore = "requires system FFmpeg, libx264 and AAC; synthetic frames and silence only"]
    fn two_synthetic_audio_inputs_and_one_video_finish_in_a_seekable_mp4() {
        let path = child::program().unwrap();
        let mut cmd = child::command(&path);
        progress_output(&mut cmd);
        cmd.args(["-re", "-f", "lavfi", "-i", "color=black:s=128x96:r=25"]);
        for _ in 0..2 {
            cmd.args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
        }
        cmd.args(["-t", "2"]);
        let settings = Settings {
            microphone: true,
            system: true,
            fps: 25,
            codec: crate::video::Codec::H264,
            ..Default::default()
        };
        let name = codec::select(
            settings,
            (128, 96),
            &child::query(&path, &["-encoders"]).unwrap(),
        )
        .unwrap();
        codec::output(&mut cmd, settings, (128, 96), name);
        let dir = std::env::temp_dir().join(format!("snimzo-ffmpeg-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let movie = Movie::create(&dir).unwrap();
        let stop = AtomicBool::new(false);
        run(
            cmd,
            &movie,
            &stop,
            name,
            || None,
            |_| stop.store(true, Ordering::Release),
        )
        .unwrap();
        let saved = movie.publish("synthetic", "mp4").unwrap();
        let file = std::fs::read(&saved).unwrap();
        std::fs::remove_file(saved).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert!(stop.load(Ordering::Acquire));
        for token in [b"ftyp", b"avc1", b"mp4a", b"moov"] {
            assert!(file.windows(4).any(|p| p == token));
        }
    }
}
