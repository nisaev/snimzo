//! FFmpeg consumes only our interleaved AVI stream. It gets neither a
//! capture device nor a user-selected file name. Output is an already-open,
//! seekable file descriptor so MP4 can be finalized on ordinary pipe EOF.
mod options;
mod program;

use super::{stream, Codec, Container, Settings};
use crate::windows::{io::timestamped_stem, window::Rect};
use options::Plan;
pub(crate) use program::verified_ffmpeg;
use program::Program;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) fn executable() -> Result<PathBuf, String> {
    Program::find().map(|p| p.path)
}

fn recording_stem(stem: &str) -> String {
    let timestamp = stem
        .split_once('_')
        .map_or(stem, |(_, timestamp)| timestamp);
    trf!("Запись_{timestamp}", "Recording_{timestamp}")
}

pub(super) struct Encoder {
    child: Child,
    name: &'static str,
    errors: mpsc::Receiver<String>,
    pending: Pending,
    stem: String,
    extension: &'static str,
}

impl Encoder {
    pub(super) fn open(settings: Settings, area: Rect, folder: &Path) -> Result<Self, String> {
        settings.validate(area)?;
        let program = Program::find()?;
        let plan = Plan::select(&program, settings, settings.output(area));
        let pending = Pending::new(folder).map_err(|e| {
            trf!(
                "Не удалось создать видео в выбранной папке ({e}).",
                "Could not create a video file in the selected folder ({e})."
            )
        })?;
        let output = pending.file.as_ref().unwrap().try_clone().map_err(|e| {
            trf!(
                "Не удалось передать файл кодеру ({e}).",
                "Could not pass the output file to the encoder ({e})."
            )
        })?;
        let mut cmd = program.command();
        cmd.args([
            "-abort_on",
            "empty_output+empty_output_stream",
            "-analyzeduration",
            "1",
            "-probesize",
            "32",
            "-f",
            stream::FORMAT,
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-map_metadata",
            "-1",
        ]);
        plan.configure(&mut cmd);
        if settings.audio() {
            cmd.args([
                "-map",
                "0:a:0",
                "-c:a",
                "aac",
                "-b:a",
                &format!("{}k", settings.audio_kbps),
                "-ar",
                "48000",
                "-ac",
                "2",
            ]);
        } else {
            cmd.arg("-an");
        }
        let format = match settings.container {
            Container::Mkv => "matroska",
            Container::Mp4 => {
                if settings.codec == Codec::Hevc {
                    cmd.args(["-tag:v", "hvc1"]);
                }
                "mp4"
            }
        };
        // fd: (unlike pipe:) honors seeking when the inherited handle is
        // a regular file. FFmpeg never needs to reopen or truncate a path.
        let mut child = cmd
            .args(["-f", format, "-fd", "1", "fd:"])
            .stdin(Stdio::piped())
            .stdout(Stdio::from(output))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                trf!(
                    "Не удалось запустить FFmpeg ({e}). {}",
                    "Could not start FFmpeg ({e}). {}",
                    program::installation_hint()
                )
            })?;
        drop(cmd);

        let stderr = child.stderr.take().expect("piped stderr");
        let (send, errors) = mpsc::sync_channel(1);
        if let Err(e) = thread::Builder::new()
            .name("snimzo-encoder-log".into())
            .spawn(move || {
                let _ = send.send(last_errors(stderr));
            })
        {
            terminate(&mut child);
            return Err(trf!(
                "Не удалось запустить чтение ошибок FFmpeg ({e}).",
                "Could not start reading FFmpeg diagnostics ({e})."
            ));
        }
        Ok(Self {
            child,
            name: plan.name(),
            errors,
            pending,
            stem: recording_stem(&timestamped_stem()),
            extension: settings.container.extension(),
        })
    }

    pub(super) fn name(&self) -> &str {
        self.name
    }

    pub(super) fn take_input(&mut self) -> Result<ChildStdin, String> {
        self.child.stdin.take().ok_or_else(|| {
            tr!(
                "Вход кодера уже открыт.",
                "The encoder input is already open."
            )
            .into()
        })
    }

    pub(super) fn stalled(mut self) -> String {
        terminate(&mut self.child);
        self.pending.interrupted(
            tr!(
                "FFmpeg не отвечает. Передача видео остановлена.",
                "FFmpeg stopped responding. Video transfer has stopped."
            )
            .into(),
            self.extension,
        )
    }

    /// The caller has dropped its AVI writer, closing the last stdin handle.
    pub(super) fn finish(mut self) -> Result<PathBuf, String> {
        drop(self.child.stdin.take());
        let status = wait_limited(&mut self.child, Duration::from_secs(30)).map_err(|e| {
            self.pending.interrupted(
                trf!(
                    "FFmpeg не завершил запись ({e}).",
                    "FFmpeg could not finish the recording ({e})."
                ),
                self.extension,
            )
        })?;
        if !status.success() {
            let msg = self
                .errors
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or_default();
            let reason = trf!(
                "Ошибка кодирования видео ({}). {msg}",
                "Video encoding failed ({}). {msg}",
                self.name
            );
            return Err(self.pending.interrupted(reason, self.extension));
        }
        self.pending.publish(&self.stem, self.extension)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // This also unblocks an outstanding write to a stalled FFmpeg.
        terminate(&mut self.child);
    }
}

fn terminate(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        let _ = wait_for(child, Duration::from_secs(2));
    }
}

fn wait_for(child: &mut Child, limit: Duration) -> io::Result<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= limit {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                tr!("истекло время ожидания", "operation timed out"),
            ));
        }
        thread::sleep(Duration::from_millis(12));
    }
}

fn wait_limited(child: &mut Child, limit: Duration) -> io::Result<ExitStatus> {
    let result = wait_for(child, limit);
    if result.is_err() {
        terminate(child);
    }
    result
}

fn last_errors(mut stream: impl Read) -> String {
    // Always drain stderr while FFmpeg runs. Keep only the tail, even for
    // hours-long sessions. Prefer the actual reason over generic exit codes.
    const LIMIT: usize = 8192;
    let mut tail = Vec::with_capacity(LIMIT);
    let mut block = [0; 4096];
    let mut truncated = false;
    loop {
        match stream.read(&mut block) {
            Ok(0) => break,
            Ok(n) => {
                if n + tail.len() > LIMIT {
                    truncated = true;
                    tail.drain(..n + tail.len() - LIMIT);
                }
                tail.extend_from_slice(&block[..n]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if truncated {
        if let Some(position) = tail.iter().position(|&b| b == b'\n') {
            if position + 1 < tail.len() {
                tail.drain(..=position);
            }
        }
    }
    let text = String::from_utf8_lossy(&tail);
    let useful = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with("Svt[info]") && !line.starts_with("Svt[warn]")
        })
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    useful.chars().take(360).collect()
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
}

struct Pending {
    path: PathBuf,
    file: Option<File>,
    retain: bool,
}

impl Pending {
    fn new(folder: &Path) -> io::Result<Self> {
        if !folder.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!(
                    "нужен полный путь к папке",
                    "an absolute folder path is required"
                ),
            ));
        }
        if !folder.is_dir() {
            match fs::create_dir(folder) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && folder.is_dir() => {}
                Err(e) => return Err(e),
            }
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".snimzo-video-{:x}-{id:x}.tmp", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(&path)
            {
                Ok(f) => {
                    return Ok(Self {
                        path,
                        file: Some(f),
                        retain: false,
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!(
                "нет свободного имени для записи",
                "no available recording file name"
            ),
        ))
    }

    /// A failed encoder may still have written recoverable packets, e.g.
    /// full MKV clusters. Distinguish such files from playable results and
    /// from cancellation before any frame was accepted.
    fn interrupted(&mut self, reason: String, ext: &str) -> String {
        let Some(file) = self.file.take() else {
            return reason;
        };
        if file.metadata().is_ok_and(|m| m.len() == 0) {
            return reason;
        }
        self.retain = true;
        let _ = file.sync_all();
        trf!(
            "{reason}\nНезавершённый файл .{ext} оставлен для восстановления. Он может не воспроизводиться.\n{}",
            "{reason}\nThe incomplete .{ext} file was kept for recovery. It may not play.\n{}",
            self.path.display()
        )
    }

    /// Only called after FFmpeg exits successfully. A device or rename error
    /// must never discard what may be the only copy of a completed recording.
    fn publish(&mut self, stem: &str, ext: &str) -> Result<PathBuf, String> {
        let file = self.file.take().unwrap();
        let recovery = |reason: io::Error| {
            trf!(
                "Не удалось завершить сохранение. Временный файл оставлен для восстановления.\n{}\nЗамените расширение .tmp на .{ext} и проверьте запись.\n{reason}",
                "Could not finish saving. The temporary file was kept for recovery.\n{}\nChange the extension from .tmp to .{ext} and check the recording.\n{reason}",
                self.path.display()
            )
        };
        // Even a metadata error (e.g. a disconnected drive) is not proof
        // that the recording is empty. Preserve it unless we know for sure.
        self.retain = true;
        if file.metadata().map_err(recovery)?.len() == 0 {
            self.retain = false;
            return Err(tr!(
                "Не удалось сохранить видеозапись. Кодер вернул пустой файл.",
                "Could not save the recording. The encoder returned an empty file."
            )
            .into());
        }
        file.sync_all().map_err(recovery)?;
        drop(file);
        let source: Vec<_> = self.path.as_os_str().encode_wide().chain([0]).collect();
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let mut retries = 5;
        for index in 0..10_000 {
            let name = if index == 0 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem} ({index}).{ext}")
            };
            let target = self.path.with_file_name(name);
            let destination: Vec<_> = target.as_os_str().encode_wide().chain([0]).collect();
            // The final filename only appears after a successful, atomic
            // rename. No MOVEFILE_REPLACE_EXISTING and no cross-volume move.
            loop {
                if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } != 0 {
                    return Ok(target);
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::AlreadyExists {
                    break;
                }
                if err.raw_os_error() != Some(ERROR_SHARING_VIOLATION) || retries == 0 {
                    return Err(recovery(err));
                }
                // A short-lived reader can hold the just-closed file open.
                retries -= 1;
                thread::sleep(Duration::from_millis(30));
            }
        }
        Err(recovery(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!(
                "нет свободного имени видеозаписи",
                "no available video file name"
            ),
        )))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.retain {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, time::SystemTime};

    #[test]
    fn recording_file_name_follows_the_ui_language_and_keeps_the_timestamp() {
        use crate::i18n::{set, Language};
        set(Language::English);
        assert_eq!(
            recording_stem("Snimzo_2026-03-08_09-05-42-007"),
            "Recording_2026-03-08_09-05-42-007"
        );
        set(Language::Russian);
        assert_eq!(
            recording_stem("Snimzo_2026-03-08_09-05-42-007"),
            "Запись_2026-03-08_09-05-42-007"
        );
    }

    fn probe(program: &Program, path: &Path, args: &[&str]) -> String {
        let output = program
            .base()
            .args(["-v", "error"])
            .args(args)
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn packet_times(verifier: &Program, path: &Path, track: &str) -> Vec<f64> {
        let rows = probe(
            verifier,
            path,
            &[
                "-select_streams",
                track,
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ],
        );
        let mut times: Vec<_> = rows
            .lines()
            .filter_map(|row| row.split(',').next()?.parse::<f64>().ok())
            .collect();
        times.sort_unstable_by(f64::total_cmp);
        times
    }

    fn delayed_audio(verifier: &Program, decoder: &Program, dir: &Path, container: Container) {
        const RATE: usize = 48_000;
        const TICK: usize = RATE / 25;
        const DELAY: usize = 5760;
        const MARKERS: [usize; 2] = [1152, RATE - 1152];
        // Two 2 ms bipolar pulses, one in the first block on the left,
        // the other in the withheld tail on the right.
        let mut pcm = vec![0u8; RATE * 4];
        for (channel, start) in MARKERS.into_iter().enumerate() {
            for n in 0..96 {
                let offset = (start + n) * 4 + channel * 2;
                let pulse: i16 = if n < 48 { 16_000 } else { -16_000 };
                pcm[offset..offset + 2].copy_from_slice(&pulse.to_le_bytes());
            }
        }
        let settings = Settings {
            container,
            hardware: false,
            fps: 25,
            system: true,
            ..Default::default()
        };
        let area = Rect {
            left: 0,
            top: 0,
            right: 128,
            bottom: 96,
        };
        let mut encoder = Encoder::open(settings, area, dir).unwrap();
        let mut input =
            stream::Stream::new(encoder.take_input().unwrap(), 128, 96, 25, true).unwrap();
        let frame = vec![80; 128 * 96 * 4];
        let mut sent = 0;
        for tick in 1..=25 {
            input.video(&frame).unwrap();
            let ready = (tick * TICK).saturating_sub(DELAY);
            if ready > sent {
                input.audio(&pcm[sent * 4..ready * 4]).unwrap();
                sent = ready;
            }
        }
        assert_eq!(RATE - sent, DELAY);
        input.audio(&pcm[sent * 4..]).unwrap();
        drop(input);
        let path = encoder.finish().unwrap();
        let video = packet_times(verifier, &path, "v:0");
        let audio = packet_times(verifier, &path, "a:0");
        let decoded = decoder
            .command()
            .arg("-i")
            .arg(&path)
            .args([
                "-map", "0:a:0", "-ac", "2", "-ar", "48000", "-f", "s16le", "pipe:1",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        fs::remove_file(path).unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(video.len(), 25);
        assert!(
            (video[24] - video[0] - 0.960).abs() < 0.002,
            "{container:?}: {video:?}"
        );
        // MP4 and MKV may account for one AAC priming packet differently.
        // Both tracks must span the same second despite the 120 ms buffer.
        assert!(!audio.is_empty());
        assert!(
            (audio[0] - video[0]).abs() < 0.024,
            "{container:?}: {audio:?}"
        );
        assert!(
            (audio.last().unwrap() - video[0] - 1.0).abs() < 0.024,
            "{container:?}: {audio:?}"
        );
        let bytes = &decoded.stdout;
        assert_eq!(bytes.len() % 4, 0);
        assert!((bytes.len() / 4).abs_diff(RATE) <= 2048);
        let mut peaks = [0; 2];
        for (channel, peak) in peaks.iter_mut().enumerate() {
            let offset = channel * 2;
            let (index, magnitude) = bytes
                .chunks_exact(4)
                .enumerate()
                .map(|(i, s)| {
                    let sample = i16::from_le_bytes([s[offset], s[offset + 1]]);
                    (i, sample.unsigned_abs())
                })
                .max_by_key(|&(_, magnitude)| magnitude)
                .unwrap();
            assert!(magnitude > 1000, "{container:?}: missing marker {channel}");
            assert!(
                index.abs_diff(MARKERS[channel]) <= 1200,
                "{container:?}: marker {channel} at {index}"
            );
            *peak = index;
        }
        // Measuring the distance between pulses cancels any AAC priming.
        assert!((peaks[1] - peaks[0]).abs_diff(MARKERS[1] - MARKERS[0]) <= 192);
        eprintln!("{container:?} delayed stereo AAC, 5760-sample tail, peaks {peaks:?}");
    }

    #[test]
    #[ignore = "requires pinned FFmpeg and ffprobe, only synthetic GDI frames and test tones"]
    fn cursor_loss_keeps_every_av1_frame_and_aac_in_one_recording() {
        let verifier = Program::probe();
        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snimzo-cursor-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let area = Rect {
            left: 0,
            top: 0,
            right: 64,
            bottom: 64,
        };
        let settings = Settings {
            hardware: false,
            cursor: true,
            codec: Codec::Av1,
            fps: 25,
            system: true,
            ..Default::default()
        };
        let mut encoder = Encoder::open(settings, area, &dir).unwrap();
        let mut input =
            stream::Stream::new(encoder.take_input().unwrap(), 64, 64, 25, true).unwrap();
        let sound = crate::windows::audio::recovery_audio();
        let mut blocks = sound.chunks_exact(1920 * 4);
        crate::windows::frames::tests::cursor_sequence(|pixels| {
            input.video(pixels).unwrap();
            input.audio(blocks.next().unwrap()).unwrap();
        });
        assert!(blocks.next().is_none());
        drop(input);
        let path = encoder.finish().unwrap();
        let video = packet_times(&verifier, &path, "v:0");
        let audio = packet_times(&verifier, &path, "a:0");
        let decoded = Program::find()
            .unwrap()
            .command()
            .arg("-i")
            .arg(&path)
            .args([
                "-map", "0:a:0", "-ac", "2", "-ar", "48000", "-f", "s16le", "pipe:1",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
        assert!(decoded.status.success());
        for (second, audible) in [
            (0, [true, true]),
            (2, [false, true]),
            (3, [false, false]),
            (5, [true, false]),
            (7, [true, true]),
        ] {
            let start = (second * 48000 + 24000) * 4;
            for (channel, expected) in audible.into_iter().enumerate() {
                let i = 2 * channel;
                let peak = decoded.stdout[start..start + 4800 * 4]
                    .chunks_exact(4)
                    .map(|pair| i16::from_le_bytes([pair[i], pair[i + 1]]).unsigned_abs())
                    .max()
                    .unwrap();
                assert!(
                    if expected { peak > 2000 } else { peak < 500 },
                    "second {second}, channel {channel}, peak {peak}"
                );
            }
        }
        eprintln!(
            "Verified decoded AAC through independent and simultaneous audio loss and recovery"
        );
        assert_eq!(video.len(), 201);
        for (i, time) in video.iter().enumerate() {
            assert!((time - i as f64 / 25.).abs() < 0.001, "frame {i} at {time}");
        }
        assert!(audio.first().is_some_and(|&t| t <= 0.0));
        assert!(audio.last().is_some_and(|&t| t >= 8.0));
        assert!(audio.windows(2).all(|p| p[1] - p[0] < 0.025));
        eprintln!("Verified 201 consecutive AV1 frames and continuous AAC across cursor loss and recovery");
    }

    #[test]
    #[ignore = "requires pinned FFmpeg and ffprobe, only synthetic frames and test pulses"]
    fn av1_variable_timestamps_and_aac_survive_quarter_scale() {
        let verifier = Program::probe();
        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snimzo-av1-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        // The input is constructed here, with no reference to GDI or WASAPI.
        let area = Rect {
            left: -96,
            top: 25,
            right: 1904,
            bottom: 2025,
        };
        let mut frame = vec![0u8; 2000 * 2000 * 4];
        let silence = [0u8; 1920 * 4]; // 48 kHz stereo, one video tick at 25 fps.
        let visible = [0, 1, 2, 6, 9, 13, 16, 24];
        for hardware in [true, false] {
            let settings = Settings {
                hardware,
                scale: 25,
                fps: 25,
                system: true,
                ..Default::default()
            };
            let mut encoder = Encoder::open(settings, area, &dir).unwrap();
            let name = encoder.name().to_owned();
            let mut input =
                stream::Stream::new(encoder.take_input().unwrap(), 2000, 2000, 25, true).unwrap();
            for tick in 0..25 {
                if visible.contains(&tick) {
                    frame[..8_000_000].fill(tick * 9);
                    input.video(&frame).unwrap();
                } else {
                    input.skip_video().unwrap();
                }
                input.audio(&silence).unwrap();
            }
            drop(input);
            let path = encoder.finish().unwrap();
            let streams = probe(
                &verifier,
                &path,
                &[
                    "-show_entries",
                    "stream=codec_name,width,height,sample_rate,channels,duration",
                    "-of",
                    "compact=p=0:nk=0",
                ],
            );
            let pts = packet_times(&verifier, &path, "v:0");
            fs::remove_file(path).unwrap();
            let video = streams
                .lines()
                .find(|line| line.contains("codec_name=av1"))
                .unwrap();
            let audio = streams
                .lines()
                .find(|line| line.contains("codec_name=aac"))
                .unwrap();
            for word in ["width=500", "height=500"] {
                assert!(video.split('|').any(|kv| kv == word), "{name}: {video}");
            }
            for word in ["sample_rate=48000", "channels=2"] {
                assert!(audio.split('|').any(|kv| kv == word), "{name}: {audio}");
            }
            for stream in [video, audio] {
                let duration = stream
                    .split('|')
                    .find_map(|s| s.strip_prefix("duration="))
                    .unwrap()
                    .parse::<f64>()
                    .unwrap();
                assert!((duration - 1.0).abs() < 0.022, "{name}: {stream}");
            }
            let actual: Vec<_> = pts.iter().map(|t| (t * 1000.).round() as i32).collect();
            assert_eq!(
                actual,
                visible.map(|t| i32::from(t) * 40),
                "{name}: {pts:?}"
            );
            eprintln!("{name} 2000×2000 → 500×500, 8 frames in 25 ticks, AAC 48 kHz");
        }
        let decoder = Program::find().unwrap();
        for container in [Container::Mp4, Container::Mkv] {
            delayed_audio(&verifier, &decoder, &dir, container);
        }
        // A cancelled or failed capture must leave neither an empty movie
        // nor any temporary video file when the process and pipe close.
        let settings = Settings {
            hardware: false,
            ..Default::default()
        };
        let mut cancelled = Encoder::open(settings, area, &dir).unwrap();
        let mut writer = cancelled.take_input().unwrap();
        drop(cancelled);
        assert!(writer.write_all(b"closed").is_err());
        drop(writer);
        let empty = Encoder::open(settings, area, &dir).unwrap();
        assert!(empty.finish().is_err());
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    #[ignore = "requires pinned FFmpeg and ffprobe, only synthetic frames"]
    fn packaged_encoders_preserve_codec_and_native_dimensions() {
        let verifier = Program::probe();
        let encoder = Program::find().unwrap();
        let listing = encoder
            .command()
            .arg("-encoders")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(listing.status.success());
        let lines = String::from_utf8(listing.stdout).unwrap();
        for name in [
            "libsvtav1",
            "libaom-av1",
            "libx264",
            "libx265",
            "aac",
            "h264_nvenc",
            "hevc_nvenc",
            "av1_nvenc",
            "h264_amf",
            "hevc_amf",
            "av1_amf",
            "h264_qsv",
            "hevc_qsv",
            "av1_qsv",
        ] {
            assert!(
                lines
                    .lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(name)),
                "missing encoder {name}"
            );
        }
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("snimzo-codecs-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (codec, container, w, h, expected) in [
            (Codec::Av1, Container::Mp4, 192, 108, "av1"),
            (Codec::Av1, Container::Mkv, 48, 48, "av1"),
            (Codec::H264, Container::Mp4, 321, 177, "h264"),
            (Codec::Hevc, Container::Mkv, 259, 149, "hevc"),
        ] {
            let area = Rect {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            let settings = Settings {
                codec,
                container,
                hardware: false,
                fps: 25,
                video_kbps: (codec == Codec::Av1).then_some(750),
                ..Default::default()
            };
            let mut writer = Encoder::open(settings, area, &dir).unwrap();
            let mut avi = stream::Stream::new(
                writer.take_input().unwrap(),
                w as u32,
                h as u32,
                settings.fps,
                false,
            )
            .unwrap();
            let mut frame = vec![0; (w * h * 4) as usize];
            for index in 0..10u8 {
                frame.fill(index * 20);
                avi.video(&frame).unwrap();
            }
            drop(avi);
            let movie = writer.finish().unwrap();
            let streams = probe(
                &verifier,
                &movie,
                &[
                    "-show_entries",
                    "stream=codec_name,width,height",
                    "-of",
                    "compact=p=0:nk=0",
                ],
            );
            fs::remove_file(movie).unwrap();
            let streams = streams.trim();
            assert_eq!(streams.lines().count(), 1, "{streams}");
            for value in [
                format!("codec_name={expected}"),
                format!("width={w}"),
                format!("height={h}"),
            ] {
                assert!(streams.split('|').any(|kv| kv == value), "{streams}");
            }
            eprintln!("{container:?} {streams}");
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn bounded_errors_consume_the_pipe() {
        let mut bytes = vec![b'a'; 80000];
        bytes.extend_from_slice(b"\nencoder failure");
        let mut input = &bytes[..];
        let tail = last_errors(&mut input);
        assert!(input.is_empty());
        assert_eq!(tail, "encoder failure");
        assert_eq!(
            last_errors(&b"Svt[info]: setup\nDisk full\n"[..]),
            "Disk full"
        );
    }

    #[test]
    fn failed_rename_keeps_only_successfully_encoded_nonempty_files() {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("snimzo-recovery-{}-{stamp}", std::process::id()));
        for ext in ["mp4", "mkv"] {
            let mut ready = Pending::new(&dir).unwrap();
            ready.file.as_mut().unwrap().write_all(b"complete").unwrap();
            let original = ready.path.clone();
            // '?' cannot be used in a Windows file name.
            let error = ready.publish("invalid?name", ext).unwrap_err();
            drop(ready);
            assert!(error.contains(original.to_str().unwrap()));
            assert!(error.contains(&format!(".{ext}")));
            assert_eq!(fs::read(&original).unwrap(), b"complete");
            fs::remove_file(original).unwrap();
        }
        let mut empty = Pending::new(&dir).unwrap();
        assert!(empty.publish("empty", "mp4").is_err());
        drop(empty);
        // Cancellation before capture starts still discards the temporary file.
        let mut cancelled = Pending::new(&dir).unwrap();
        cancelled
            .file
            .as_mut()
            .unwrap()
            .write_all(b"incomplete")
            .unwrap();
        drop(cancelled);
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unfinished_nonempty_container_is_retained_and_not_published() {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("snimzo-partial-{}-{stamp}", std::process::id()));
        for ext in ["mp4", "mkv"] {
            let mut empty = Pending::new(&dir).unwrap();
            assert_eq!(empty.interrupted("error".into(), ext), "error");
            drop(empty);
            let mut partial = Pending::new(&dir).unwrap();
            partial
                .file
                .as_mut()
                .unwrap()
                .write_all(b"partial")
                .unwrap();
            let path = partial.path.clone();
            let note = partial.interrupted("disk error".into(), ext);
            drop(partial);
            assert!(note.contains("disk error") && note.contains(path.to_str().unwrap()));
            assert!(note.contains(ext) && note.contains("может не воспроизводиться"));
            assert_eq!(path.extension().unwrap(), "tmp");
            assert_eq!(fs::read(&path).unwrap(), b"partial");
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn publishing_never_overwrites_or_leaves_unfinished_frames() {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snimzo-movie-{}-{stamp}", std::process::id()));
        let mut first = Pending::new(&dir).unwrap();
        first.file.as_mut().unwrap().write_all(b"first").unwrap();
        let a = first.publish("Запись", "mp4").unwrap();
        let mut second = Pending::new(&dir).unwrap();
        second.file.as_mut().unwrap().write_all(b"second").unwrap();
        let b = second.publish("Запись", "mp4").unwrap();
        drop(Pending::new(&dir).unwrap());
        assert_eq!(fs::read(&a).unwrap(), b"first");
        assert_eq!(fs::read(&b).unwrap(), b"second");
        assert_eq!(b.file_name().unwrap(), "Запись (1).mp4");
        fs::remove_file(a).unwrap();
        fs::remove_file(b).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
