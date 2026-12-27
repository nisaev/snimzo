//! Synchronous WinHTTP download for the optional FFmpeg component.
//! The installer owns the staging file and verifies its pinned SHA-256
//! before treating these bytes as an archive.

use std::io::{self, Read, Write};

pub const ARCHIVE_SIZE: u64 = 75_452_955;
const ARCHIVE_URL: &str =
    "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build.7z";
const ASSET_HOST: &str = "release-assets.githubusercontent.com";
const MAX_URL: usize = 16 * 1024;
const CHUNK: usize = 64 * 1024;

fn invalid_url() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Загрузка FFmpeg остановлена. Сервер вернул недопустимое перенаправление.",
            "FFmpeg download stopped. The server returned an invalid redirect."
        ),
    )
}

fn wrong_size() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Размер загруженного архива FFmpeg не совпадает с ожидаемым.",
            "The downloaded FFmpeg archive has an unexpected size."
        ),
    )
}

// Hostnames passed to WinHttpConnect always come from constants. Never
// resolve a relative URL or accept user info, alternate ports or fragments.
// The signed query is opaque and must reach WinHTTP byte-for-byte unchanged.
fn target(url: &str) -> io::Result<(&'static str, &str)> {
    if url.len() > MAX_URL {
        return Err(invalid_url());
    }
    let rest = url.strip_prefix("https://").ok_or_else(invalid_url)?;
    let (host, object) = rest.split_at(rest.find('/').ok_or_else(invalid_url)?);
    if url == ARCHIVE_URL {
        return Ok(("github.com", object));
    }
    let path = object.split_once('?').map_or(object, |(path, _)| path);
    if host != ASSET_HOST
        || path.len() < 2
        || path.starts_with("//")
        || path.split('/').any(|part| matches!(part, "." | ".."))
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~'))
    {
        return Err(invalid_url());
    }
    let mut bytes = object.bytes();
    while let Some(b) = bytes.next() {
        if !b.is_ascii_graphic() || matches!(b, b'\\' | b'#' | b'"' | b'<' | b'>') {
            return Err(invalid_url());
        }
        if b == b'%' {
            let a = bytes
                .next()
                .filter(u8::is_ascii_hexdigit)
                .ok_or_else(invalid_url)?;
            let b = bytes
                .next()
                .filter(u8::is_ascii_hexdigit)
                .ok_or_else(invalid_url)?;
            if a == b'0' && matches!(b.to_ascii_lowercase(), b'0' | b'a' | b'd') {
                return Err(invalid_url());
            }
        }
    }
    Ok((ASSET_HOST, object))
}

fn check_length(header: Option<&str>) -> io::Result<()> {
    // A chunked body may omit Content-Length. Always count the body itself.
    if let Some(value) = header {
        if !value.bytes().all(|b| b.is_ascii_digit()) || value.parse::<u64>() != Ok(ARCHIVE_SIZE) {
            return Err(wrong_size());
        }
    }
    Ok(())
}

fn transfer(
    mut source: impl Read,
    output: &mut impl Write,
    expected: u64,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut block = vec![0; CHUNK];
    let mut total = 0;
    while total < expected {
        let count = (expected - total).min(CHUNK as u64) as usize;
        // WinHTTP may yield small fragments. Report complete blocks and
        // the final partial block, without reading ahead after cancellation.
        if let Err(error) = source.read_exact(&mut block[..count]) {
            return Err(if error.kind() == io::ErrorKind::UnexpectedEof {
                wrong_size()
            } else {
                error
            });
        }
        output.write_all(&block[..count])?;
        total += count as u64;
        progress(total)?;
    }
    if source.read(&mut block[..1])? != 0 {
        return Err(wrong_size());
    }
    Ok(())
}

#[cfg(windows)]
pub use native::fetch;

#[cfg(windows)]
mod native {
    use super::*;
    use std::{
        ffi::c_void,
        fs::File,
        ptr::{null, null_mut, NonNull},
    };

    type Raw = *mut c_void;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_FLAG_ESCAPE_DISABLE: u32 = 0x40;
    const WINHTTP_FLAG_REFRESH: u32 = 0x100;
    const WINHTTP_OPTION_CONNECT_RETRIES: u32 = 4;
    const WINHTTP_OPTION_DISABLE_FEATURE: u32 = 63;
    const WINHTTP_OPTION_AUTOLOGON_POLICY: u32 = 77;
    const WINHTTP_OPTION_SECURE_PROTOCOLS: u32 = 84;
    const WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH: u32 = 2;
    const WINHTTP_DISABLE_COOKIES: u32 = 1;
    const WINHTTP_DISABLE_REDIRECTS: u32 = 2;
    const WINHTTP_DISABLE_AUTHENTICATION: u32 = 4;
    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_LOCATION: u32 = 33;
    const TLS_1_2: u32 = 0x800;
    const TLS_1_3: u32 = 0x2000;
    const ERROR_WINHTTP_HEADER_NOT_FOUND: i32 = 12150;
    const MAX_REDIRECTS: usize = 3;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access: u32,
            proxy: *const u16,
            bypass: *const u16,
            flags: u32,
        ) -> Raw;
        fn WinHttpSetTimeouts(
            session: Raw,
            resolve: i32,
            connect: i32,
            send: i32,
            receive: i32,
        ) -> i32;
        fn WinHttpSetOption(handle: Raw, option: u32, value: Raw, size: u32) -> i32;
        fn WinHttpConnect(session: Raw, server: *const u16, port: u16, reserved: u32) -> Raw;
        fn WinHttpOpenRequest(
            connection: Raw,
            verb: *const u16,
            object: *const u16,
            version: *const u16,
            referer: *const u16,
            accept: *const *const u16,
            flags: u32,
        ) -> Raw;
        fn WinHttpSendRequest(
            request: Raw,
            headers: *const u16,
            length: u32,
            body: Raw,
            body_len: u32,
            total_len: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: Raw, reserved: Raw) -> i32;
        fn WinHttpQueryHeaders(
            request: Raw,
            info: u32,
            name: *const u16,
            buffer: Raw,
            bytes: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpReadData(request: Raw, buffer: Raw, size: u32, received: *mut u32) -> i32;
        fn WinHttpCloseHandle(handle: Raw) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn last_code() -> i32 {
        io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or_default()
    }

    fn failure(code: i32) -> io::Error {
        // Never include a redirect target or response body in diagnostics.
        let message = match code {
            12002 => tr!(
                "Истекло время ожидания загрузки FFmpeg.",
                "The FFmpeg download timed out."
            ),
            12175 | 12188 => tr!(
                "Не удалось установить защищённое соединение для загрузки FFmpeg.",
                "Could not establish a secure connection to download FFmpeg."
            ),
            _ => tr!(
                "Не удалось загрузить FFmpeg. Проверьте подключение к интернету.",
                "Could not download FFmpeg. Check your internet connection."
            ),
        };
        io::Error::other(format!("{message} (WinHTTP {code})"))
    }

    fn checked(success: i32) -> io::Result<()> {
        if success == 0 {
            Err(failure(last_code()))
        } else {
            Ok(())
        }
    }

    // Every successful WinHttpOpen, Connect and OpenRequest transfers one
    // handle. Lexical scopes release child handles before their parents.
    struct Handle(NonNull<c_void>);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.raw());
            }
        }
    }

    impl Handle {
        fn take(pointer: Raw) -> io::Result<Self> {
            NonNull::new(pointer)
                .map(Self)
                .ok_or_else(|| failure(last_code()))
        }

        fn raw(&self) -> Raw {
            self.0.as_ptr()
        }

        fn option(&self, option: u32, mut value: u32) -> io::Result<()> {
            checked(unsafe {
                WinHttpSetOption(
                    self.raw(),
                    option,
                    std::ptr::from_mut(&mut value).cast(),
                    size_of::<u32>() as u32,
                )
            })
        }

        fn session() -> io::Result<Self> {
            let agent = wide("Snimzo-Installer/1.0");
            let session = Self::take(unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    null(),
                    null(),
                    0,
                )
            })?;
            checked(unsafe { WinHttpSetTimeouts(session.raw(), 10_000, 15_000, 15_000, 30_000) })?;
            session.option(WINHTTP_OPTION_CONNECT_RETRIES, 2)?;
            // Older Windows 10 builds do not recognize the TLS 1.3 flag.
            // Both configurations leave all certificate checks intact.
            if session
                .option(WINHTTP_OPTION_SECURE_PROTOCOLS, TLS_1_2 | TLS_1_3)
                .is_err()
            {
                session.option(WINHTTP_OPTION_SECURE_PROTOCOLS, TLS_1_2)?;
            }
            Ok(session)
        }

        fn get(&self, path: &str) -> io::Result<Self> {
            let path = wide(path);
            let verb = wide("GET");
            let mime = wide("application/octet-stream");
            let accept = [mime.as_ptr(), null()];
            let request = Self::take(unsafe {
                WinHttpOpenRequest(
                    self.raw(),
                    verb.as_ptr(),
                    path.as_ptr(),
                    null(),
                    null(),
                    accept.as_ptr(),
                    WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE | WINHTTP_FLAG_REFRESH,
                )
            })?;
            request.option(
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            )?;
            request.option(
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_REDIRECTS
                    | WINHTTP_DISABLE_COOKIES
                    | WINHTTP_DISABLE_AUTHENTICATION,
            )?;
            let headers = wide("Accept-Encoding: identity\r\n");
            checked(unsafe {
                WinHttpSendRequest(
                    request.raw(),
                    headers.as_ptr(),
                    (headers.len() - 1) as u32,
                    null_mut(),
                    0,
                    0,
                    0,
                )
            })?;
            checked(unsafe { WinHttpReceiveResponse(request.raw(), null_mut()) })?;
            Ok(request)
        }

        fn header(&self, field: u32) -> io::Result<Option<String>> {
            let mut buffer = vec![0u16; MAX_URL + 1];
            let mut bytes = (buffer.len() * 2) as u32;
            let ok = unsafe {
                WinHttpQueryHeaders(
                    self.raw(),
                    field,
                    null(),
                    buffer.as_mut_ptr().cast(),
                    &mut bytes,
                    null_mut(),
                )
            };
            if ok == 0 {
                return match last_code() {
                    ERROR_WINHTTP_HEADER_NOT_FOUND => Ok(None),
                    code => Err(failure(code)),
                };
            }
            // On success the byte count excludes the terminating UTF-16 NUL.
            if bytes % 2 != 0 || bytes as usize > MAX_URL * 2 {
                return Err(invalid_url());
            }
            String::from_utf16(&buffer[..bytes as usize / 2])
                .map(Some)
                .map_err(|_| invalid_url())
        }
    }

    struct Body<'a>(&'a Handle);
    impl Read for Body<'_> {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            let mut received = 0;
            checked(unsafe {
                WinHttpReadData(
                    self.0.raw(),
                    data.as_mut_ptr().cast(),
                    data.len().min(u32::MAX as usize) as u32,
                    &mut received,
                )
            })?;
            Ok(received as usize)
        }
    }

    pub fn fetch(
        output: &mut File,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let session = Handle::session()?;
        let mut url = ARCHIVE_URL.to_owned();
        for hop in 0..=MAX_REDIRECTS {
            let (host, path) = target(&url)?;
            let server = wide(host);
            let connection =
                Handle::take(unsafe { WinHttpConnect(session.raw(), server.as_ptr(), 443, 0) })?;
            let request = connection.get(path)?;
            let status = request
                .header(WINHTTP_QUERY_STATUS_CODE)?
                .and_then(|code| code.parse::<u16>().ok())
                .unwrap_or_default();
            match status {
                200 => {
                    check_length(request.header(WINHTTP_QUERY_CONTENT_LENGTH)?.as_deref())?;
                    return transfer(Body(&request), output, ARCHIVE_SIZE, progress);
                }
                301 | 302 | 303 | 307 | 308 => {
                    if hop == MAX_REDIRECTS {
                        return Err(invalid_url());
                    }
                    url = request
                        .header(WINHTTP_QUERY_LOCATION)?
                        .ok_or_else(invalid_url)?;
                }
                _ => {
                    let message = tr!(
                        "Сервер отклонил загрузку FFmpeg.",
                        "The server rejected the FFmpeg download."
                    );
                    return Err(io::Error::other(format!("{message} (HTTP {status})")));
                }
            }
        }
        Err(invalid_url())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_release_and_exact_https_asset_host_are_allowed() {
        assert_eq!(
            target(ARCHIVE_URL).unwrap(),
            (
                "github.com",
                "/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build.7z"
            )
        );
        for invalid in [
            "http://release-assets.githubusercontent.com/file",
            "https://github.com/GyanD/codexffmpeg/releases/latest",
            "https://release-assets.githubusercontent.com.bad.example/file",
            "https://release-assets.githubusercontent.com@bad.example/file",
            "https://name@release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com:443/file",
            "https://release-assets.githubusercontent.com//bad.example/file",
            "https://release-assets.githubusercontent.com/../file",
            "https://release-assets.githubusercontent.com/%2e%2e/file",
            "https://release-assets.githubusercontent.com/file#fragment",
            "https://release-assets.githubusercontent.com/file?q=oops%0d%0aHeader",
            "https://release-assets.githubusercontent.com/file?q=%",
            "https://release-assets.githubusercontent.com/file?q=x\r\n",
            "https://release-assets.githubusercontent.com/file\0",
            "https://release-assets.githubusercontent.com/bad\\path",
            "//release-assets.githubusercontent.com/file",
            "/file",
        ] {
            assert!(target(invalid).is_err());
        }
        assert!(target(&format!("{ARCHIVE_URL}?extra")).is_err());
        assert!(target(&format!("https://{ASSET_HOST}/{}", "x".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn signed_query_is_preserved_and_errors_do_not_echo_it() {
        let object =
            "/github-production-release-asset/42/ab-cd?sig=a%2Bb%2Fc%3D&name=ffmpeg+9.1%3B&x=v==";
        let url = format!("https://{ASSET_HOST}{object}");
        assert_eq!(target(&url).unwrap(), (ASSET_HOST, object));
        let err = target(&format!("https://bad.example{object}")).unwrap_err();
        assert!(!err.to_string().contains("sig="));
    }

    #[test]
    fn length_may_be_absent_but_must_match_if_declared() {
        assert!(check_length(None).is_ok());
        assert!(check_length(Some("75452955")).is_ok());
        for value in [
            "",
            "+75452955",
            "75452954",
            "75452956",
            "75452955, 1",
            "18446744073709551616",
        ] {
            assert!(check_length(Some(value)).is_err());
        }
    }

    struct Fragments<'a>(&'a [u8]);

    impl Read for Fragments<'_> {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            let size = data.len().min(997);
            self.0.read(&mut data[..size])
        }
    }

    #[test]
    fn short_reads_report_complete_blocks_and_the_final_total() {
        let source = vec![37u8; 2 * CHUNK + 19];
        let mut output = Vec::new();
        let mut totals = Vec::new();
        transfer(
            Fragments(&source),
            &mut output,
            source.len() as u64,
            &mut |total| {
                totals.push(total);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(totals, [65_536, 131_072, 131_091]);
        assert_eq!(source, output);
    }

    #[test]
    fn callback_error_stops_before_reading_any_more_bytes() {
        let mut source = io::Cursor::new(vec![8; 2 * CHUNK]);
        let mut output = Vec::new();
        let error = transfer(&mut source, &mut output, 2 * CHUNK as u64, &mut |_| {
            Err(io::Error::new(io::ErrorKind::Interrupted, "stop"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(source.position(), CHUNK as u64);
        assert_eq!(output.len(), CHUNK);
    }

    #[test]
    fn truncated_and_oversized_bodies_fail_without_writing_past_the_limit() {
        for length in [0, 3, 5, 200] {
            let mut output = Vec::new();
            let source = vec![0u8; length];
            let err = transfer(source.as_slice(), &mut output, 4, &mut |_| Ok(())).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(output.len() <= 4);
        }
    }
}
