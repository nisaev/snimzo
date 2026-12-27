//! Recording is optional. None of these paths are needed for screenshots.
//! Only a local X11 desktop has a supported region-capture backend here.

#[cfg(target_os = "linux")]
mod child;
#[cfg(target_os = "linux")]
mod codec;
#[cfg(target_os = "linux")]
mod movie;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "linux")]
mod shortcut;
#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "linux")]
pub use pulse::{default_microphone, microphones, monitor_microphone};
#[cfg(target_os = "linux")]
pub use shortcut::stop_shortcut_available;
#[cfg(target_os = "linux")]
pub use x11::{can_record, check_encoder, record};

// An AVFoundation capture-device index can refer to a camera after a
// hotplug. Never substitute one for an unambiguous screen-only source.
#[cfg(not(target_os = "linux"))]
pub use unavailable::*;

#[cfg(not(target_os = "linux"))]
mod unavailable {
    use crate::{
        desktop::{Microphone, Rect},
        video::Settings,
    };
    use std::{
        path::PathBuf,
        sync::{atomic::AtomicBool, Arc},
    };

    fn error() -> String {
        tr!(
            "Запись видео на этой платформе пока недоступна.",
            "Video recording is not yet available on this platform."
        )
        .into()
    }

    pub fn can_record() -> bool {
        false
    }
    pub fn check_encoder() -> Result<(), String> {
        Err(error())
    }
    pub fn microphones() -> Result<Vec<Microphone>, String> {
        Err(error())
    }
    pub fn default_microphone() -> Result<Microphone, String> {
        Err(error())
    }
    pub fn monitor_microphone(
        _: Option<&str>,
        _: &AtomicBool,
        _: impl FnMut(f32),
    ) -> Result<(), String> {
        Err(error())
    }
    pub fn record(
        _: Settings,
        _: Rect,
        _: Option<String>,
        _: Arc<AtomicBool>,
        _: impl FnOnce(String) + Send + 'static,
    ) -> Result<PathBuf, String> {
        Err(error())
    }
}
