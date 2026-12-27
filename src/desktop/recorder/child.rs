//! FFmpeg is an optional system executable. Never resolve a name through
//! PATH, the working directory, a project directory or a user preference.

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(super) fn program() -> Result<PathBuf, String> {
    let path = Path::new("/usr/bin/ffmpeg");
    // Keep distribution-managed links inside the trusted system bin tree.
    let validated = path.canonicalize().ok().filter(|target| {
        target.parent() == Some(Path::new("/usr/bin"))
            && target.metadata().is_ok_and(|m| {
                m.is_file() && m.uid() == 0 && m.mode() & 0o6022 == 0 && m.mode() & 0o111 != 0
            })
    });
    validated.ok_or_else(|| {
        tr!(
            "Для записи нужен системный FFmpeg в /usr/bin/ffmpeg.",
            "Recording requires the system FFmpeg at /usr/bin/ffmpeg."
        )
        .into()
    })
}

pub(super) fn command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.current_dir("/")
        .env_remove("PATH")
        .env_remove("LD_PRELOAD")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("FFREPORT")
        .env_remove("AV_LOG_FORCE_COLOR")
        .args(["-hide_banner", "-nostats", "-loglevel", "error"]);
    cmd
}

// A socket pair provides bounded reads without a blocked reader thread
// surviving cancellation. The movie itself always goes to a regular file.
pub(super) struct Process {
    child: Child,
    stream: UnixStream,
    eof: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        // Reap on a failed setup, early return or cancelled microphone test.
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Process {
    pub(super) fn start(mut cmd: Command, movie: Option<&fs::File>) -> Result<Self, String> {
        let mut spawn = || -> io::Result<Self> {
            let (stream, writer) = UnixStream::pair()?;
            stream.set_read_timeout(Some(Duration::from_millis(32)))?;
            let data = Stdio::from(std::os::fd::OwnedFd::from(writer));
            if let Some(output) = movie {
                cmd.stdin(Stdio::piped())
                    .stdout(output.try_clone()?)
                    .stderr(data);
            } else {
                cmd.stdin(Stdio::null()).stdout(data).stderr(Stdio::null());
            }
            Ok(Self {
                child: cmd.spawn()?,
                stream,
                eof: false,
            })
        };
        spawn().map_err(|e| {
            trf!(
                "Не удалось запустить FFmpeg. {e}",
                "Could not start FFmpeg. {e}"
            )
        })
    }

    pub(super) fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        match self.stream.read(buf) {
            Ok(n) => {
                self.eof = n == 0;
                Ok(n)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub(super) fn status(&mut self) -> Result<Option<ExitStatus>, String> {
        // A timeout may coincide with the final write. Never discard bytes
        // still buffered in the socket even if the child has already exited.
        if !self.eof {
            return Ok(None);
        }
        let status = self.child.try_wait().map_err(|e| e.to_string())?;
        if status.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(status)
    }

    pub(super) fn finish(&mut self) {
        // Only this private pipe can send FFmpeg commands. A normal 'q'
        // flushes delayed frames, AAC padding and the container trailer.
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
    }
}

/// Read capabilities or Pulse metadata without opening a capture stream.
pub(super) fn query(path: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = command(path);
    cmd.arg("-nostdin").args(args);
    let mut process = Process::start(cmd, None)?;
    let started = Instant::now();
    let mut result = Vec::new();
    let mut buf = [0; 4096];
    while started.elapsed() < Duration::from_secs(3) && result.len() < 256 * 1024 {
        let len = process.read(&mut buf)?;
        result.extend_from_slice(&buf[..len]);
        if len == 0 {
            if let Some(status) = process.status()? {
                if status.success() {
                    return Ok(String::from_utf8_lossy(&result).into_owned());
                }
                break;
            }
        }
    }
    Err(tr!(
        "FFmpeg не смог получить сведения о доступных устройствах или кодеках.",
        "FFmpeg could not list the available devices or encoders."
    )
    .into())
}
