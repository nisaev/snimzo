<p align="center">
  <img src="assets/snimzo-128.png" width="92" height="92" alt="Snimzo icon">
</p>
<h1 align="center">DD&gt;Snimzo</h1>
<p align="center">
  Capture a region, mark it up and copy it. Record the same region when a still image falls short.
</p>
<p align="center">
  <a href="https://github.com/nisaev/snimzo/releases/download/v0.3.4/Snimzo-Setup-0.3.4-x64.exe"><b>Windows offline setup</b></a> ·
  <a href="https://github.com/nisaev/snimzo/releases/download/v0.3.1/Snimzo-0.3.1-macOS-universal.zip"><b>Download for Mac</b></a> ·
  <a href="https://github.com/nisaev/snimzo/releases">All downloads</a> ·
  <a href="BUILDING.md">Build from source</a> ·
  <a href="LICENSE">MIT license</a>
</p>

Snimzo is a lightweight screenshot editor and screen recorder by [DD](https://github.com/nisaev). It uses Rust, [GPUI](https://gpui.rs/) and native desktop APIs. The Windows tray process starts the editor or recorder only when needed. Captures stay on your device.

## Get Snimzo

**Windows 0.3.4** shows the running version when you hover over the tray icon. The macOS and Linux previews remain at **0.3.1**.

| Platform | Download | What to expect |
| --- | --- | --- |
| Windows 10 and 11 x64 | [Offline setup](https://github.com/nisaev/snimzo/releases/download/v0.3.4/Snimzo-Setup-0.3.4-x64.exe) | Includes FFmpeg for local recording, the tray app, shortcuts and editor |
| Windows x64 | [Portable app](https://github.com/nisaev/snimzo/releases/download/v0.3.4/snimzo.exe) | Run directly without changing startup or Windows shortcut settings |
| Debian 13 amd64 | [Debian package](https://github.com/nisaev/snimzo/releases/download/v0.3.1/snimzo_0.3.1_amd64.deb) | Linux preview with launcher, X11 capture, Wayland portal and optional X11 recording |
| Linux x86-64 | [Portable archive](https://github.com/nisaev/snimzo/releases/download/v0.3.1/snimzo-0.3.1-linux-amd64.tar.gz) | Same preview, requires glibc 2.41 or newer and compatible desktop libraries |
| macOS 12+ | [Universal ZIP](https://github.com/nisaev/snimzo/releases/download/v0.3.1/Snimzo-0.3.1-macOS-universal.zip) · [Apple Silicon](https://github.com/nisaev/snimzo/releases/download/v0.3.1/Snimzo-0.3.1-macOS-arm64.zip) · [Intel](https://github.com/nisaev/snimzo/releases/download/v0.3.1/Snimzo-0.3.1-macOS-x86_64.zip) | Preview with main-display screenshots, cropping and annotation. Ad hoc signed, without Apple notarization |

Verify downloads using the [Windows 0.3.4 checksums](https://github.com/nisaev/snimzo/releases/download/v0.3.4/SHA256SUMS.txt) or the [macOS and Linux 0.3.1 checksums](https://github.com/nisaev/snimzo/releases/download/v0.3.1/SHA256SUMS.txt). The Windows binaries are unsigned.

### Windows setup

**Updating from 0.3.3** — Close any open Snimzo windows after finishing your recording. Right-click the tray icon and choose **Check for updates**. Select **OK** to download and install 0.3.4. Once Snimzo restarts, hover over the tray icon to confirm the new version.

From 0.3.2 or earlier, finish any recording, close the editor and exit Snimzo from the tray. Download **[Snimzo-Setup-0.3.4-x64.exe](https://github.com/nisaev/snimzo/releases/download/v0.3.4/Snimzo-Setup-0.3.4-x64.exe)**, run it and confirm the installation. That single file works on a disconnected PC. It includes a verified FFmpeg 9.1 executable, the component licenses and the build information. No codec pack or extra installer is needed.

Setup installs in `%LOCALAPPDATA%\Programs\Snimzo`, adds a Start menu shortcut, starts Snimzo at sign-in and assigns Print Screen to Snimzo for your account. If another app owns a shortcut, free it there. Snimzo retries automatically. Windows may require signing out and back in. Uninstallation restores the previous Print Screen preference if it is still under Snimzo's control, and keeps your captures.

Starting with 0.3.3, the installed tray app checks the latest stable release on GitHub once a day while idle. Turn this off in **Settings → General → Check GitHub for updates automatically**. Use **Check for updates** in the tray menu at any time, including when automatic checks are off. Snimzo asks before downloading the offline installer. It checks the size and SHA-256 against the GitHub release metadata and waits for all Snimzo windows to close before restarting. The portable app only checks on request and offers to open the release page.

For portable recording, put the verified `ffmpeg.exe` from the Snimzo setup beside `snimzo.exe`. The app also accepts the previously supported Gyan 9.1 Full build beside the app or in its known per-user WinGet location. Upgrades keep a complete verified Gyan installation. See [the encoder sources and license information](THIRD_PARTY_NOTICES.md#ffmpeg).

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
- If the microphone or system output disappears, recording continues. Missing audio becomes silence on the same timeline. The Windows default follows device changes. A microphone chosen by name waits for that device to return. Snimzo also skips missing mouse pointers and brief frame transfer failures.
- Stop with **Ctrl+Shift+F11** when available, the Windows tray menu or the recording controls. Snimzo saves videos in a subfolder of your capture folder.

## Settings and privacy

Open **Settings** to choose the interface language, tray click action, automatic window selection, editor behavior, save location, image format and video defaults. The interface follows the system language and uses English unless it detects Russian. The **About** tab links to the project, developer and license texts.

Snimzo has no account, upload service, telemetry or capture history. Update checks contact GitHub over HTTPS without sending capture content, file paths or device IDs. GitHub receives ordinary connection information such as your IP address. All capture tools work offline. It stores preferences locally. It does not save microphone choices or enable an audio source for a later recording. Desktop clipboard managers and screenshot portals may keep their own copies.

## Linux and macOS previews

The Unix versions use a small launcher. Use `snimzo --region`, `snimzo --full` or `snimzo --settings` directly or assign them to shortcuts in your desktop settings. These previews do not install a resident tray or global screenshot shortcuts.

- **Linux** needs a working Vulkan driver. Wayland capture uses the desktop screenshot portal. X11 supports window suggestions and `snimzo --video` with system FFmpeg. For audio, use PulseAudio or the PulseAudio compatibility service in PipeWire. For image copying, install wl-clipboard on Wayland or GTK 3 or xclip on X11. Quick saves default to `~/Pictures/Snimzo` if Pictures exists.
- **macOS** users can download the Universal ZIP for either Mac, unzip it and move Snimzo.app to Applications. This preview has an ad hoc signature and has not been notarized by Apple. Review [Apple’s guidance about downloaded applications](https://support.apple.com/en-us/102445) if macOS warns at launch. Allow screen recording in System Settings when you first take a screenshot. Snimzo captures the main display and saves to `~/Documents/Snimzo` if Documents exists. Video is not yet available on macOS or Wayland.

## Development

[Build and test locally](BUILDING.md) · [Report an issue](https://github.com/nisaev/snimzo/issues) · [Third-party notices](THIRD_PARTY_NOTICES.md)

Copyright © 2026 DD. Snimzo's own code and artwork are released under the [MIT license](LICENSE). GPUI, Rust dependencies and FFmpeg retain their respective licenses.
