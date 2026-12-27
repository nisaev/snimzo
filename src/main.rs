#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod app;
mod bitmap;
mod brand;
mod document;
mod geometry;
mod ink;
mod preferences;
mod video;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use desktop as platform;

fn main() {
    app::run();
}
