//! Windows resident only. No timer thread while idle. HTTP and dialogs run
//! off the tray and IPC threads. Only the request dispatcher may hand off.
mod http;
mod release;

use super::setup::{
    registry::{self, Journal, Value},
    upgrade::{self, Package},
    VIDEO_KEY,
};
use crate::preferences::Preferences;
use release::Release;
use std::{
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: Duration = Duration::from_secs(86_400);
const RETRY: Duration = Duration::from_secs(3600);
const IDLE_WAIT: Duration = Duration::from_secs(5);
const LAST: &str = "LastUpdateCheckUtc";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cooldown(current: u64, previous: Option<u64>) -> Duration {
    previous
        .and_then(|last| current.checked_sub(last))
        .map(|age| DAY.saturating_sub(Duration::from_secs(age)))
        .unwrap_or_default()
}

fn remaining() -> Duration {
    let last = registry::get(VIDEO_KEY, LAST)
        .ok()
        .flatten()
        .and_then(|v| v.as_binary::<8>())
        .map(u64::from_le_bytes);
    cooldown(now(), last)
}

fn remember() {
    if let Ok(old) = registry::get(VIDEO_KEY, LAST) {
        let mut changes = Journal::default();
        changes.stage(
            VIDEO_KEY,
            LAST,
            old,
            Some(Value::binary(&now().to_le_bytes())),
        );
        if changes.apply().is_ok() {
            changes.commit();
        }
    }
}

fn enabled() -> bool {
    Preferences::load().is_ok_and(|prefs| prefs.automatic_updates)
}

enum Step {
    Checked(std::io::Result<Option<Release>>),
    Accepted(Release),
    Downloaded(Result<Package, String>),
    Done,
}

fn offer(release: Release, installed: bool) -> Step {
    let version = &release.tag;
    if !installed {
        if upgrade::message(&trf!(
            "Доступна Snimzo {version}. Сейчас запущена переносимая версия {VERSION}. Открыть страницу загрузки на GitHub?",
            "Snimzo {version} is available. You are running portable version {VERSION}. Open the download page on GitHub?"
        ),true) {
            if let Err(e) = super::tray::open_url("https://github.com/nisaev/snimzo/releases/latest") {
                upgrade::message(&e,false);
            }
        }
        return Step::Done;
    }
    let size = release.size.div_ceil(1_000_000);
    let message = trf!(
        "Доступна Snimzo {version}. Сейчас установлена версия {VERSION}.\n\nСкачать установщик с GitHub ({size} МБ) и обновить программу? Snimzo перезапустится после закрытия всех её окон. Настройки сохранятся.",
        "Snimzo {version} is available. You have {VERSION}.\n\nDownload the installer from GitHub ({size} MB) and update? Snimzo will restart once all its windows are closed. Your settings will be kept."
    );
    if upgrade::message(&message, true) {
        Step::Accepted(release)
    } else {
        Step::Done
    }
}

fn download(release: Release) -> Result<Package, String> {
    let bytes =
        http::installer(&release.tag, &release.name, release.size).map_err(|e| e.to_string())?;
    Package::stage(&bytes, release.size, release.sha256)
}

pub(crate) struct Updates {
    wake: Instant,
    pending: Option<JoinHandle<Step>>,
    manual: bool,
}

impl Updates {
    pub fn new() -> Self {
        Self {
            wake: Instant::now() + Duration::from_secs(30),
            pending: None,
            manual: false,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.wake.saturating_duration_since(Instant::now())
    }

    pub fn settings_opened(&mut self) {
        // Re-evaluate the saved opt-in after closing Settings. The persisted
        // cooldown still applies to an ordinary edit or resident restart.
        if self.pending.is_none() {
            self.wake = self.wake.min(Instant::now() + IDLE_WAIT);
        }
    }

    fn background(&mut self, work: impl FnOnce() -> Step + Send + 'static) {
        self.pending = thread::Builder::new()
            .name("snimzo-updates".into())
            .spawn(work)
            .ok();
        self.wake = Instant::now()
            + if self.pending.is_some() {
                Duration::from_millis(400)
            } else {
                RETRY
            };
    }

    fn notice(&mut self, text: String) {
        self.background(move || {
            upgrade::message(&text, false);
            Step::Done
        });
    }

    /// The caller checks the actual child process, including its finishing
    /// and unsaved-edit phases. Never send Quit to an active session.
    pub fn tick(&mut self, idle: bool, requested: bool) -> bool {
        if requested {
            self.manual = true;
        }
        if !idle {
            self.wake = Instant::now() + IDLE_WAIT;
            return false;
        }
        if self.pending.as_ref().is_some_and(|job| !job.is_finished()) {
            self.wake = Instant::now() + Duration::from_millis(400);
            return false;
        }
        let manual = self.manual;
        self.wake = Instant::now() + DAY;
        if !manual && (!enabled() || !upgrade::installed()) {
            self.pending.take();
            return false;
        }
        let Some(job) = self.pending.take() else {
            if !manual {
                let left = remaining();
                if !left.is_zero() {
                    self.wake = Instant::now() + left;
                    return false;
                }
            }
            self.background(|| {
                Step::Checked(http::latest().and_then(|json| release::newer(&json, VERSION)))
            });
            return false;
        };
        match job.join().unwrap_or(Step::Done) {
            Step::Checked(Ok(result)) => {
                let installed = upgrade::installed();
                if installed {
                    remember();
                }
                if let Some(release) = result {
                    self.background(move || offer(release, installed));
                } else if manual {
                    self.notice(trf!(
                        "У вас последняя версия Snimzo для Windows ({VERSION}).",
                        "Snimzo {VERSION} for Windows is up to date."
                    ));
                }
            }
            Step::Checked(Err(_)) => {
                self.wake = Instant::now() + RETRY;
                if manual {
                    self.notice(
                        tr!(
                            "Не удалось проверить обновления на GitHub. Повторите попытку позже.",
                            "Could not check GitHub for updates. Please try again later."
                        )
                        .into(),
                    );
                }
            }
            Step::Accepted(release) => self.background(move || Step::Downloaded(download(release))),
            Step::Downloaded(result) => match result.and_then(Package::launch) {
                Ok(()) => return true,
                Err(e) => self.notice(trf!(
                    "Не удалось обновить Snimzo.\n\n{e}",
                    "Could not update Snimzo.\n\n{e}"
                )),
            },
            Step::Done => {}
        }
        if self.pending.is_none() {
            self.manual = false;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_schedule_survives_restarts_and_clock_changes() {
        assert_eq!(cooldown(5, None), Duration::ZERO);
        assert_eq!(cooldown(5, Some(500)), Duration::ZERO);
        assert_eq!(cooldown(888, Some(888)), DAY);
        assert_eq!(cooldown(86401, Some(2)), Duration::from_secs(1));
        assert_eq!(cooldown(86402, Some(2)), Duration::ZERO);
    }

    #[test]
    fn an_open_session_defers_checks_and_installation_even_when_requested() {
        let mut updates = Updates::new();
        assert!(!updates.tick(false, true));
        assert!(updates.manual && updates.pending.is_none());
        updates.background(|| Step::Done);
        assert!(!updates.tick(false, false));
        assert!(updates.pending.is_some());
    }

    #[test]
    fn disabled_preferences_stop_pending_automatic_work_before_consent() {
        let p = Preferences {
            automatic_updates: false,
            ..Preferences::default()
        };
        p.save_with(Default::default()).unwrap();
        assert!(!enabled());
        let mut updates = Updates::new();
        assert!(!updates.tick(true, false));
        assert!(updates.pending.is_none());
        updates.background(|| Step::Checked(Ok(None)));
        while !updates.pending.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        assert!(!updates.tick(true, false));
        assert!(updates.pending.is_none());
    }
}
