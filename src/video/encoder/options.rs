//! Use the same filter graph and codec options for the hardware smoke check
//! and the actual recording. A detected GPU model alone isn't proof that its
//! encoder supports this particular output size, rate or driver version.
use super::{program::Program, wait_limited};
use crate::video::{Codec, Settings};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Backend {
    Nvidia,
    Intel,
    Amd,
    Software,
}
use Backend::*;

pub(super) struct Plan {
    settings: Settings,
    width: u32,
    height: u32,
    backend: Backend,
}

impl Plan {
    pub(super) fn select(program: &Program, settings: Settings, size: (u32, u32)) -> Self {
        let (width, height) = size;
        let mut plan = Self {
            settings,
            width,
            height,
            backend: Software,
        };
        // Most 4:2:0 hardware encoders need even dimensions. Avoid silent
        // truncation or padding. Software preserves each requested pixel.
        if settings.hardware && !plan.odd() && width.min(height) >= 128 {
            for backend in [Nvidia, Intel, Amd] {
                plan.backend = backend;
                if plan.probe(program) {
                    return plan;
                }
            }
        }
        plan.backend = Software;
        plan
    }

    fn odd(&self) -> bool {
        (self.width | self.height) & 1 != 0
    }

    pub(super) fn name(&self) -> &'static str {
        match (self.settings.codec, self.backend) {
            (Codec::Av1, Nvidia) => "av1_nvenc",
            (Codec::H264, Nvidia) => "h264_nvenc",
            (Codec::Hevc, Nvidia) => "hevc_nvenc",
            (Codec::Av1, Intel) => "av1_qsv",
            (Codec::H264, Intel) => "h264_qsv",
            (Codec::Hevc, Intel) => "hevc_qsv",
            (Codec::Av1, Amd) => "av1_amf",
            (Codec::H264, Amd) => "h264_amf",
            (Codec::Hevc, Amd) => "hevc_amf",
            // SVT-AV1 disables adaptive quantization below 64 pixels in
            // either dimension, making its bitrate mode unusable there.
            (Codec::Av1, Software) if self.width.min(self.height) < 64 => "libaom-av1",
            (Codec::Av1, Software) => "libsvtav1",
            (Codec::H264, Software) => "libx264",
            (Codec::Hevc, Software) => "libx265",
        }
    }

    fn probe(&self, program: &Program) -> bool {
        let mut cmd = program.command();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=size=64x64:rate={}", self.settings.fps),
        ]);
        self.configure(&mut cmd);
        let Ok(mut child) = cmd
            .args(["-an", "-frames:v", "1", "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        matches!(wait_limited(&mut child,Duration::from_millis(1500)),Ok(status) if status.success())
    }

    pub(super) fn configure(&self, cmd: &mut Command) {
        let s = self.settings;
        let pixel_format = match self.backend {
            Intel => "nv12",
            Software if self.odd() && s.codec != Codec::Av1 => "yuv444p",
            _ => "yuv420p",
        };
        // Top-down RGB desktop pixels, square output pixels and an explicit
        // color matrix avoid player-dependent BT.601 / BT.709 substitutions.
        let filter = format!(
            "scale={}:{}:flags=bicubic:out_color_matrix=bt709:out_range=tv,setsar=1",
            self.width, self.height
        );
        cmd.args([
            "-filter_threads",
            "4",
            "-vf",
            &filter,
            "-pix_fmt",
            pixel_format,
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-c:v",
            self.name(),
            // Empty AVI chunks advance time without supplying pixels. Keep
            // those genuine gaps, rather than loading the encoder with copies.
            "-fps_mode:v",
            "passthrough",
            "-g",
            &(s.fps * 2).to_string(),
        ]);
        match self.backend {
            Nvidia => {
                cmd.args(["-preset", "p3", "-tune", "ll"]);
            }
            Intel => {
                cmd.args(["-preset", "veryfast", "-async_depth", "2"]);
            }
            Amd => {
                cmd.args(["-preset", "speed"]);
            }
            Software => match s.codec {
                Codec::Av1 if self.name() == "libaom-av1" => {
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
                    // RTC greatly reduces memory vs. the random-access preset.
                    let workload =
                        u64::from(self.width) * u64::from(self.height) * u64::from(s.fps);
                    let preset = if workload > 128_000_000 {
                        "11"
                    } else if workload > 64_000_000 {
                        "10"
                    } else {
                        "8"
                    };
                    cmd.args([
                        "-preset",
                        preset,
                        "-svtav1-params",
                        "lp=3:rtc=1:pred-struct=1:tune=1",
                    ]);
                }
                Codec::H264 => {
                    cmd.args(["-preset", "veryfast", "-tune", "zerolatency"]);
                }
                Codec::Hevc => {
                    let params = if self.width.min(self.height) < 32 {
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
            },
        }
        if let Some(kbps) = s.video_kbps {
            // In particular, SVT-AV1 RTC requires CBR, not VBR.
            if matches!(self.backend, Nvidia | Amd) {
                cmd.args(["-rc", "cbr"]);
            }
            let rate = format!("{kbps}k");
            cmd.args([
                "-b:v",
                &rate,
                "-minrate",
                &rate,
                "-maxrate",
                &rate,
                "-bufsize",
                &format!("{}k", kbps * 2),
            ]);
        } else {
            let q = quantizer(s.codec, s.quality);
            match self.backend {
                Nvidia => {
                    cmd.args(["-rc", "vbr", "-cq", &q.to_string(), "-b:v", "0"]);
                }
                Intel => {
                    cmd.args(["-global_quality", &q.min(51).to_string()]);
                }
                Amd => {
                    let qp = if s.codec == Codec::Av1 { q * 4 } else { q }.to_string();
                    cmd.args(["-rc", "cqp", "-qp_i", &qp, "-qp_p", &qp]);
                }
                Software => {
                    cmd.args(["-crf", &q.to_string()]);
                }
            }
        }
    }
}

// Default 75/100 -> AV1 QP 28, AVC CRF 20, HEVC CRF 23.
fn quantizer(codec: Codec, quality: u32) -> u32 {
    let (base, range) = match codec {
        Codec::Av1 => (18, 40),
        Codec::H264 => (12, 32),
        Codec::Hevc => (15, 32),
    };
    base + ((100 - quality.clamp(1, 100)) * range + 49) / 99
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quality_changes_monotonically_for_each_codec() {
        for (c, default) in [(Codec::Av1, 28), (Codec::H264, 20), (Codec::Hevc, 23)] {
            assert_eq!(quantizer(c, 75), default);
            for k in 1..100 {
                assert!(quantizer(c, k) >= quantizer(c, k + 1));
            }
        }
    }

    #[test]
    fn narrow_av1_frame_keeps_bitrate_control() {
        let mut plan = Plan {
            settings: Settings {
                video_kbps: Some(1500),
                ..Default::default()
            },
            width: 63,
            height: 128,
            backend: Software,
        };
        assert_eq!(plan.name(), "libaom-av1");
        plan.width = 64;
        assert_eq!(plan.name(), "libsvtav1");
    }

    #[test]
    fn odd_output_is_preserved_and_rate_mode_is_exclusive() {
        for codec in [Codec::Av1, Codec::H264, Codec::Hevc] {
            for video_kbps in [None, Some(3250)] {
                let plan = Plan {
                    settings: Settings {
                        codec,
                        video_kbps,
                        ..Default::default()
                    },
                    width: 501,
                    height: 333,
                    backend: Software,
                };
                let mut cmd = Command::new("unused");
                plan.configure(&mut cmd);
                let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
                assert!(args.iter().any(|a| a.starts_with("scale=501:333:")));
                assert!(args.windows(2).any(|p| p == ["-fps_mode:v", "passthrough"]));
                assert!(args.contains(&if codec == Codec::Av1 {
                    "yuv420p"
                } else {
                    "yuv444p"
                }));
                assert_eq!(args.contains(&"-crf"), video_kbps.is_none());
                assert_eq!(args.contains(&"3250k"), video_kbps.is_some());
            }
        }
    }
}
