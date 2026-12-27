//! Linux image clipboard. A selection has to be served after the editor exits.
//! Only the final PNG crosses a private socket. Never query the current contents
//! or clear the clipboard before a replacement has been accepted.

use std::{
    env,
    ffi::OsStr,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const HELPER: &str = "--clipboard";
const TIMEOUT: Duration = Duration::from_secs(5);
const MIN_PNG: usize = 33 + 13 + 12; // Signature + IHDR, a nonempty IDAT, IEND.
const MAX_PNG: usize = 256 * 1024 * 1024;

// Check the framing of our encoder's output. Only RGB pixels and the image
// chunks may reach the clipboard. No text, embedded files or extra metadata.
fn complete_png(bytes: &[u8]) -> bool {
    if !(MIN_PNG..=MAX_PNG).contains(&bytes.len())
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || bytes[16..20] == [0; 4]
        || bytes[20..24] == [0; 4]
        || bytes[24..29] != [8, 2, 0, 0, 0]
        || !bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
    {
        return false;
    }
    let mut chunks = &bytes[33..bytes.len() - 12];
    while !chunks.is_empty() {
        if chunks.len() < 12 || &chunks[4..8] != b"IDAT" {
            return false;
        }
        let payload = u32::from_be_bytes(chunks[..4].try_into().unwrap()) as usize;
        if payload == 0 || payload > chunks.len() - 12 {
            return false;
        }
        chunks = &chunks[payload + 12..];
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Provider {
    Wayland,
    Gtk,
    Xclip,
}

fn publish(wayland: bool, display: bool, mut try_copy: impl FnMut(Provider) -> bool) -> bool {
    // A background GTK process has no Wayland input serial. Prefer the
    // compositor-aware utility, then use X11 only if a display exists.
    (wayland && try_copy(Provider::Wayland))
        || (display && (try_copy(Provider::Gtk) || try_copy(Provider::Xclip)))
}

pub fn copy_png(bytes: &[u8]) -> Result<(), String> {
    if !complete_png(bytes) {
        return Err(tr!(
            "Не удалось подготовить PNG для копирования.",
            "Could not prepare the PNG for copying."
        )
        .into());
    }
    if cfg!(test) {
        return Ok(());
    }
    let set = |key| env::var_os(key).is_some_and(|s| !s.is_empty());
    let wayland = set("WAYLAND_DISPLAY")
        || set("WAYLAND_SOCKET")
        || env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"));
    let display = set("DISPLAY");
    if publish(wayland, display, |provider| send(provider, bytes).is_ok()) {
        return Ok(());
    }
    Err(if wayland {
        tr!(
            "Не удалось скопировать изображение. Проверьте доступ к Wayland и наличие wl-copy.",
            "Could not copy the image. Check your Wayland session and whether wl-copy is available."
        )
    } else {
        tr!(
            "Не удалось скопировать изображение. Проверьте доступ к X11 и наличие GTK 3 или xclip.",
            "Could not copy the image. Check your X11 session and whether GTK 3 or xclip is available."
        )
    }.into())
}

// Avoid shell expansion and executables from the current directory or PATH.
fn utility(name: &str, args: &[&str]) -> io::Result<Command> {
    let path = [
        "/usr/bin",
        "/bin",
        "/run/current-system/sw/bin",
        "/usr/local/bin",
    ]
    .into_iter()
    .map(|dir| Path::new(dir).join(name))
    .find(|path| path.is_file())
    .ok_or(io::ErrorKind::NotFound)?;
    let mut command = Command::new(path);
    command.args(args);
    Ok(command)
}

fn send(provider: Provider, bytes: &[u8]) -> io::Result<()> {
    let mut command = match provider {
        Provider::Wayland => utility("wl-copy", &["--type", "image/png"])?,
        Provider::Xclip => utility(
            "xclip",
            &["-selection", "clipboard", "-in", "-target", "image/png"],
        )?,
        Provider::Gtk => {
            // Execute the current binary even if it was moved after startup.
            let mut command = Command::new("/proc/self/exe");
            command.arg(HELPER).env("GDK_BACKEND", "x11");
            command
        }
    };
    // Reserve the waiter before starting a long-lived child. If threads are
    // exhausted we can still fall back without leaving an untracked owner.
    let waiter = (provider == Provider::Gtk).then(start_waiter).transpose()?;
    let (mut socket, input) = UnixStream::pair()?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    let mut child = command
        .stdin(Stdio::from(OwnedFd::from(input)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    drop(command); // Release the parent's duplicate of the receiving end.
    let result = if provider == Provider::Gtk {
        send_to_helper(&mut socket, bytes)
    } else {
        // Both tools normally fork their own selection owner.
        socket
            .write_all(bytes)
            .and_then(|_| socket.shutdown(Shutdown::Write))
            .and_then(|_| wait_for_launcher(&mut child))
    };
    if let Err(error) = result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    if let Some(waiter) = waiter {
        if let Err(mpsc::SendError(mut child)) = waiter.send(child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }
    Ok(())
}

// Reap the helper when the selection changes while the editor is still alive.
// Closing the editor first leaves the independent owner serving requests.
fn start_waiter() -> io::Result<mpsc::Sender<Child>> {
    let (tx, rx) = mpsc::channel::<Child>();
    thread::Builder::new()
        .name("snimzo-clipboard".into())
        .spawn(move || {
            if let Ok(mut child) = rx.recv() {
                let _ = child.wait();
            }
        })?;
    Ok(tx)
}

fn send_to_helper(socket: &mut UnixStream, bytes: &[u8]) -> io::Result<()> {
    // Do not transfer a potentially large image if GTK cannot initialize.
    let mut reply = [0];
    socket.read_exact(&mut reply)?;
    if reply != [b'R'] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    socket.write_all(&(bytes.len() as u32).to_le_bytes())?;
    socket.write_all(bytes)?;
    socket.shutdown(Shutdown::Write)?;
    socket.read_exact(&mut reply)?;
    if reply != [b'+'] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn wait_for_launcher(child: &mut Child) -> io::Result<()> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(status.to_string()))
            };
        }
        if start.elapsed() >= TIMEOUT {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn receive(mut input: impl Read) -> Option<Vec<u8>> {
    let mut header = [0; 4];
    input.read_exact(&mut header).ok()?;
    let len = u32::from_le_bytes(header) as usize;
    if !(MIN_PNG..=MAX_PNG).contains(&len) {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).ok()?;
    bytes.resize(len, 0);
    input.read_exact(&mut bytes).ok()?;
    if input.read(&mut [0]).ok()? != 0 {
        return None;
    }
    complete_png(&bytes).then_some(bytes)
}

/// Dispatch before initializing GPUI. Only accept the private socket
/// protocol, so a manual invocation cannot consume terminal input.
pub fn handle_helper() -> bool {
    if env::args_os().nth(1).as_deref() != Some(OsStr::new(HELPER)) {
        return false;
    }
    if cfg!(test) {
        return true;
    }
    let Ok(fd) = io::stdin().as_fd().try_clone_to_owned() else {
        return true;
    };
    let socket = UnixStream::from(fd);
    if socket.set_read_timeout(Some(TIMEOUT)).is_err() {
        return true;
    }
    gtk::serve(socket);
    true
}

mod gtk {
    use super::UnixStream;
    use std::{
        ffi::{c_char, c_int, c_uint, c_void},
        io::Write,
        ptr::null_mut,
        sync::OnceLock,
    };

    type Raw = *mut c_void;
    type Get = unsafe extern "C" fn(Raw, Raw, c_uint, Raw);
    type Clear = unsafe extern "C" fn(Raw, Raw);
    type Timeout = unsafe extern "C" fn(Raw) -> c_int;
    type Register = unsafe extern "C" fn(Raw, *const Target, c_uint, Get, Clear, Raw) -> c_int;
    type Atom = unsafe extern "C" fn(*const c_char) -> Raw;
    type SetData = unsafe extern "C" fn(Raw, Raw, c_int, *const u8, c_int);
    type Main = unsafe extern "C" fn();

    #[repr(C)]
    struct Target {
        name: *const c_char,
        flags: c_uint,
        info: c_uint,
    }

    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> Raw;
        fn dlsym(handle: Raw, name: *const c_char) -> Raw;
    }

    // Each helper has exactly one immutable offer. GTK may invoke callbacks
    // during shutdown, so their data and function pointers live until exit.
    struct Offer {
        bytes: Vec<u8>,
        atom: Atom,
        set_data: SetData,
        quit: Main,
    }
    static OFFER: OnceLock<Offer> = OnceLock::new();

    unsafe extern "C" fn provide(_: Raw, data: Raw, _: c_uint, _: Raw) {
        if let Some(offer) = OFFER.get() {
            // gtk_selection_data_set copies the requested bytes immediately.
            unsafe {
                let mime = (offer.atom)(c"image/png".as_ptr());
                (offer.set_data)(
                    data,
                    mime,
                    8,
                    offer.bytes.as_ptr(),
                    offer.bytes.len() as c_int,
                );
            }
        }
    }

    unsafe extern "C" fn replaced(_: Raw, _: Raw) {
        if let Some(offer) = OFFER.get() {
            unsafe { (offer.quit)() };
        }
    }

    unsafe extern "C" fn expire(_: Raw) -> c_int {
        unsafe { replaced(null_mut(), null_mut()) };
        0
    }

    pub(super) fn serve(mut reply: UnixStream) {
        const RTLD_NOW: c_int = 2;
        const LIFETIME_SECONDS: c_uint = 30 * 60;
        // Resolve every symbol before initializing GTK or touching CLIPBOARD.
        // Keep the module loaded for this helper's lifetime: registered GTK
        // types and callbacks are not safe to unload individually.
        let library = unsafe { dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_NOW) };
        if library.is_null() {
            return;
        }
        macro_rules! function {
            ($name:literal, $signature:ty) => {{
                let pointer = unsafe { dlsym(library, $name.as_ptr()) };
                if pointer.is_null() {
                    return;
                }
                // POSIX dlsym returns the address of the named C function.
                unsafe { std::mem::transmute::<Raw, $signature>(pointer) }
            }};
        }
        let init = function!(
            c"gtk_init_check",
            unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int
        );
        let atom = function!(c"gdk_atom_intern_static_string", Atom);
        let clipboard = function!(c"gtk_clipboard_get", unsafe extern "C" fn(Raw) -> Raw);
        let register = function!(c"gtk_clipboard_set_with_data", Register);
        let set_data = function!(c"gtk_selection_data_set", SetData);
        let timeout = function!(
            c"g_timeout_add_seconds",
            unsafe extern "C" fn(c_uint, Timeout, Raw) -> c_uint
        );
        let run = function!(c"gtk_main", Main);
        let quit = function!(c"gtk_main_quit", Main);
        if unsafe { init(null_mut(), null_mut()) } == 0 {
            return;
        }
        let selection = unsafe { clipboard(atom(c"CLIPBOARD".as_ptr())) };
        if selection.is_null() || reply.write_all(b"R").is_err() {
            return;
        }
        let Some(bytes) = super::receive(&reply) else {
            return;
        };
        let target = Target {
            name: c"image/png".as_ptr(),
            flags: 0,
            info: 0,
        };
        if OFFER
            .set(Offer {
                bytes,
                atom,
                set_data,
                quit,
            })
            .is_err()
        {
            return;
        }
        // This API reports success and serves the encoded PNG as-is. No
        // GdkPixbuf decode or second full-size pixel allocation is needed.
        if unsafe { register(selection, &target, 1, provide, replaced, null_mut()) } == 0 {
            return;
        }
        if reply.write_all(b"+").is_err() {
            return;
        }
        drop(reply);
        unsafe {
            timeout(LIFETIME_SECONDS, expire, null_mut());
            run();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Vec<u8> {
        crate::desktop::png::encode_png(&crate::bitmap::Bitmap::sample(3, 2)).unwrap()
    }

    #[test]
    fn providers_stop_after_success_and_skip_unavailable_displays() {
        use Provider::*;
        for (wayland, display, success, expected) in [
            (true, true, Some(Wayland), vec![Wayland]),
            (true, true, Some(Gtk), vec![Wayland, Gtk]),
            (true, false, None, vec![Wayland]),
            (false, true, Some(Gtk), vec![Gtk]),
            (false, true, Some(Xclip), vec![Gtk, Xclip]),
            (false, true, None, vec![Gtk, Xclip]),
            (false, false, None, vec![]),
        ] {
            let mut attempts = Vec::new();
            let copied = publish(wayland, display, |provider| {
                attempts.push(provider);
                Some(provider) == success
            });
            assert_eq!(copied, success.is_some());
            assert_eq!(attempts, expected);
        }
    }

    #[test]
    fn only_a_complete_encoded_png_can_be_offered() {
        let png = image();
        assert!(complete_png(&png));
        assert!(copy_png(&[]).is_err());
        for n in 0..png.len() {
            assert!(!complete_png(&png[..n]));
        }
        let mut malformed = png.clone();
        malformed[33..37].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(!complete_png(&malformed));
        let mut metadata = png;
        metadata[37..41].copy_from_slice(b"tEXt");
        assert!(!complete_png(&metadata));
    }

    #[test]
    fn incomplete_or_oversized_packets_are_rejected_before_publication() {
        let png = image();
        let mut packet = (png.len() as u32).to_le_bytes().to_vec();
        packet.extend(&png);
        assert_eq!(receive(packet.as_slice()), Some(png));
        for end in 0..packet.len() {
            assert!(receive(&packet[..end]).is_none());
        }
        packet.push(0);
        assert!(receive(packet.as_slice()).is_none());
        assert!(receive(&u32::MAX.to_le_bytes()[..]).is_none());
    }

    #[test]
    fn a_failed_startup_receives_no_image() {
        let (mut client, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"-").unwrap();
        assert!(send_to_helper(&mut client, &image()).is_err());
        drop(client);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn socket_requires_positive_acknowledgement_and_preserves_every_byte() {
        let png = image();
        for reply in [b"+".as_slice(), b"-", b""] {
            let (mut client, mut peer) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(TIMEOUT)).unwrap();
            peer.set_read_timeout(Some(TIMEOUT)).unwrap();
            let worker = thread::spawn(move || {
                peer.write_all(b"R").unwrap();
                let bytes = receive(&peer).unwrap();
                peer.write_all(reply).unwrap();
                bytes
            });
            assert_eq!(send_to_helper(&mut client, &png).is_ok(), reply == b"+");
            assert_eq!(worker.join().unwrap(), png);
        }
    }
}
