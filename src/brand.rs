//! The same master icon is used for desktop launchers, the title and About.
use gpui::{div, img, prelude::*, px, Div, Image, ImageFormat};
use std::sync::{Arc, OnceLock};

pub const PRODUCT: &str = "Snimzo";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROJECT: &str = "https://github.com/nisaev/snimzo";
pub const DEVELOPER: &str = "https://github.com/nisaev";
#[cfg(windows)]
pub const ENCODER_NOTICES: &str = concat!(
    "https://github.com/nisaev/snimzo/blob/v",
    env!("CARGO_PKG_VERSION"),
    "/THIRD_PARTY_NOTICES.md#ffmpeg"
);

pub fn logo(size: f32) -> Div {
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    let data = ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../assets/snimzo-128.png").to_vec(),
        ))
    });
    div()
        .size(px(size))
        .flex_none()
        .child(img(data.clone()).size_full())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum License {
    Snimzo,
    Gpui,
    Rust,
    Ffmpeg,
    Dependencies,
}

impl License {
    pub fn body(self) -> &'static str {
        match self {
            Self::Snimzo => include_str!("../LICENSE"),
            Self::Gpui => include_str!("../licenses/GPUI-Apache-2.0.txt"),
            Self::Rust => include_str!("../licenses/Rust-Apache-2.0.txt"),
            Self::Ffmpeg => include_str!("../licenses/FFmpeg-GPL-3.0.txt"),
            #[cfg(windows)]
            Self::Dependencies => include_str!("../licenses/Windows-dependencies.txt"),
            #[cfg(target_os = "linux")]
            Self::Dependencies => include_str!("../licenses/Linux-dependencies.txt"),
            #[cfg(target_os = "macos")]
            Self::Dependencies => include_str!("../licenses/macOS-dependencies.txt"),
        }
    }
}

// Keep the notices available in portable builds, even offline. Only lay
// out one page at a time. Split on a line boundary wherever possible.
pub fn notice_pages() -> &'static [&'static str] {
    static PAGES: OnceLock<Vec<&str>> = OnceLock::new();
    PAGES.get_or_init(|| {
        let mut pages = Vec::new();
        let mut remaining = License::Dependencies.body();
        while !remaining.is_empty() {
            let limit = remaining.floor_char_boundary(12_000);
            let end = if limit == remaining.len() {
                limit
            } else {
                remaining[..limit].rfind('\n').map_or(limit, |i| i + 1)
            };
            let (page, rest) = remaining.split_at(end);
            pages.push(page);
            remaining = rest;
        }
        pages
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_build_embeds_every_notice_in_order() {
        let pages = notice_pages();
        assert!(pages.len() > 1);
        assert!(pages.iter().all(|p| !p.is_empty() && p.len() <= 12_000));
        assert_eq!(pages.concat(), License::Dependencies.body());
        assert!(License::Dependencies.body().contains("gpui 0.2.2"));
    }

    #[test]
    fn original_work_and_third_party_code_have_separate_license_texts() {
        assert!(License::Snimzo.body().contains("Copyright (c) 2026 DD"));
        assert!(License::Gpui.body().contains("Zed Industries"));
        assert!(License::Rust.body().contains("Apache License"));
        assert!(License::Ffmpeg
            .body()
            .contains("GNU GENERAL PUBLIC LICENSE"));
        assert_eq!(PROJECT, env!("CARGO_PKG_REPOSITORY"));
        assert!(PROJECT.starts_with(DEVELOPER));
        assert_eq!(PRODUCT.to_ascii_lowercase(), env!("CARGO_PKG_NAME"));
    }
}
