//! Capture settings and common validation for the panel and encoding thread.
#[cfg(windows)]
mod encoder;
#[cfg(windows)]
mod engine;
mod profile;
#[cfg(windows)]
mod stream;

#[cfg(unix)]
pub use crate::desktop::recorder::{check_encoder, record};
use crate::platform::window::Rect;
#[cfg(windows)]
pub(crate) use encoder::verified_ffmpeg;
#[cfg(windows)]
pub use engine::record;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Av1,
    H264,
    Hevc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
}
impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub microphone: bool,
    pub system: bool,
    pub cursor: bool,
    pub hardware: bool,
    pub container: Container,
    pub codec: Codec,
    pub scale: u32,
    pub fps: u32,
    pub quality: u32,
    pub video_kbps: Option<u32>,
    pub audio_kbps: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            microphone: false,
            system: false,
            cursor: true,
            hardware: true,
            container: Container::Mp4,
            codec: Codec::Av1,
            scale: 100,
            fps: 30,
            quality: 75,
            video_kbps: None,
            audio_kbps: 128,
        }
    }
}
impl Settings {
    pub fn output(self, area: Rect) -> (u32, u32) {
        let scale = |len: i32| {
            ((len.max(0) as u64 * self.scale as u64 + 50) / 100).min(u32::MAX as u64) as u32
        };
        (scale(area.width()), scale(area.height()))
    }
    pub fn audio(self) -> bool {
        self.microphone || self.system
    }

    fn validate_parameters(self) -> Result<(), String> {
        if !(10..=100).contains(&self.scale)
            || !(1..=100).contains(&self.quality)
            || !(10..=60).contains(&self.fps)
            || !(64..=320).contains(&self.audio_kbps)
            || self
                .video_kbps
                .is_some_and(|kbps| !(250..=100_000).contains(&kbps))
        {
            return Err(tr!(
                "Проверьте параметры записи.",
                "Check the recording settings."
            )
            .into());
        }
        Ok(())
    }

    pub fn validate(self, area: Rect) -> Result<(), String> {
        self.validate_parameters()?;
        let (w, h) = self.output(area);
        if w.min(h) < 16 {
            return Err(tr!(
                "Кадр меньше 16 пикселей. Увеличьте масштаб или область.",
                "The frame must be at least 16 × 16 pixels. Increase the scale or select a larger area."
            ).into());
        }
        if area.width().max(area.height()) > 16_384 || w.max(h) > 8192 {
            return Err(tr!(
                "Слишком большой кадр. Уменьшите масштаб или область.",
                "The frame is too large. Reduce the scale or select a smaller area."
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(windows)]
pub fn check_encoder() -> Result<(), String> {
    encoder::executable().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_both_axes_preserves_odd_sizes_and_offsets() {
        let mut settings = Settings::default();
        let area = Rect {
            left: -1900,
            top: -17,
            right: 100,
            bottom: 1983,
        };
        assert_eq!(settings.codec, Codec::Av1);
        assert_eq!(settings.audio_kbps, 128);
        assert!(!settings.audio());
        for (percent, size) in [(100, 2000), (75, 1500), (50, 1000), (25, 500)] {
            settings.scale = percent;
            settings.validate(area).unwrap();
            assert_eq!(settings.output(area), (size, size));
        }
        settings.scale = 100;
        assert_eq!(
            settings.output(Rect {
                right: 101,
                bottom: 1982,
                ..area
            }),
            (2001, 1999)
        );
    }

    #[test]
    fn independent_sound_sources_and_invalid_settings() {
        for microphone in [false, true] {
            for system in [false, true] {
                let s = Settings {
                    microphone,
                    system,
                    ..Default::default()
                };
                assert_eq!(s.audio(), microphone || system);
            }
        }
        let area = Rect {
            left: 20,
            top: 10,
            right: 80,
            bottom: 70,
        };
        let s = Settings {
            scale: 25,
            ..Default::default()
        };
        assert!(s.validate(area).is_err());
        assert!(Settings { scale: 50, ..s }.validate(area).is_ok());
        assert!(Settings {
            fps: 400,
            scale: 50,
            ..s
        }
        .validate(area)
        .is_err());
    }
}
