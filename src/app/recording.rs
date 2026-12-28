//! A recording and its controls live in the short-lived GPUI process. The
//! resident tray can stop a recording even if no on-screen bar can be shown.
mod mic;
mod view;
fn supports_snap() -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::desktop::supports_snap()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cfg!(windows)
    }
}
use super::{close, tray, Rect, Session, Surface};
#[cfg(windows)]
use super::{native, signal, Monitor};
#[cfg(any(windows, not(test)))]
use crate::platform::io;
use crate::{
    brand::License,
    i18n::{self, Language},
    preferences::{ImageFormat, Preferences, TrayClick},
    video::{self, Settings},
};
use gpui::{
    prelude::*, px, size, AsyncApp, FocusHandle, KeyDownEvent, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
#[cfg(windows)]
use gpui::{Bounds, WindowKind};
use std::{
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Setup,
    Preparing,
    Recording,
    Stopping,
    Done,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    General,
    Saving,
    Video,
    About,
}
impl Tab {
    const ALL: [Self; 4] = [Self::General, Self::Saving, Self::Video, Self::About];
    fn available() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(|tab| {
            #[cfg(unix)]
            if *tab == Self::Video {
                return crate::desktop::can_record();
            }
            let _ = tab;
            true
        })
    }
    fn title(self) -> &'static str {
        match self {
            Self::General => tr!("Общие", "General"),
            Self::Saving => tr!("Сохранение", "Saving"),
            Self::Video => tr!("Видео", "Video"),
            Self::About => tr!("О программе", "About"),
        }
    }

    fn advance(self, backwards: bool) -> Self {
        let list: Vec<_> = Self::available().collect();
        let at = list.iter().position(|&t| t == self).unwrap_or_default();
        list[(at + if backwards { list.len() - 1 } else { 1 }) % list.len()]
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Start,
    Minimize,
    Page(Tab),
    ResetTab,
    OpenSite(&'static str),
    ReadLicense(License),
    NoticePage(usize),
    Language(Language),
    TrayClick(TrayClick),
    ToggleSnap,
    ToggleEdit,
    ToggleUpdates,
    Format(ImageFormat),
    Quality(u32),
    Browse,
    DefaultPath,
    MicList,
    PickMic(usize),
    RefreshMic,
    SaveDefaults,
    Stop,
    Cancel,
    Folder,
    Set(Settings),
}

struct Panel {
    session: Rc<Session>,
    focus: FocusHandle,
    #[cfg(unix)]
    inactive: bool,
    // None is the tray's settings-only mode. There is no capture target.
    area: Option<Rect>,
    settings: Settings,
    prefs: Preferences,
    tab: Tab,
    license: Option<License>,
    notice_page: usize,
    mic: mic::Mic,
    default_folder: Option<PathBuf>,
    video_path: Option<PathBuf>,
    stage: Stage,
    warning: Option<String>,
    result: Option<PathBuf>,
    encoder: String,
    elapsed: u64,
}

#[cfg(windows)]
fn bounds(monitor: Monitor, compact_for: Option<Rect>) -> Rect {
    let work = monitor.work;
    let compact = compact_for.is_some();
    let scale = monitor.dpi as f32 / 96.;
    let px = |v: f32| (v * scale).round() as i32;
    let width = px(if compact { 350. } else { 610. }).min((work.width() - 16).max(1));
    let height = px(if compact { 54. } else { 680. }).min((work.height() - 16).max(1));
    let rect = |left: i32, top: i32| Rect {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    let Some(area) = compact_for else {
        return rect(
            work.left + (work.width() - width) / 2,
            work.top + (work.height() - height) / 2,
        );
    };
    let gap = px(10.);
    let x = area.left.clamp(work.left, work.right - width);
    let y = area.top.clamp(work.top, work.bottom - height);
    for r in [
        rect(x, area.bottom + gap),
        rect(x, area.top - height - gap),
        rect(area.right + gap, y),
        rect(area.left - width - gap, y),
    ] {
        if r.left >= work.left
            && r.right <= work.right
            && r.top >= work.top
            && r.bottom <= work.bottom
        {
            return r;
        }
    }
    rect(
        work.left + (work.width() - width) / 2,
        (work.top + gap).min(work.bottom - height),
    )
}

impl Session {
    pub(super) fn open_recording_panel(
        self: &Rc<Self>,
        area: Option<Rect>,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        #[cfg(windows)]
        let target = bounds(Monitor::at_pointer(), None);
        let (settings, mut warning) = match Settings::load_defaults() {
            Ok(s) => (s, None),
            Err(message) => (Settings::default(), Some(message)),
        };
        let prefs = Preferences::load().unwrap_or_else(|e| {
            warning = Some(e);
            Preferences::default()
        });
        #[cfg(not(test))]
        let default_folder = io::documents_directory().ok();
        #[cfg(test)]
        let default_folder = Some(PathBuf::from(r"D:\Documents\Snimzo"));
        let seq = self.sequence.get().wrapping_add(1);
        self.sequence.set(seq);
        let title = trf!("Snimzo · Настройки {seq}", "Snimzo · Settings {seq}");
        let session = self.clone();
        let state = session.clone();
        #[cfg(windows)]
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui::point(px(0.), px(0.)),
                size(px(610.), px(680.)),
            ))),
            kind: WindowKind::PopUp,
            show: false,
            focus: false,
            is_minimizable: true,
            is_resizable: false,
            ..Default::default()
        };
        let panel = cx
            .update(|cx| {
                #[cfg(unix)]
                let options = WindowOptions {
                    window_decorations: super::unix::decorations(false),
                    window_bounds: Some(WindowBounds::centered(size(px(610.), px(680.)), cx)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(title.clone().into()),
                        ..Default::default()
                    }),
                    window_min_size: Some(size(px(410.), px(330.))),
                    app_id: Some("snimzo".into()),
                    ..Default::default()
                };
                cx.open_window(options, move |w, cx| {
                    let focus = cx.focus_handle();
                    w.focus(&focus);
                    w.on_window_should_close(cx, move |_, _| {
                        if state.busy.get() {
                            return false;
                        }
                        if let Some(stop) = state.recording.borrow().as_ref() {
                            stop.store(true, Ordering::Release);
                            false
                        } else {
                            true
                        }
                    });
                    cx.new(|_cx: &mut Context<Panel>| {
                        #[cfg(unix)]
                        _cx.observe_window_activation(w, |p, w, _| {
                            p.inactive = !w.is_window_active();
                        })
                        .detach();
                        let mut p = Panel {
                            #[cfg(unix)]
                            inactive: false,
                            session,
                            focus,
                            area,
                            settings,
                            prefs,
                            tab: Tab::General,
                            license: None,
                            notice_page: 0,
                            mic: mic::Mic::default(),
                            default_folder,
                            video_path: None,
                            stage: Stage::Setup,
                            warning,
                            result: None,
                            encoder: String::new(),
                            elapsed: 0,
                        };
                        p.refresh_folder();
                        p
                    })
                })
            })
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let handle = panel.into();
        #[cfg(windows)]
        let Some(hwnd) = native::by_title(&title) else {
            close(handle, cx);
            return Err(tr!(
                "Не найдено окно настроек.",
                "Could not locate the settings window."
            )
            .into());
        };
        #[cfg(windows)]
        if let Err(e) = native::place_panel(hwnd, target, false) {
            close(handle, cx);
            return Err(e);
        }
        let old = self.current.replace(Some(Surface {
            handle,
            #[cfg(windows)]
            hwnd,
        }));
        self.dirty.set(false);
        let _ = panel.update(cx, |_, w, _| {
            w.set_window_title(if area.is_some() {
                tr!("Snimzo · Запись экрана", "Snimzo · Screen recording")
            } else {
                tr!("Snimzo · Настройки", "Snimzo · Settings")
            });
            w.refresh();
        });
        #[cfg(all(windows, not(test)))]
        native::reveal(hwnd);
        if let Some(old) = old {
            close(old.handle, cx);
        }
        if !cfg!(test) && area.is_some() {
            cx.spawn(async move |cx| {
                let check = cx
                    .background_executor()
                    .spawn(async { video::check_encoder() })
                    .await;
                if let Err(error) = check {
                    let _ = panel.update(cx, |this, _, cx| {
                        if this.stage == Stage::Setup {
                            this.warning = Some(error);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        Ok(())
    }
}

enum Update {
    Ready(String, Instant),
    Finished(Result<PathBuf, String>, Instant),
}

#[cfg(all(test, windows))]
pub(super) fn check_preferences(session: &Session, cx: &mut AsyncApp) -> Result<(), String> {
    let surface = session.current.get().ok_or("missing preferences")?;
    let panel = surface
        .handle
        .downcast::<Panel>()
        .ok_or("wrong settings window")?;
    let dpi = panel
        .update(cx, |p, w, cx| {
            if p.area.is_some() || p.settings.audio() {
                return Err("settings must not contain a target or enabled inputs".to_string());
            }
            // Even a stale Start action must have no effect in the preferences window.
            p.action(Action::Start, w, cx);
            p.action(
                Action::Set(Settings {
                    scale: 25,
                    audio_kbps: 192,
                    ..Settings::default()
                }),
                w,
                cx,
            );
            Ok(w.scale_factor())
        })
        .map_err(|e| e.to_string())??;
    for language in [Language::English, Language::Russian] {
        for width in [410, 420, 495, 520, 548, 590, 610, 640, 970] {
            native::place_panel(
                surface.hwnd,
                Rect {
                    left: 10,
                    top: 10,
                    right: 10 + (width as f32 * dpi).round() as i32,
                    bottom: 10 + (624. * dpi).round() as i32,
                },
                false,
            )?;
            for tab in Tab::ALL {
                panel
                    .update(cx, |p, w, cx| {
                        p.action(Action::Language(language), w, cx);
                        p.action(Action::Page(tab), w, cx);
                        if tab == Tab::About {
                            let license = if width == 410 || width == 640 {
                                License::Dependencies
                            } else {
                                License::Snimzo
                            };
                            p.action(Action::ReadLicense(license), w, cx);
                            if license == License::Dependencies {
                                p.action(Action::NoticePage(1), w, cx);
                            }
                        }
                        p.action(Action::Format(ImageFormat::Jpeg), w, cx);
                        p.action(Action::Quality(85), w, cx);
                    })
                    .map_err(|e| e.to_string())?;
                surface
                    .handle
                    .update(cx, |_, w, cx| w.draw(cx).clear())
                    .map_err(|e| e.to_string())?;
                native::check_chrome(surface.hwnd)?;
            }
        }
    }
    panel
        .update(cx, |p, w, cx| {
            p.action(Action::Page(Tab::Saving), w, cx);
            p.action(Action::ResetTab, w, cx);
            if p.prefs.format != ImageFormat::Png
                || p.settings.scale != 25
                || p.prefs.language != Language::Russian
            {
                return Err("Reset changed more than one settings tab".to_owned());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())??;
    let errors = view::take_layout_errors();
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    if session.recording.borrow().is_some() || Settings::load_defaults()? != Settings::default() {
        return Err("preferences recorded or saved without consent".into());
    }
    Ok(())
}

#[cfg(all(test, windows))]
pub(super) fn check_panel(session: &Session, cx: &mut AsyncApp) -> Result<(), String> {
    let surface = session.current.get().ok_or("missing recording panel")?;
    let panel = surface
        .handle
        .downcast::<Panel>()
        .ok_or("selection did not transition to recording settings")?;
    let (area, scale) = panel
        .update(cx, |p, w, _| (p.area, w.scale_factor()))
        .map_err(|e| e.to_string())?;
    if area
        != Some(Rect {
            left: -430,
            top: 60,
            right: 70,
            bottom: 360,
        })
    {
        return Err(format!("invalid recording bounds: {area:?}"));
    }
    panel
        .update(cx, |p, w, cx| {
            p.action(
                Action::Set(Settings {
                    microphone: true,
                    ..p.settings
                }),
                w,
                cx,
            );
            if p.mic.selected() != Some(0) || !p.mic.ready() {
                return Err("Synthetic Windows default input was not selected".to_owned());
            }
            p.action(Action::MicList, w, cx);
            p.action(Action::PickMic(2), w, cx);
            if !p.mic.ready() || p.mic.id.as_deref() != Some("2") || p.mic.expanded {
                return Err("Microphone select failed".to_owned());
            }
            p.action(Action::PickMic(0), w, cx);
            p.action(
                Action::Set(Settings {
                    microphone: false,
                    ..p.settings
                }),
                w,
                cx,
            );
            if p.mic.id.is_some() || p.mic.ready() || p.mic.level.is_some() {
                return Err("Input meter stayed on after disabling the microphone".to_owned());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())??;
    for language in [Language::English, Language::Russian] {
        i18n::set(language);
        for (width, height, stage) in [
            (410, 330, Stage::Setup),
            (420, 400, Stage::Setup),
            (495, 500, Stage::Setup),
            (520, 562, Stage::Setup),
            (548, 570, Stage::Setup),
            (590, 624, Stage::Setup),
            (640, 690, Stage::Setup),
            (350, 54, Stage::Preparing),
            (350, 54, Stage::Recording),
            (350, 54, Stage::Stopping),
            (590, 624, Stage::Done),
        ] {
            native::place_panel(
                surface.hwnd,
                Rect {
                    left: 10,
                    top: 10,
                    right: 10 + (width as f32 * scale).round() as i32,
                    bottom: 10 + (height as f32 * scale).round() as i32,
                },
                height == 54,
            )?;
            for (audio, expanded) in [(false, false), (true, false), (true, true)] {
                panel
                    .update(cx, |p, _, cx| {
                        p.stage = stage;
                        p.settings.microphone = audio;
                        p.settings.system = audio;
                        if audio && stage == Stage::Setup {
                            p.mic.simulate(expanded);
                        } else {
                            p.mic.stop();
                        }
                        p.settings.scale = 25;
                        p.settings.video_kbps = audio.then_some(100_000);
                        p.elapsed = 5678;
                        cx.notify();
                    })
                    .map_err(|e| e.to_string())?;
                surface
                    .handle
                    .update(cx, |_, w, cx| w.draw(cx).clear())
                    .map_err(|e| e.to_string())?;
                native::check_chrome(surface.hwnd)?;
            }
        }
    }
    let errors = view::take_layout_errors();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

impl Panel {
    fn refresh_folder(&mut self) {
        self.video_path = self
            .prefs
            .folder
            .as_ref()
            .or(self.default_folder.as_ref())
            .map(|folder| {
                #[cfg(not(test))]
                {
                    io::video_directory(folder)
                }
                #[cfg(test)]
                {
                    folder.join(tr!("Видео", "Videos"))
                }
            });
    }

    fn video_folder(&self) -> String {
        self.video_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                tr!("Документы / Snimzo / Видео", "Documents / Snimzo / Videos").into()
            })
    }

    fn preferences(&self) -> bool {
        self.stage == Stage::Setup && self.area.is_none()
    }

    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let Some(shortcut) = super::editor::shortcut_modifier(k.modifiers) else {
            return;
        };
        if self.session.busy.get() || e.is_held {
            return;
        }
        let name = k.key.to_lowercase();
        let action = if self.mic.expanded {
            match name.as_str() {
                "escape" => Action::MicList,
                "enter" => Action::PickMic(self.mic.highlighted),
                "up" | "down" => {
                    self.mic.shift(if name == "up" { -1 } else { 1 });
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            }
        } else if shortcut {
            match name.as_str() {
                "tab" if self.preferences() => Action::Page(self.tab.advance(k.modifiers.shift)),
                "s" | "ы" if self.preferences() => Action::SaveDefaults,
                _ => return,
            }
        } else {
            match name.as_str() {
                "escape" => Action::Cancel,
                "enter" if self.preferences() => Action::SaveDefaults,
                "enter" if self.stage == Stage::Setup => Action::Start,
                "enter" if self.stage == Stage::Done => Action::Folder,
                _ => return,
            }
        };
        self.action(action, w, cx);
        cx.stop_propagation();
    }

    fn set_language(&mut self, lang: Language, w: &mut Window) {
        self.prefs.language = lang;
        i18n::set(lang);
        w.set_window_title(tr!("Snimzo · Настройки", "Snimzo · Settings"));
        #[cfg(not(test))]
        {
            self.default_folder = io::documents_directory().ok();
        }
        self.refresh_folder();
    }

    fn tab_modified(&self) -> bool {
        let p = Preferences::default();
        match self.tab {
            Tab::General => {
                self.prefs.language != p.language
                    || self.prefs.snap != p.snap
                    || self.prefs.tray_click != p.tray_click
                    || self.prefs.edit_immediately != p.edit_immediately
                    || self.prefs.automatic_updates != p.automatic_updates
            }
            Tab::Saving => {
                self.prefs.folder.is_some()
                    || self.prefs.format != p.format
                    || self.prefs.jpeg_quality != p.jpeg_quality
            }
            Tab::Video => self.settings != Settings::default(),
            Tab::About => false,
        }
    }

    fn reset_tab(&mut self, w: &mut Window) {
        let p = Preferences::default();
        match self.tab {
            Tab::General => {
                self.prefs.snap = p.snap;
                self.prefs.tray_click = p.tray_click;
                self.prefs.edit_immediately = p.edit_immediately;
                self.prefs.automatic_updates = p.automatic_updates;
                self.set_language(p.language, w);
            }
            Tab::Saving => {
                self.prefs.format = p.format;
                self.prefs.folder = p.folder;
                self.prefs.jpeg_quality = p.jpeg_quality;
                self.refresh_folder();
            }
            Tab::Video => self.settings = Settings::default(),
            Tab::About => {}
        }
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        let initial = self
            .prefs
            .folder
            .clone()
            .or_else(|| self.default_folder.clone())
            .unwrap_or_default();
        #[cfg(unix)]
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!("Выбрать папку", "Choose folder").into()),
        });
        let state = self.session.clone();
        state.busy.set(true);
        cx.spawn(async move |panel, cx| {
            // Modal shell dialogs pump messages. Release the GPUI borrow first.
            #[cfg(windows)]
            let result = io::choose_directory(state.hwnd(), &initial);
            #[cfg(unix)]
            let result = match prompt.await {
                Ok(Ok(value)) => Ok(value.and_then(|mut paths| paths.pop())),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err(
                    tr!("Диалог выбора папки прерван.", "Folder dialog interrupted.").to_owned(),
                ),
            };
            state.busy.set(false);
            let _ = panel.update(cx, |p, cx| {
                match result {
                    Ok(Some(folder)) => {
                        p.prefs.folder = Some(folder);
                        p.refresh_folder();
                    }
                    Ok(None) => {}
                    Err(message) => p.warning = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        if self.session.busy.get() {
            return;
        }
        let defaults = self.preferences();
        let testing = self.area.is_some() && self.settings.microphone && self.stage == Stage::Setup;
        if !matches!(action, Action::MicList | Action::PickMic(_)) {
            self.mic.expanded = false;
        }
        if defaults && !matches!(action, Action::Page(_) | Action::Minimize) {
            self.warning = None;
        }
        match action {
            Action::Minimize => w.minimize_window(),
            Action::Page(tab) if defaults => self.tab = tab,
            Action::ResetTab if defaults => self.reset_tab(w),
            Action::ReadLicense(section) if defaults && self.tab == Tab::About => {
                self.license = (self.license != Some(section)).then_some(section);
                self.notice_page = 0;
            }
            Action::NoticePage(page)
                if defaults
                    && self.tab == Tab::About
                    && self.license == Some(License::Dependencies) =>
            {
                self.notice_page = page.min(crate::brand::notice_pages().len().saturating_sub(1));
            }
            Action::OpenSite(url) if defaults && self.tab == Tab::About => {
                if let Err(message) = tray::open_url(url) {
                    self.warning = Some(message);
                }
            }
            Action::Language(lang) if defaults => self.set_language(lang, w),
            Action::TrayClick(click) if defaults => self.prefs.tray_click = click,
            Action::ToggleSnap if defaults => self.prefs.snap = !self.prefs.snap,
            Action::ToggleUpdates if defaults => {
                self.prefs.automatic_updates = !self.prefs.automatic_updates
            }
            Action::ToggleEdit if defaults => {
                self.prefs.edit_immediately = !self.prefs.edit_immediately
            }
            Action::Format(fmt) if defaults => self.prefs.format = fmt,
            Action::Quality(q) if defaults => self.prefs.jpeg_quality = q.clamp(50, 100),
            Action::DefaultPath if defaults => {
                self.prefs.folder = None;
                self.refresh_folder();
            }
            Action::Browse if defaults => self.choose_folder(cx),
            Action::MicList if testing => self.mic.toggle(),
            Action::RefreshMic if testing => self.preview_mic(cx),
            Action::PickMic(index) if testing => {
                if self.mic.select(index) {
                    self.preview_mic(cx);
                }
            }
            Action::Set(mut s) if self.stage == Stage::Setup => {
                if defaults {
                    s.microphone = false;
                    s.system = false;
                }
                let change = self.settings.microphone != s.microphone;
                self.settings = s;
                self.warning = None;
                if change {
                    self.preview_mic(cx);
                }
            }
            Action::SaveDefaults if defaults => match self.prefs.save_with(self.settings) {
                Ok(()) => {
                    i18n::set(self.prefs.language);
                    #[cfg(all(windows, not(test)))]
                    signal(b"L");
                    w.remove_window();
                }
                Err(message) => self.warning = Some(message),
            },
            Action::Start if self.stage == Stage::Setup => {
                let Some(area) = self.area else {
                    return;
                };
                if self.settings.microphone && !self.mic.ready() {
                    return;
                }
                if let Err(message) = self.settings.validate(area) {
                    self.warning = Some(message);
                } else {
                    self.begin(area, cx);
                }
            }
            Action::Folder if self.stage == Stage::Done => {
                if let Some(folder) = self.result.as_ref().and_then(|path| path.parent()) {
                    if let Err(error) = tray::open_folder(folder) {
                        self.warning = Some(error);
                    }
                }
            }
            Action::Cancel | Action::Stop => {
                if let Some(stop) = self.session.recording.borrow().as_ref() {
                    stop.store(true, Ordering::Release);
                    self.stage = Stage::Stopping;
                } else if action == Action::Cancel {
                    self.mic.stop();
                    if defaults {
                        crate::preferences::refresh_language();
                    }
                    w.remove_window();
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn begin(&mut self, area: Rect, cx: &mut Context<Self>) {
        assert!(!cfg!(test), "tests must never open live recording devices");
        let Some(surface) = self.session.current.get() else {
            return;
        };
        #[cfg(windows)]
        let hwnd = surface.hwnd;
        let settings = self.settings;
        #[cfg(windows)]
        let original = native::outer_rect(hwnd);
        let mic_id = if settings.microphone {
            self.mic.id.clone()
        } else {
            None
        };
        let test = self.mic.handoff();
        let session = self.session.clone();
        let stop = Arc::new(AtomicBool::new(false));
        session.recording.replace(Some(stop.clone()));
        self.stage = Stage::Preparing;
        self.warning = None;
        self.elapsed = 0;
        #[cfg(windows)]
        signal(b"B");
        cx.spawn(async move |weak, cx| {
            // Hide the large settings window before capture. Use the same
            // HWND for the small toolbar so the GPUI loop never loses its last window.
            #[cfg(windows)]
            {
                native::hide(hwnd);
                let monitor = Monitor::for_window(hwnd);
                let bar = bounds(monitor, Some(area));
                // A draggable bar can cross into the recording later. If DWM
                // cannot exclude it, keep only the tray controls and hotkey.
                if native::place_panel(hwnd, bar, true).is_ok()
                    && native::exclude_controls(hwnd, true)
                {
                    native::show_without_focus(hwnd);
                }
            }
            #[cfg(unix)]
            {
                // X11 cannot exclude our window from x11grab. Start minimized.
                // Restore it through the desktop panel to stop the recording.
                let _ = surface.handle.update(cx, |_, w, _| {
                    w.set_window_title(tr!(
                        "● Snimzo · Остановить запись",
                        "● Snimzo · Stop recording"
                    ));
                    w.minimize_window();
                });
            }
            // Let DWM replace the settings frame. The level test has already
            // been stopped. Wait for its device to close before recording.
            gpui::Timer::after(Duration::from_millis(120)).await;
            let (send, events) = mpsc::channel::<Update>();
            let cancel = stop.clone();
            let spawn = std::thread::Builder::new()
                .name("snimzo-record".into())
                .spawn(move || {
                    let ready = send.clone();
                    let result = mic::wait(test).and_then(|_| {
                        video::record(settings, area, mic_id, cancel, move |name| {
                            let _ = ready.send(Update::Ready(name, Instant::now()));
                        })
                    });
                    let _ = send.send(Update::Finished(result, Instant::now()));
                });
            let mut start = None;
            #[cfg(target_os = "linux")]
            let mut shortcut_shown = false;
            let (result, end) = if let Err(error) = spawn {
                (
                    Err(trf!(
                        "Не удалось запустить запись. {error}",
                        "Could not start recording. {error}"
                    )),
                    Instant::now(),
                )
            } else {
                loop {
                    match events.try_recv() {
                        Ok(Update::Ready(encoder, at)) => {
                            start = Some(at);
                            let _ = weak.update(cx, |this, cx| {
                                this.encoder = encoder;
                                cx.notify();
                            });
                        }
                        Ok(Update::Finished(res, end)) => break (res, end),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            break (
                                Err(tr!(
                                    "Поток записи был прерван.",
                                    "The recording thread stopped unexpectedly."
                                )
                                .into()),
                                Instant::now(),
                            )
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                    let stage = if stop.load(Ordering::Acquire) {
                        Stage::Stopping
                    } else if start.is_some() {
                        Stage::Recording
                    } else {
                        Stage::Preparing
                    };
                    let secs = start.map_or(0, |t| t.elapsed().as_secs());
                    #[cfg(target_os = "linux")]
                    {
                        let available = stage == Stage::Recording
                            && crate::desktop::recorder::stop_shortcut_available(&stop);
                        if available != shortcut_shown {
                            shortcut_shown = available;
                            let _ = surface.handle.update(cx, |_, w, _| {
                                w.set_window_title(if available {
                                    tr!(
                                        "● Snimzo · Остановить Ctrl+Shift+F11",
                                        "● Snimzo · Stop Ctrl+Shift+F11"
                                    )
                                } else {
                                    tr!("● Snimzo · Остановить запись", "● Snimzo · Stop recording")
                                });
                            });
                        }
                    }
                    if weak
                        .update(cx, |this, cx| {
                            if this.stage != stage || this.elapsed != secs {
                                this.stage = stage;
                                if stage != Stage::Stopping {
                                    this.elapsed = secs;
                                }
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        stop.store(true, Ordering::Release);
                    }
                    gpui::Timer::after(Duration::from_millis(90)).await;
                }
            };
            session.recording.take();
            #[cfg(windows)]
            {
                signal(b"E");
                if session.quit_after_stop.replace(false) {
                    if let Err(message) = result {
                        native::error(hwnd, &message);
                    }
                    super::acknowledge(true);
                    close(surface.handle, cx);
                    return;
                }
                native::hide(hwnd);
                native::exclude_controls(hwnd, false);
            }
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        if this.stage != Stage::Stopping {
                            this.elapsed =
                                start.map_or(0, |t| end.saturating_duration_since(t).as_secs());
                        }
                        this.result = Some(path);
                        this.stage = Stage::Done;
                    }
                    Err(error) => {
                        this.stage = Stage::Setup;
                        this.settings.microphone = false;
                        this.warning = Some(error);
                    }
                }
                cx.notify();
            });
            #[cfg(windows)]
            {
                let work = Monitor::for_window(hwnd);
                let target = original
                    .filter(|r| super::reachable(*r, work))
                    .unwrap_or_else(|| bounds(work, None));
                if let Err(message) = native::place_panel(hwnd, target, false) {
                    native::error(hwnd, &message);
                }
                native::reveal(hwnd);
            }
            #[cfg(unix)]
            let _ = surface.handle.update(cx, |_, w, _| {
                w.set_window_title(tr!("Snimzo · Запись экрана", "Snimzo · Screen recording"));
                w.activate_window();
            });
        })
        .detach();
    }
}
