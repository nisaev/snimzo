<p align="center">
  <img src="assets/snimzo-128.png" width="92" height="92" alt="Snimzo icon">
</p>
<h1 align="center">DD&gt;Snimzo</h1>
<p align="center">
  Capture a region, mark it up and copy it. Record the same region when a still image falls short.
</p>
<p align="center">
  <a href="https://github.com/nisaev/snimzo/releases/download/v0.3.0/Snimzo-Setup-0.3.0-x64.exe"><b>Download for Windows</b></a> ·
  <a href="https://github.com/nisaev/snimzo/releases/tag/v0.3.0">All downloads</a> ·
  <a href="BUILDING.md">Build from source</a> ·
  <a href="LICENSE">MIT license</a>
</p>

Snimzo is a lightweight screenshot editor and screen recorder by [DD](https://github.com/nisaev). It uses Rust, [GPUI](https://gpui.rs/) and native desktop APIs. The Windows tray process starts the editor or recorder only when needed. Captures stay on your device.

## Get Snimzo 0.3.0

| Platform | Download | What to expect |
| --- | --- | --- |
| Windows 10 and 11 x64 | [Setup](https://github.com/nisaev/snimzo/releases/download/v0.3.0/Snimzo-Setup-0.3.0-x64.exe) | Tray, global shortcuts, screenshots, editing and optional recording |
| Windows x64 | [Portable app](https://github.com/nisaev/snimzo/releases/download/v0.3.0/snimzo.exe) | Run directly without changing startup or Windows shortcut settings |
| Debian 13 amd64 | [Debian package](https://github.com/nisaev/snimzo/releases/download/v0.3.0/snimzo_0.3.0_amd64.deb) | Linux preview with launcher, X11 capture, Wayland portal and optional X11 recording |
| Linux x86-64 | [Portable archive](https://github.com/nisaev/snimzo/releases/download/v0.3.0/snimzo-0.3.0-linux-amd64.tar.gz) | Same preview, requires glibc 2.41 or newer and compatible desktop libraries |
| macOS | [Build instructions](BUILDING.md#macos) | Source preview for screenshots and annotation. No prebuilt Mac app in this release |

[SHA-256 checksums](https://github.com/nisaev/snimzo/releases/download/v0.3.0/SHA256SUMS.txt) are available for the release downloads. The Windows binaries are unsigned.

### Windows setup

1. Open **Snimzo-Setup-0.3.0-x64.exe** and choose **Install Snimzo with screen recording**. Setup downloads about 75 MB directly from [Gyan’s FFmpeg 9.1 Full release](https://github.com/GyanD/codexffmpeg/releases/tag/9.1). It verifies the archive, executable, license and build description. Windows needs its built-in `tar.exe` with 7z support for this step.
2. To install on another PC without internet access, select **Keep an offline installer in Downloads**. Alternatively, choose **Save the offline installer only** to create the full package without changing this PC. Copy the resulting `Snimzo-Setup-0.3.0-offline-x64.exe` to the other PC and run it there.
3. For screenshots alone, choose **Install screenshots only**. This mode works offline.

Setup installs in `%LOCALAPPDATA%\Programs\Snimzo`, adds a Start menu shortcut, starts Snimzo at sign-in and assigns Print Screen to Snimzo for your account. If another app owns a shortcut, free it there. Snimzo retries automatically. Windows may require signing out and back in. Uninstallation restores the previous Print Screen preference if it is still under Snimzo's control, and keeps your captures.

For portable recording, put the verified `ffmpeg.exe` from the same **9.1 Full** build beside `snimzo.exe`. The app also recognizes the matching per-user WinGet installation. See [the pinned hashes and licenses](THIRD_PARTY_NOTICES.md#ffmpeg).

## Take a screenshot

Press **Print Screen** and hover over the area you want. Click the highlighted window, its contents or an individual control. Use **Tab**, **Shift+Tab** or the mouse wheel to cycle through candidates. Drag to draw a custom rectangle. **Esc** or right-click cancels.

Press **Ctrl+Print Screen** to capture the entire Windows desktop across all monitors. In the preview, choose **Copy**, **Save**, **Save as** or **Annotate**. Quick saves use unique names in `Documents\Snimzo` on Windows. The default format is PNG. JPEG with adjustable quality and BMP are also available.

### Editor shortcuts

| Action | Keys |
| --- | --- |
| Open the editor from the preview | **E** |
| Select, move or resize an annotation | **V**, then drag a shape or handle |
| Pen, arrow, rectangle, ellipse, opaque cover | **1** to **5** |
| Text, numbered steps | **T**, **N** |
| Line, highlighter, spotlight | **L**, **H**, **S** |
| Pixelate, blur, crop | **P**, **B**, **C** |
| Adjust stroke, text or number size | **[** and **]**, or **Shift** + scroll |
| New line, apply text, edit selected text | **Shift+Enter**, **Enter**, **F2** |
| Duplicate, delete, undo, redo | **Ctrl+D**, **Delete**, **Ctrl+Z**, **Ctrl+Shift+Z** |
| Move a selection by 1 or 10 pixels | Arrow keys, or **Shift** + arrow keys |
| Zoom, fit | **+**, **−**, **0** |
| Copy, save, save as | **Ctrl+C**, **Ctrl+S**, **Ctrl+Shift+S** |

For confidential details, use the **opaque cover** tool. Blur and pixelation can leave information visible. Copy and save flatten the final image at its cropped resolution. While editing text, **Ctrl+Shift+C** copies the screenshot. On macOS, use **Command** in place of **Ctrl**.

## Record a region

Right-click the Windows tray icon and choose **Record screen (video)**. Select a region, check the output dimensions, then click **Start recording**.

- Defaults are AV1 in MP4, 30 fps and 100% scale. Switch to H.264, HEVC or MKV, adjust quality or bitrate, and choose whether to include the pointer.
- Scaling applies to both dimensions while recording. A 2000 × 2000 region at 25% produces a 500 × 500 video.
- Microphone and system audio start off for every recording. Enable either or both. The microphone selector starts with the system default and shows a live level meter. Audio defaults to AAC at 128 kbps.
- Stop with **Ctrl+Shift+F11** when available, the Windows tray menu or the recording controls. Snimzo saves videos in a subfolder of your capture folder.

## Settings and privacy

Open **Settings** to choose the interface language, tray click action, automatic window selection, editor behavior, save location, image format and video defaults. The interface follows the system language and uses English unless it detects Russian. The **About** tab links to the project, developer and license texts.

Snimzo has no account, upload service, telemetry or capture history. It stores preferences locally. It does not save microphone choices or enable an audio source for a later recording. Desktop clipboard managers and screenshot portals may keep their own copies.

## Linux and macOS previews

The Unix versions use a small launcher. Use `snimzo --region`, `snimzo --full` or `snimzo --settings` directly or assign them to shortcuts in your desktop settings. These previews do not install a resident tray or global screenshot shortcuts.

- **Linux** needs a working Vulkan driver. Wayland capture uses the desktop screenshot portal. X11 supports window suggestions and `snimzo --video` with system FFmpeg. For audio, use PulseAudio or the PulseAudio compatibility service in PipeWire. For image copying, install wl-clipboard on Wayland or GTK 3 or xclip on X11. Quick saves default to `~/Pictures/Snimzo` if Pictures exists.
- **macOS** captures the main display after you grant Screen Recording permission. Quick saves default to `~/Documents/Snimzo` if Documents exists. macOS and Wayland recording are unavailable in this version.

## Development

[Build and test locally](BUILDING.md) · [Report an issue](https://github.com/nisaev/snimzo/issues) · [Third-party notices](THIRD_PARTY_NOTICES.md)

Copyright © 2026 DD. Snimzo's own code and artwork are released under the [MIT license](LICENSE). GPUI, Rust dependencies and FFmpeg retain their respective licenses.
