# DD>Snimzo

Snimzo is a small local screenshot editor and screen recorder. DD is the developer and Snimzo is the product. Use **DD>Snimzo** for the wordmark, **Snimzo** for application and folder names, and `snimzo` for executables and package identifiers. English is the primary language for documentation, GitHub, commits and releases. Keep the application bilingual in English and Russian. System language is the initial choice, with English as fallback.

## User experience

- Keep the interface compact. No accounts, telemetry, upload service, capture history, web view or background service. The idle Windows process owns the tray icon and shortcuts. Keep GPUI, DirectX, pixels and encoders in a short-lived session. Restore the icon when Explorer restarts.
- On Windows, register Print Screen for a region and Ctrl+Print Screen for all monitors. Use RegisterHotKey and handle conflicts without closing other apps. Keep capture accessible through the tray. Use a distinct **Record screen (video)** action.
- Freeze the desktop before region selection. On Windows and X11, suggest visible window bounds, client areas and supported controls. Click to accept, use Tab, Shift+Tab or scroll to cycle and drag for manual selection. Show physical dimensions. Handle mixed DPI, negative origins, Esc and right-click.
- Preserve the custom Windows title strip, minimize and close buttons. Let users drag the free header, double-click to maximize and resize from every edge or corner. Keep actions reachable at small sizes.
- Offer Copy, Save, Save as and Annotate after capture. Keep all export options in the editor. Ctrl+S saves to a unique file in the chosen folder, initially Documents/Snimzo on Windows. Ctrl+Shift+S opens the system picker. Support PNG, JPEG quality 50–100 and BMP. Preserve work on cancellation or failure. Confirm before discarding unsaved edits.
- Keep pen, arrows, lines, shapes, opaque cover, highlighter, spotlight, blur, pixelation, cropping, multiline text and high-contrast numbered steps. Support sizing in original pixels, fill and color, editable text, selection, movement, resizing, duplication, ordering, deletion, undo and redo. Export only the final flattened pixels at cropped resolution.
- Use one Settings window with General, Saving, Video and About. Hide unavailable controls on each platform. Save settings together and reset only the selected tab. Show DD, project and developer links, MIT and third-party licenses in About.

## Recording

Select the area first and start only on a separate user action. Show the resulting dimensions and support MP4/MKV, AV1/H.264/HEVC, 10–100% scaling in each dimension, frame rate, quality or bitrate, cursor visibility and audio bitrate. Default to AV1, MP4, 30 fps, 100% and AAC at 128 kbps when audio is enabled. A 2000 × 2000 source at 25% must yield 500 × 500 while recording.

System audio and microphone are independent and initially off on every recording. Offer the default microphone and active device list, plus a live level meter only during microphone setup. Stop monitoring on deselection, closure and before recording. Pause the meter while minimized. Never substitute another input for a missing explicit device. Do not retain audio samples, source switches, device IDs or capture coordinates.

Provide an obvious stop action. On Windows, exclude recording controls from capture or keep them hidden. Use the tray and register Ctrl+Shift+F11 only for the recording. X11 can use the same shortcut if free. On Wayland, respect portal consent. On macOS, respect screen capture permission and never substitute a camera for the screen.

## Code and distribution

- Use Rust standard library, native platform APIs and the official GPUI 0.2.2 crate from Zed. GPUI is the only direct Cargo dependency. Keep separate locked graphs for Windows and Unix. Do not add a framework, runtime, plugin or direct dependency without approval.
- Keep model, rendering, input, video and platform adapters separate. Use explicit ownership and RAII at FFI boundaries. Split independent agent tasks by file and agree on interfaces before editing.
- FFmpeg is the only external encoder. Use fixed trusted locations and verification on Windows. Keep downloads opt-in and limited to the public setup tool. Pin the official Gyan archive and every extracted file. Verify locally generated offline installers against the inputs. Never search PATH for the encoder.
- The per-user Windows installer sets up sign-in, a shortcut, uninstall information and Print Screen. Preserve the previous keyboard preference on upgrades and restore it on removal if appropriate. Verify ownership and hashes before changing an existing installation. Keep user screenshots, recordings, separate FFmpeg installs and unrelated data intact. Portable launch must not change startup or keyboard settings.
- Keep the [public repository](https://github.com/nisaev/snimzo) and release notes in English. Build locally. Keep credentials, private configuration, capture data, shared directories and compiled artifacts out of Git. Publish tested downloads and SHA-256 checksums in Releases. Keep both manifests, tag and filenames aligned. Use MIT for original work and preserve third-party notices.
- Follow the workstation's security policy. Treat sandbox inputs and outputs as untrusted on Windows, even after copying or unpacking. Never execute them on the Windows host. Do not run ShareX. Use Playwright for visual checks only. Computer Use is prohibited.
- Run formatting, tests and optimized builds against the lockfiles. Tests should use synthetic frames and audio. Keep hardware catalog checks separate from stream activation. Never use a user's screen, microphone, system audio or clipboard as test data. Report which platforms and integrations actually ran.
