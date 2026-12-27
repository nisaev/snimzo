//! Software encoders only. Choose another implementation of AV1 when
//! needed, never another codec or a rounded frame size.

use crate::video::{Codec, Container, Settings};
use std::process::Command;

pub(super) fn select(
    s: Settings,
    (width, height): (u32, u32),
    available: &str,
) -> Result<&'static str, String> {
    let has = |name| {
        available
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some(name))
    };
    if s.audio() && !has("aac") {
        return Err(tr!(
            "В FFmpeg нет кодера AAC.",
            "This FFmpeg build lacks an AAC encoder."
        )
        .into());
    }
    let even = (width | height) & 1 == 0;
    match s.codec {
        Codec::Av1 if even && width.min(height) >= 64 && has("libsvtav1") => Ok("libsvtav1"),
        Codec::Av1 if has("libaom-av1") => Ok("libaom-av1"),
        Codec::Av1 if width.min(height) >= 64 && has("libsvtav1") => Ok("libsvtav1"),
        Codec::H264 if has("libx264") => Ok("libx264"),
        Codec::Hevc if has("libx265") => Ok("libx265"),
        _ => Err(tr!(
            "В FFmpeg нет подходящего кодера для выбранного формата и размера кадра.",
            "This FFmpeg build lacks a suitable encoder for the requested codec and frame size."
        )
        .into()),
    }
}

fn crf(s: Settings) -> u32 {
    let (base, range) = match s.codec {
        Codec::Av1 => (18, 40),
        Codec::H264 => (12, 32),
        Codec::Hevc => (15, 32),
    };
    base + ((100 - s.quality.clamp(1, 100)) * range + 49) / 99
}

pub(super) fn output(cmd: &mut Command, s: Settings, (w, h): (u32, u32), name: &str) {
    let format = if (w | h) & 1 != 0 && s.codec != Codec::Av1 {
        "yuv444p"
    } else {
        "yuv420p"
    };
    cmd.args([
        "-map",
        "0:v:0",
        "-filter_threads",
        "4",
        "-vf",
        &format!("scale={w}:{h}:flags=bicubic:out_color_matrix=bt709:out_range=tv,setsar=1"),
        "-pix_fmt",
        format,
        "-color_range",
        "tv",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-fps_mode:v",
        "vfr",
        "-g",
        &(s.fps * 2).to_string(),
        "-c:v",
        name,
    ]);
    match s.codec {
        Codec::Av1 if name == "libaom-av1" => {
            cmd.args([
                "-usage",
                "realtime",
                "-cpu-used",
                "8",
                "-row-mt",
                "1",
                "-lag-in-frames",
                "0",
                "-threads:v",
                "4",
            ]);
            if s.video_kbps.is_none() {
                cmd.args(["-b:v", "0"]);
            }
        }
        Codec::Av1 => {
            cmd.args([
                "-preset",
                "10",
                "-svtav1-params",
                "lp=4:pred-struct=1:tune=1",
            ]);
        }
        Codec::H264 => {
            cmd.args(["-preset", "veryfast", "-tune", "zerolatency"]);
        }
        Codec::Hevc => {
            let params = if w.min(h) < 32 {
                "log-level=error:pools=4:ctu=16"
            } else {
                "log-level=error:pools=4"
            };
            cmd.args([
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-x265-params",
                params,
            ]);
        }
    }
    if let Some(rate) = s.video_kbps {
        let target = format!("{rate}k");
        cmd.args([
            "-b:v",
            &target,
            "-minrate",
            &target,
            "-maxrate",
            &target,
            "-bufsize",
            &format!("{}k", rate * 2),
        ]);
    } else {
        cmd.args(["-crf", &crf(s).to_string()]);
    }
    if s.audio() {
        // Pulse devices have independent clocks. Compensate drift before
        // mixing them and retain a single stereo AAC track.
        let sync = "aresample=48000:async=1000:first_pts=0";
        if s.microphone && s.system {
            cmd.args([
                "-filter_complex",
                &format!("[1:a]{sync}[mic];[2:a]{sync}[sys];[mic][sys]amix=inputs=2:duration=longest:dropout_transition=0[mix]"),
                "-map", "[mix]",
            ]);
        } else {
            cmd.args(["-map", "1:a:0", "-af", sync]);
        }
        cmd.args([
            "-ar",
            "48000",
            "-ac",
            "2",
            "-c:a",
            "aac",
            "-b:a",
            &format!("{}k", s.audio_kbps),
        ]);
    } else {
        cmd.arg("-an");
    }
    let muxer = match s.container {
        Container::Mp4 => "mp4",
        Container::Mkv => "matroska",
    };
    // fd 1 is our private, newly created regular file. Opening this fixed
    // procfs alias keeps it seekable even for older FFmpeg's MP4 muxer.
    cmd.args(["-map_metadata", "-1", "-f", muxer, "-y", "/proc/self/fd/1"]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: Settings, size: (u32, u32)) -> Vec<String> {
        let available =
            " V..... libsvtav1\n V..... libaom-av1\n V..... libx264\n V..... libx265\n A..... aac";
        let name = select(s, size, available).unwrap();
        let mut cmd = Command::new("/usr/bin/ffmpeg");
        output(&mut cmd, s, size, name);
        cmd.get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn scaling_codec_and_audio_follow_user_choices() {
        let mut s = Settings::default();
        let av1 = args(s, (500, 500));
        assert!(av1.iter().any(|v| v.starts_with("scale=500:500:")));
        assert!(av1.iter().any(|v| v == "libsvtav1"));
        assert!(av1.iter().any(|v| v == "-an"));
        assert!(av1.windows(2).any(|p| p == ["-crf", "28"]));
        assert!(args(s, (43, 61)).iter().any(|v| v == "libaom-av1"));
        assert!(select(s, (500, 500), "V..... libx264").is_err());
        s.codec = Codec::H264;
        s.microphone = true;
        s.system = true;
        s.container = Container::Mkv;
        s.video_kbps = Some(3500);
        let mixed = args(s, (501, 499));
        for expected in ["libx264", "yuv444p", "3500k", "matroska", "aac", "128k"] {
            assert!(mixed.iter().any(|v| v == expected));
        }
        assert!(mixed.iter().any(|v| v.contains("amix=inputs=2")));
        assert!(!mixed.iter().any(|v| v == "-crf"));
        s.codec = Codec::Hevc;
        s.system = false;
        let mic = args(s, (501, 499));
        assert!(mic.iter().any(|v| v == "libx265"));
        assert!(mic.iter().any(|v| v == "1:a:0"));
        assert!(!mic.iter().any(|v| v.contains("amix")));
    }
}
