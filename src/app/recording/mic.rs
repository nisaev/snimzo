//! The preview worker owns the entire WASAPI session. Only the current level
//! (one scalar) and endpoint names cross to GPUI. No sample history or WAV.
#[cfg(windows)]
use super::native;
use super::{Panel, Stage};
use crate::platform::audio::{self, Microphone};
use gpui::Context;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

enum Update {
    Endpoints(Vec<Microphone>, Option<String>),
    Failed(String),
}

struct Test {
    stop: Arc<AtomicBool>,
    // Zero = opening. 1 ..= 1001 = level 0.000 ..= 1.000, including silence.
    value: Arc<AtomicU32>,
    messages: mpsc::Receiver<Update>,
}

impl Drop for Test {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Mic {
    pub id: Option<String>,
    devices: Vec<Microphone>,
    system: Option<String>,
    pub expanded: bool,
    pub highlighted: usize,
    pub scroll: gpui::ScrollHandle,
    pub level: Option<u32>,
    pub error: Option<String>,
    task: Option<Test>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
    paused: bool,
}

impl Mic {
    pub fn choices(&self) -> usize {
        self.devices.len() + 1
    }

    pub fn selected(&self) -> Option<usize> {
        match &self.id {
            None => Some(0),
            Some(id) => self.devices.iter().position(|m| &m.id == id).map(|i| i + 1),
        }
    }

    pub fn label(&self, index: usize) -> String {
        if index == 0 {
            let prefix = if cfg!(windows) {
                tr!("По умолчанию в Windows", "Windows default")
            } else {
                tr!("Системный вход", "System default")
            };
            return match &self.system {
                Some(name) => format!("{prefix} · {name}"),
                None => prefix.to_owned(),
            };
        }
        let Some(device) = self.devices.get(index - 1) else {
            return tr!("Устройство недоступно", "Device unavailable").into();
        };
        let same = |other: &&Microphone| other.name == device.name;
        if self.devices.iter().filter(same).nth(1).is_some() {
            let order = self.devices[..index].iter().filter(same).count();
            format!("({order}) {}", device.name)
        } else {
            device.name.clone()
        }
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.choices() {
            return false;
        }
        self.id = index.checked_sub(1).map(|i| self.devices[i].id.clone());
        self.expanded = false;
        self.highlighted = index;
        true
    }

    pub fn toggle(&mut self) {
        self.expanded = !self.expanded;
        self.highlighted = self.selected().unwrap_or(0);
        if self.expanded {
            self.scroll.scroll_to_item(self.highlighted);
        }
    }

    pub fn shift(&mut self, delta: i32) {
        self.highlighted =
            (self.highlighted as i32 + delta).rem_euclid(self.choices() as i32) as usize;
        self.scroll.scroll_to_item(self.highlighted);
    }

    pub fn ready(&self) -> bool {
        self.level.is_some() && self.error.is_none() && !self.paused && self.selected().is_some()
    }

    fn set_devices(&mut self, devices: Vec<Microphone>, system: Option<String>) {
        self.devices = devices;
        self.system = system;
        self.highlighted = self.selected().unwrap_or(0);
        if self.expanded {
            self.scroll.scroll_to_item(self.highlighted);
        }
        if self.selected().is_none() {
            self.error = Some(
                tr!(
                    "Микрофон отключён. Выберите другой вход.",
                    "The microphone is disconnected. Choose another input."
                )
                .into(),
            );
        }
    }

    fn poll(&mut self) -> bool {
        let Some(task) = &self.task else {
            return false;
        };
        let value = task.value.load(Ordering::Acquire).checked_sub(1);
        let mut changed = value != self.level;
        self.level = value;
        // Drain in order. A worker can finish between two polls, so reading
        // is_finished() after try_iter() would sometimes hide the real error.
        while let Some(task) = &self.task {
            match task.messages.try_recv() {
                Ok(Update::Endpoints(items, system)) => {
                    self.set_devices(items, system);
                    changed = true;
                }
                Ok(Update::Failed(e)) => self.error = Some(e),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some(
                        tr!("Проверка микрофона прервалась.", "Microphone test stopped.").into(),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
            if self.error.is_some() {
                self.task = None;
                self.level = None;
                return true;
            }
        }
        changed
    }

    /// Keep a handle while the worker is stopping, even when the box is
    /// unticked. A quick off/on or device change cannot start two tests.
    pub fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.task = None;
        self.expanded = false;
        self.level = None;
        self.error = None;
        self.paused = false;
    }

    pub fn handoff(&mut self) -> Option<JoinHandle<()>> {
        self.stop();
        self.worker.take()
    }

    fn start(&mut self) {
        let prior = self.handoff();
        let id = self.id.clone();
        let (send, messages) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let value = Arc::new(AtomicU32::new(0));
        let current = value.clone();
        let result = thread::Builder::new()
            .name("snimzo-mic-level".into())
            .spawn(move || {
                let work = || -> Result<(), String> {
                    // Even a canceled replacement must honor the handoff so
                    // a rapid third selection cannot overlap the first.
                    wait(prior)?;
                    if flag.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let inputs = audio::microphones()?;
                    if flag.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let system = audio::default_microphone().ok().map(|m| m.name);
                    let found = id
                        .as_ref()
                        .is_none_or(|id| inputs.iter().any(|m| &m.id == id));
                    if send.send(Update::Endpoints(inputs, system)).is_err()
                        || flag.load(Ordering::Acquire)
                    {
                        return Ok(());
                    }
                    if !found {
                        return Err(tr!(
                            "Выбранный микрофон отключён. Выберите другой вход.",
                            "The selected microphone is disconnected. Choose another input."
                        )
                        .into());
                    }
                    audio::monitor_microphone(id.as_deref(), &flag, |peak| {
                        let scaled = (peak.clamp(0., 1.) * 1000.).round() as u32;
                        current.store(1 + scaled, Ordering::Release);
                    })
                };
                if let Err(message) = work() {
                    let _ = send.send(Update::Failed(message));
                }
            });
        match result {
            Ok(worker) => {
                self.worker = Some(worker);
                self.task = Some(Test {
                    stop,
                    value,
                    messages,
                });
            }
            Err(e) => {
                self.error = Some(trf!(
                    "Проверка микрофона недоступна. {e}",
                    "Unable to test the microphone. {e}"
                ))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn simulate(&mut self, expanded: bool) {
        self.set_devices(
            vec![
                Microphone {
                    id: "1".into(),
                    name: "Studio input 1 · High Definition Audio".repeat(4),
                },
                Microphone {
                    id: "2".into(),
                    name: "Studio input 1 · High Definition Audio".repeat(4),
                },
                Microphone {
                    id: "3".into(),
                    name: "Гарнитура".into(),
                },
            ],
            Some("Microphone Array (High Definition Audio Device)".into()),
        );
        self.level = Some(710);
        self.expanded = expanded;
    }
}

pub(super) fn wait(worker: Option<JoinHandle<()>>) -> Result<(), String> {
    let Some(worker) = worker else {
        return Ok(());
    };
    let until = Instant::now() + Duration::from_secs(4);
    while !worker.is_finished() {
        if Instant::now() >= until {
            return Err(tr!(
                "Микрофон не отвечает. Проверьте устройство.",
                "The microphone is not responding. Check the device."
            )
            .into());
        }
        thread::sleep(Duration::from_millis(8));
    }
    let _ = worker.join();
    Ok(())
}

impl Panel {
    pub(super) fn preview_mic(&mut self, cx: &mut Context<Self>) {
        if self.area.is_none() || self.stage != Stage::Setup || !self.settings.microphone {
            self.mic.stop();
            return;
        }
        // Never consult the machine's audio devices in UI or unit tests.
        if cfg!(test) {
            #[cfg(test)]
            self.mic.simulate(false);
            return;
        }
        self.mic.start();
        {
            let generation = self.mic.generation;
            cx.spawn(async move |panel, cx| loop {
                gpui::Timer::after(Duration::from_millis(33)).await;
                let done = panel.update(cx, |p, cx| {
                    if p.mic.generation != generation
                        || p.stage != Stage::Setup
                        || !p.settings.microphone
                        || p.area.is_none()
                    {
                        return true;
                    }
                    #[cfg(windows)]
                    let paused = native::minimized(p.session.hwnd());
                    #[cfg(unix)]
                    let paused = p.inactive;
                    if paused {
                        if !p.mic.paused {
                            p.mic.task = None;
                            p.mic.level = None;
                            p.mic.paused = true;
                        }
                        return false;
                    }
                    if p.mic.paused {
                        p.preview_mic(cx);
                        cx.notify();
                        return true;
                    }
                    if p.mic.poll() {
                        cx.notify();
                    }
                    p.mic.task.is_none()
                });
                if done.unwrap_or(true) {
                    break;
                }
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_names_may_match_and_windows_default_is_never_an_explicit_id() {
        let mut m = Mic::default();
        m.simulate(false);
        assert!(m.ready());
        assert_eq!(m.selected(), Some(0));
        assert_ne!(m.label(1), m.label(2));
        m.toggle();
        m.shift(-1);
        assert_eq!(m.highlighted, 3);
        assert!(m.select(2));
        assert_eq!(m.id.as_deref(), Some("2"));
        m.devices.reverse();
        assert_eq!(m.selected(), Some(2));
        m.devices.swap(0, 1);
        assert_eq!(m.selected(), Some(1));
        assert!(!m.select(99));
        m.set_devices(vec![], None);
        assert!(!m.ready());
        assert!(m.selected().is_none());
        assert_eq!(m.id.as_deref(), Some("2"));
        assert!(m.select(0));
        assert!(m.id.is_none());
    }
    #[test]
    fn silence_is_ready_and_disabling_or_dropping_stops_the_worker() {
        let mut mic = Mic::default();
        let (send, messages) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let value = Arc::new(AtomicU32::new(0));
        mic.task = Some(Test {
            stop: stop.clone(),
            value: value.clone(),
            messages,
        });
        assert!(!mic.ready());
        value.store(1, Ordering::Release);
        assert!(mic.poll());
        assert_eq!(mic.level, Some(0));
        assert!(mic.ready());
        value.store(1001, Ordering::Release);
        assert!(mic.poll());
        assert_eq!(mic.level, Some(1000));
        send.send(Update::Failed("offline".into())).unwrap();
        drop(send);
        assert!(mic.poll());
        assert_eq!(mic.error.as_deref(), Some("offline"));
        assert!(!mic.ready());
        assert!(stop.load(Ordering::Acquire));
        let stop = Arc::new(AtomicBool::new(false));
        mic.task = Some(Test {
            stop: stop.clone(),
            value,
            messages: mpsc::channel().1,
        });
        mic.stop();
        assert!(stop.load(Ordering::Acquire));
        assert!(mic.task.is_none());
    }
}
