//! Only encoding preferences and cursor visibility survive a recording.
//! The device switches are deliberately absent from the storage format.
use super::{Codec, Container, Settings};
use crate::platform::setup::load_video_profile;

impl Settings {
    pub fn load_defaults() -> Result<Self, String> {
        match load_video_profile()? {
            Some(data) => Self::decode_profile(data).ok_or_else(|| {
                tr!(
                    "Сохранённые параметры записи недоступны. Используются исходные настройки.",
                    "Saved recording settings are unavailable. Using the defaults."
                )
                .into()
            }),
            None => Ok(Self::default()),
        }
    }

    /// Validate before the settings transaction starts. None resets the profile.
    pub(crate) fn defaults_payload(self) -> Result<Option<[u8; 16]>, String> {
        self.validate_parameters()?;
        let data = self.encode_profile();
        if Self::decode_profile(data).is_none() {
            return Err(tr!(
                "Некорректные параметры записи.",
                "Invalid recording settings."
            )
            .into());
        }
        let custom = data != Self::default().encode_profile();
        Ok(custom.then_some(data))
    }

    #[cfg(test)]
    pub fn save_defaults(self) -> Result<(), String> {
        crate::platform::setup::save_video_profile(self.defaults_payload()?)
    }

    fn encode_profile(self) -> [u8; 16] {
        let mut data = [0; 16];
        data[..4].copy_from_slice(b"SNV1");
        data[4] = match self.codec {
            Codec::Av1 => 0,
            Codec::H264 => 1,
            Codec::Hevc => 2,
        };
        data[5] = match self.container {
            Container::Mp4 => 0,
            Container::Mkv => 1,
        };
        data[6] = u8::from(self.cursor) | (u8::from(self.hardware) << 1);
        data[7] = self.scale as u8;
        data[8] = self.fps as u8;
        data[9] = self.quality as u8;
        data[10..12].copy_from_slice(&(self.audio_kbps as u16).to_le_bytes());
        data[12..].copy_from_slice(&self.video_kbps.unwrap_or(0).to_le_bytes());
        data
    }

    pub(crate) fn decode_profile(data: [u8; 16]) -> Option<Self> {
        if &data[..4] != b"SNV1" || data[6] & !3 != 0 {
            return None;
        }
        let video = u32::from_le_bytes(data[12..].try_into().ok()?);
        let audio = u16::from_le_bytes(data[10..12].try_into().ok()?) as u32;
        if !matches!(data[8], 15 | 24 | 30 | 50 | 60)
            || !matches!(audio, 64 | 96 | 128 | 160 | 192 | 256 | 320)
        {
            return None;
        }
        let settings = Settings {
            codec: match data[4] {
                0 => Codec::Av1,
                1 => Codec::H264,
                2 => Codec::Hevc,
                _ => return None,
            },
            container: match data[5] {
                0 => Container::Mp4,
                1 => Container::Mkv,
                _ => return None,
            },
            microphone: false,
            system: false,
            cursor: data[6] & 1 != 0,
            hardware: data[6] & 2 != 0,
            scale: u32::from(data[7]),
            fps: u32::from(data[8]),
            quality: u32::from(data[9]),
            video_kbps: (video != 0).then_some(video),
            audio_kbps: audio,
        };
        settings.validate_parameters().ok()?;
        Some(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_resets_defaults_ignores_devices_and_rejects_unsupported_choices() {
        let defaults = Settings::default();
        let sources = Settings {
            microphone: true,
            system: true,
            ..defaults
        };
        assert_eq!(defaults.defaults_payload().unwrap(), None);
        assert_eq!(sources.defaults_payload().unwrap(), None);
        let custom = Settings {
            scale: 75,
            ..sources
        };
        assert_eq!(
            custom.defaults_payload().unwrap(),
            Some(custom.encode_profile())
        );
        for invalid in [
            Settings { fps: 25, ..custom },
            Settings {
                audio_kbps: 127,
                ..custom
            },
            Settings {
                video_kbps: Some(0),
                ..custom
            },
            Settings {
                scale: 266,
                ..custom
            },
        ] {
            assert!(invalid.defaults_payload().is_err());
        }
    }

    #[test]
    fn encoding_defaults_round_trip_without_permission_to_record_audio() {
        for codec in [Codec::Av1, Codec::H264, Codec::Hevc] {
            for container in [Container::Mp4, Container::Mkv] {
                for video_kbps in [None, Some(250), Some(100_000)] {
                    let settings = Settings {
                        microphone: true,
                        system: true,
                        cursor: false,
                        hardware: false,
                        codec,
                        container,
                        scale: 25,
                        fps: 24,
                        quality: 64,
                        video_kbps,
                        audio_kbps: 192,
                    };
                    settings.save_defaults().unwrap();
                    let loaded = Settings::load_defaults().unwrap();
                    assert_eq!(
                        loaded,
                        Settings {
                            microphone: false,
                            system: false,
                            ..settings
                        }
                    );
                    assert_eq!(loaded.encode_profile(), settings.encode_profile());
                }
            }
        }
        Settings::default().save_defaults().unwrap();
        assert_eq!(load_video_profile().unwrap(), None);
        assert_eq!(Settings::load_defaults().unwrap(), Settings::default());
    }

    #[test]
    fn unknown_or_invalid_prefs_are_rejected_without_partial_activation() {
        let seed = Settings::default().encode_profile();
        for (index, bad) in [
            (0, 0),
            (3, b'2'),
            (4, 3),
            (5, 2),
            (6, 4),
            (7, 0),
            (8, 21),
            (9, 101),
            (10, 65),
            (15, 255),
        ] {
            let mut data = seed;
            data[index] = bad;
            assert!(Settings::decode_profile(data).is_none());
        }
    }
}
