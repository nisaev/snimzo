//! The resident process only owns the tray and forwards one-byte requests.
//! While a window is open, a single blocking reader also receives recording
//! and preferences updates, even when the user has not pressed a shortcut.
use super::{native, tray, Event};
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
};

#[derive(Clone, Copy, Default)]
struct Status {
    session: u64,
    recording: u64,
    active: bool,
}

impl Status {
    /// Old readers can still observe EOF after a new window has launched.
    /// Check the session and post to the tray under the same lock so an old
    /// notification can never clear a newer recording indicator.
    fn update(&mut self, session: u64, active: bool, indicate: impl FnOnce(bool)) {
        if self.session != session || self.active == active {
            return;
        }
        if active {
            self.recording = self.recording.wrapping_add(1);
        }
        self.active = active;
        indicate(active);
    }

    fn retire(&mut self, session: u64, indicate: impl FnOnce(bool)) {
        if self.session == session {
            self.update(session, false, indicate);
            self.session = self.session.wrapping_add(1);
        }
    }
}

type Shared = Arc<Mutex<Status>>;

#[derive(Clone, Copy)]
struct Request {
    event: Event,
    // Bind Stop to the recording that was active when the user clicked.
    at: Status,
}

impl Request {
    fn stale(self, now: Status) -> bool {
        let changed = self.at.recording != now.recording;
        match self.event {
            Event::Video | Event::Preferences => changed || self.at.active || now.active,
            Event::Stop => {
                changed || self.at.session != now.session || !self.at.active || !now.active
            }
            _ => false,
        }
    }

    fn may_open(self, now: Status) -> bool {
        match self.event {
            Event::Stop | Event::Quit | Event::CheckUpdates => false,
            Event::Video | Event::Preferences => !self.stale(now),
            Event::Region | Event::Full => true,
        }
    }
}

fn command(event: Event) -> u8 {
    match event {
        Event::Region => b'R',
        Event::Full => b'F',
        Event::Video => b'V',
        Event::Preferences => b'P',
        Event::Stop => b'S',
        Event::Quit => b'Q',
        Event::CheckUpdates => unreachable!("updates are handled by the resident"),
    }
}

fn read_replies(
    mut pipe: impl Read,
    answers: mpsc::Sender<io::Result<bool>>,
    mut indicate: impl FnMut(bool),
    mut refresh_preferences: impl FnMut(),
) {
    let mut byte = [0];
    while pipe.read_exact(&mut byte).is_ok() {
        match byte[0] {
            b'B' => indicate(true),
            b'E' => indicate(false),
            b'L' => refresh_preferences(),
            b'+' | b'-' => {
                if answers.send(Ok(byte[0] == b'+')).is_err() {
                    break;
                }
            }
            _ => {
                let _ = answers.send(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr!(
                        "Некорректный ответ окна Snimzo.",
                        "Invalid reply from the Snimzo window."
                    ),
                )));
                break;
            }
        }
    }
    // Covers crashes and EOF without a matching E. Drop the ACK sender only
    // after updating the indicator so the next request sees the new state.
    indicate(false);
}

struct Worker {
    child: Child,
    answers: mpsc::Receiver<io::Result<bool>>,
    status: Shared,
    session: u64,
    hwnd: isize,
}

impl Worker {
    fn open(executable: &Path, hwnd: isize, status: Shared) -> io::Result<Self> {
        let mut child = Command::new(executable)
            .arg("--session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = child.stdout.take().ok_or_else(disconnected)?;
        let (sender, answers) = mpsc::channel();
        let session = status.lock().unwrap().session;
        let target = status.clone();
        thread::Builder::new()
            .name("snimzo-status".into())
            .spawn(move || {
                read_replies(
                    output,
                    sender,
                    |active| {
                        target.lock().unwrap().update(session, active, |value| {
                            tray::indicate_recording(hwnd, value);
                        });
                    },
                    || tray::refresh_preferences(hwnd),
                );
            })?;
        Ok(Self {
            child,
            answers,
            status,
            session,
            hwnd,
        })
    }

    fn send(&mut self, event: Event) -> io::Result<bool> {
        if self.child.try_wait()?.is_some() {
            return Err(disconnected());
        }
        native::allow_foreground(self.child.id());
        self.child
            .stdin
            .as_mut()
            .ok_or_else(disconnected)?
            .write_all(&[command(event)])?;
        // A successful write can still race the previous window closing.
        // Only a matching +/- completes a command. Neither the end of a
        // recording nor a preferences update releases a pending Quit.
        self.answers.recv().map_err(|_| disconnected())?
    }
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        tr!("Окно Snimzo закрылось.", "The Snimzo window closed."),
    )
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.status.lock().unwrap().retire(self.session, |active| {
            tray::indicate_recording(self.hwnd, active);
        });
        // Dropping stdin lets the child finish gracefully. Never kill a
        // worker that might be finishing a recording or closing a document.
    }
}

pub(super) fn resident() -> Result<(), String> {
    let status = Shared::default();
    let snapshot = status.clone();
    let (sender, events) = mpsc::channel();
    let tray = tray::start(move |event| {
        let at = *snapshot.lock().unwrap();
        let _ = sender.send(Request { event, at });
    })?;
    let executable = std::env::current_exe().map_err(|e| {
        trf!(
            "Не удалось определить путь к программе Snimzo. {e}",
            "Could not locate the Snimzo executable. {e}"
        )
    })?;
    let mut session: Option<Worker> = None;
    let mut updates = crate::windows::update::Updates::new();
    loop {
        let request = match events.recv_timeout(updates.timeout()) {
            Ok(request) if request.event != Event::CheckUpdates => request,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            other => {
                if session
                    .as_mut()
                    .is_some_and(|worker| matches!(worker.child.try_wait(), Ok(Some(_))))
                {
                    session = None;
                }
                if updates.tick(session.is_none(), other.is_ok()) {
                    break;
                }
                continue;
            }
        };
        if request.stale(*status.lock().unwrap()) {
            continue;
        }
        let event = request.event;
        if event == Event::Preferences {
            updates.settings_opened();
        }
        if let Some(worker) = session.as_mut() {
            match worker.send(event) {
                Ok(true) if event == Event::Quit => break,
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    session = None;
                    native::error(tray.hwnd(), &e.to_string());
                    continue;
                }
                Err(_) => session = None,
            }
        }
        if event == Event::Quit {
            break;
        }
        if !request.may_open(*status.lock().unwrap()) {
            continue;
        }
        let opened =
            Worker::open(&executable, tray.hwnd(), status.clone()).and_then(|mut worker| {
                worker.send(event)?;
                Ok(worker)
            });
        match opened {
            Ok(worker) => session = Some(worker),
            Err(error) => native::error(
                tray.hwnd(),
                &trf!(
                    "Не удалось открыть окно Snimzo. {error}",
                    "Could not open the Snimzo window. {error}"
                ),
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_preserves_existing_commands() {
        assert_eq!(
            [
                Event::Region,
                Event::Full,
                Event::Video,
                Event::Preferences,
                Event::Stop,
                Event::Quit
            ]
            .map(command),
            *b"RFVPSQ"
        );
    }

    #[test]
    fn notifications_do_not_acknowledge_commands_and_eof_clears_recording() {
        let (tx, rx) = mpsc::channel();
        let mut status = Status::default();
        let mut transitions = Vec::new();
        let mut refreshes = 0;
        read_replies(
            &b"L+BLB-EL+BL"[..],
            tx,
            |active| status.update(0, active, |v| transitions.push(v)),
            || refreshes += 1,
        );
        let answers = rx.into_iter().collect::<io::Result<Vec<_>>>().unwrap();
        assert_eq!(answers, [true, false, true]);
        assert_eq!(refreshes, 4);
        assert_eq!(transitions, [true, false, true, false]);
        assert!(!status.active);
        assert_eq!(status.recording, 2);
    }

    #[test]
    fn finish_signal_alone_never_confirms_quit_and_bad_replies_clear_status() {
        let (tx, rx) = mpsc::channel();
        let mut status = Status::default();
        read_replies(
            &b"BLEL"[..],
            tx,
            |active| status.update(0, active, |_| {}),
            || {},
        );
        assert!(rx.recv().is_err());
        assert!(!status.active);
        let (tx, rx) = mpsc::channel();
        read_replies(
            &b"B?+"[..],
            tx,
            |active| status.update(0, active, |_| {}),
            || {},
        );
        let error = rx.recv().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(rx.recv().is_err());
        assert!(!status.active);
    }

    #[test]
    fn worker_errors_identify_snimzo_in_both_languages() {
        use crate::i18n::{self, Language};
        for (language, invalid, closed) in [
            (Language::English, "Invalid reply", "window closed"),
            (Language::Russian, "Некорректный ответ", "закрылось"),
        ] {
            i18n::set(language);
            let (tx, rx) = mpsc::channel();
            read_replies(&b"?"[..], tx, |_| {}, || {});
            let reply = rx.recv().unwrap().unwrap_err().to_string();
            assert!(reply.contains("Snimzo") && reply.contains(invalid));
            let eof = disconnected().to_string();
            assert!(eof.contains("Snimzo") && eof.contains(closed));
        }
    }

    #[test]
    fn late_reader_cannot_change_another_sessions_status() {
        let mut status = Status::default();
        status.update(0, true, |_| {});
        status.retire(0, |v| assert!(!v));
        status.update(1, true, |v| assert!(v));
        status.update(0, false, |_| panic!("late EOF changed a newer session"));
        status.retire(0, |_| panic!("late retire changed a newer session"));
        assert!(status.active);
    }

    #[test]
    fn stop_is_never_replayed_as_start_but_capture_retries_after_eof() {
        let mut status = Status::default();
        let start = Request {
            event: Event::Video,
            at: status,
        };
        status.retire(0, |_| {});
        assert!(start.may_open(status));
        status.update(1, true, |_| {});
        let stop = Request {
            event: Event::Stop,
            at: status,
        };
        let capture = Request {
            event: Event::Region,
            at: status,
        };
        assert!(!stop.stale(status));
        assert!(!stop.may_open(status));
        assert!(start.stale(status));
        status.retire(1, |_| {});
        assert!(stop.stale(status));
        assert!(!stop.may_open(status));
        assert!(!start.may_open(status));
        assert!(capture.may_open(status));
        status.update(2, true, |_| {});
        assert!(stop.stale(status));
        assert!(!Request {
            event: Event::Quit,
            at: status
        }
        .may_open(status));
    }

    #[test]
    fn late_stop_cannot_open_a_selection_or_stop_a_subsequent_recording() {
        let mut status = Status::default();
        status.update(0, true, |_| {});
        let stop = Request {
            event: Event::Stop,
            at: status,
        };
        assert!(!stop.stale(status));
        assert!(Request {
            event: Event::Video,
            at: status
        }
        .stale(status));
        // E arrives between the stale check and the write to the pipe.
        status.update(0, false, |_| {});
        assert_eq!(command(stop.event), b'S');
        assert!(stop.stale(status));
        // Or the tray click arrives before its WM_RECORDING(false) message.
        let delayed = Request {
            event: Event::Stop,
            at: status,
        };
        assert!(delayed.stale(status));
        assert!(!delayed.may_open(status));
        status.update(0, true, |_| {});
        assert!(stop.stale(status));
        assert!(delayed.stale(status));
        assert!(!delayed.may_open(status));
    }
}
