//! Anonymous WinHTTP transport for the update worker. Build both GitHub
//! endpoints locally. The release JSON never supplies a URL to this layer.

use std::{
    ffi::c_void,
    io::{self, Read},
    ptr::{null, null_mut, NonNull},
    time::{Duration, Instant},
};

const API: &str = "api.github.com";
const RELEASES: &str = "github.com";
const ASSETS: &str = "release-assets.githubusercontent.com";
const LATEST: &str = "/repos/nisaev/snimzo/releases/latest";
const MAX_JSON: usize = 1024 * 1024;
const MAX_INSTALLER: usize = 128 * 1024 * 1024;
const MAX_LOCATION: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 3;

pub(super) fn latest() -> io::Result<Vec<u8>> {
    fetch(Request::Latest)
}

pub(super) fn installer(tag: &str, name: &str, expected_size: u64) -> io::Result<Vec<u8>> {
    fetch(Request::installer(tag, name, expected_size)?)
}

enum Request {
    Latest,
    Installer { path: String, size: usize },
}

impl Request {
    fn installer(tag: &str, name: &str, size: u64) -> io::Result<Self> {
        // Three canonical, unsigned decimal components. No path separators,
        // percent-encoding, prerelease suffixes, build metadata or whitespace.
        let version = tag.strip_prefix('v').ok_or_else(invalid_release)?;
        let mut parts = version.split('.');
        for _ in 0..3 {
            let part = parts.next().ok_or_else(invalid_release)?;
            if part.is_empty()
                || part.len() > 20
                || (part.starts_with('0') && part.len() > 1)
                || !part.bytes().all(|b| b.is_ascii_digit())
                || part.parse::<u64>().is_err()
            {
                return Err(invalid_release());
            }
        }
        if parts.next().is_some() || name != format!("Snimzo-Setup-{version}-x64.exe") {
            return Err(invalid_release());
        }
        if !(1..=MAX_INSTALLER as u64).contains(&size) {
            return Err(invalid_size());
        }
        Ok(Self::Installer {
            path: format!("/nisaev/snimzo/releases/download/{tag}/{name}"),
            size: size as usize,
        })
    }

    fn endpoint(&self) -> (&'static str, &str) {
        match self {
            Self::Latest => (API, LATEST),
            Self::Installer { path, .. } => (RELEASES, path),
        }
    }

    fn accept(&self) -> &'static str {
        match self {
            Self::Latest => "application/vnd.github+json",
            Self::Installer { .. } => "application/octet-stream",
        }
    }

    fn deadline(&self) -> Instant {
        Instant::now()
            + match self {
                Self::Latest => Duration::from_secs(60),
                Self::Installer { .. } => Duration::from_secs(15 * 60),
            }
    }

    fn redirect<'a>(&self, location: &'a str, hop: usize) -> io::Result<&'a str> {
        if matches!(self, Self::Latest) || hop >= MAX_REDIRECTS || location.len() > MAX_LOCATION {
            return Err(invalid_redirect());
        }
        // Compare the entire authority, not a suffix or a user-controlled
        // prefix. The corresponding WinHttpConnect always uses ASSETS:443.
        let rest = location
            .strip_prefix("https://")
            .ok_or_else(invalid_redirect)?;
        let object = rest.strip_prefix(ASSETS).ok_or_else(invalid_redirect)?;
        let (path, query) = object.split_once('?').unwrap_or((object, ""));
        let path = path.strip_prefix('/').ok_or_else(invalid_redirect)?;
        if path.split('/').any(|p| matches!(p, "" | "." | ".."))
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~'))
        {
            return Err(invalid_redirect());
        }

        // Validate the signed query without parsing fields or re-encoding
        // them. In particular, '+' and "%2B" must remain distinct.
        let mut bytes = query.bytes();
        while let Some(b) = bytes.next() {
            if !b.is_ascii_graphic() || matches!(b, b'\\' | b'#' | b'"' | b'<' | b'>') {
                return Err(invalid_redirect());
            }
            if b == b'%' {
                let hex = |b: u8| (b as char).to_digit(16).ok_or_else(invalid_redirect);
                let hi = hex(bytes.next().ok_or_else(invalid_redirect)?)?;
                let lo = hex(bytes.next().ok_or_else(invalid_redirect)?)?;
                if ((hi * 16 + lo) as u8).is_ascii_control() {
                    return Err(invalid_redirect());
                }
            }
        }
        Ok(object)
    }

    fn read_body(&self, length: Option<&str>, mut input: impl Read) -> io::Result<Vec<u8>> {
        let declared = length
            .map(|s| {
                if !s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid_size());
                }
                s.parse::<usize>().map_err(|_| invalid_size())
            })
            .transpose()?;
        let (limit, exact) = match self {
            Self::Latest => {
                let limit = declared.unwrap_or(MAX_JSON);
                if !(1..=MAX_JSON).contains(&limit) {
                    return Err(invalid_size());
                }
                (limit, declared.is_some())
            }
            Self::Installer { size, .. } => {
                if declared.is_some_and(|length| length != *size) {
                    return Err(invalid_size());
                }
                (*size, true)
            }
        };
        // Do not trust Content-Length alone: a chunked body can omit it.
        // The extra EOF probe never becomes part of the returned bytes.
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(limit).map_err(|_| {
            io::Error::other(tr!(
                "Недостаточно памяти для загрузки обновления.",
                "Not enough memory to download the update."
            ))
        })?;
        let mut block = [0u8; 64 * 1024];
        while bytes.len() < limit {
            let wanted = block.len().min(limit - bytes.len());
            let received = input.read(&mut block[..wanted])?;
            if received == 0 {
                break;
            }
            bytes.extend_from_slice(&block[..received]);
        }
        if bytes.is_empty()
            || (exact && bytes.len() != limit)
            || (bytes.len() == limit && input.read(&mut block[..1])? != 0)
        {
            return Err(invalid_size());
        }
        Ok(bytes)
    }
}

fn invalid_release() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Версия или имя установщика Snimzo указаны неверно.",
            "Invalid Snimzo version or installer name."
        ),
    )
}

fn invalid_size() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Размер загруженных данных обновления не совпадает с ожидаемым.",
            "The update download has an unexpected size."
        ),
    )
}

fn invalid_redirect() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Загрузка обновления остановлена из-за недопустимого перенаправления.",
            "The update download stopped because of an invalid redirect."
        ),
    )
}

fn invalid_response() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr!(
            "Неожиданный ответ сервера обновлений.",
            "Unexpected response from the update server."
        ),
    )
}

fn status_error(status: u32) -> io::Error {
    let message = match status {
        403 | 429 => tr!(
            "GitHub временно ограничил доступ. Повторите попытку позже.",
            "GitHub has limited access. Please try again later."
        ),
        404 => tr!(
            "Выпуск Snimzo не найден на GitHub.",
            "The Snimzo release was not found on GitHub."
        ),
        407 => tr!(
            "Прокси-сервер требует авторизации. Обновление выполняется без учётных данных.",
            "The proxy requires authentication. The updater does not send credentials."
        ),
        _ => tr!(
            "Не удалось получить обновление Snimzo.",
            "Could not retrieve the Snimzo update."
        ),
    };
    // Never log a Location header, signed query string or remote error body.
    io::Error::other(format!("{message} (HTTP {status})"))
}

type Raw = *mut c_void;

// Windows SDK winhttp.h. WinHTTP handles are not kernel handles.
const AUTOMATIC_PROXY: u32 = 4;
const FLAG_SECURE: u32 = 0x0080_0000;
const FLAG_ESCAPE_DISABLE: u32 = 0x40;
const FLAG_BYPASS_PROXY_CACHE: u32 = 0x100;
const OPTION_CONNECT_RETRIES: u32 = 4;
const OPTION_RECEIVE_RESPONSE_TIMEOUT: u32 = 7;
const OPTION_DISABLE_FEATURE: u32 = 63;
const OPTION_AUTOLOGON_POLICY: u32 = 77;
const OPTION_SECURE_PROTOCOLS: u32 = 84;
const OPTION_REDIRECT_POLICY: u32 = 88;
const OPTION_DISABLE_SECURE_PROTOCOL_FALLBACK: u32 = 144;
const REDIRECT_NEVER: u32 = 0;
const AUTOLOGON_HIGH: u32 = 2;
const DISABLE_COOKIES: u32 = 1;
const DISABLE_REDIRECTS: u32 = 2;
const DISABLE_AUTHENTICATION: u32 = 4;
const TLS_1_2: u32 = 0x800;
const TLS_1_3: u32 = 0x2000;
const QUERY_CONTENT_LENGTH: u32 = 5;
const QUERY_STATUS_CODE: u32 = 19;
const QUERY_CONTENT_ENCODING: u32 = 29;
const QUERY_LOCATION: u32 = 33;
const QUERY_NUMBER: u32 = 0x2000_0000;
const ERROR_INVALID_PARAMETER: i32 = 87;
const ERROR_WINHTTP_TIMEOUT: i32 = 12002;
const ERROR_WINHTTP_INVALID_OPTION: i32 = 12009;
const ERROR_WINHTTP_HEADER_NOT_FOUND: i32 = 12150;

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> Raw;
    fn WinHttpCloseHandle(handle: Raw) -> i32;
    fn WinHttpSetTimeouts(session: Raw, resolve: i32, connect: i32, send: i32, receive: i32)
        -> i32;
    fn WinHttpSetOption(handle: Raw, option: u32, value: Raw, bytes: u32) -> i32;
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
        count: u32,
        body: Raw,
        body_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: Raw, reserved: Raw) -> i32;
    fn WinHttpQueryHeaders(
        request: Raw,
        field: u32,
        name: *const u16,
        buffer: Raw,
        bytes: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(request: Raw, buffer: Raw, size: u32, received: *mut u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn last_code() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default()
}

fn network_error(code: i32) -> io::Error {
    let message = match code {
        ERROR_WINHTTP_TIMEOUT => tr!(
            "Истекло время ожидания ответа сервера обновлений.",
            "The update server timed out."
        ),
        12157 | 12175 | 12188 => tr!(
            "Не удалось установить защищённое соединение с сервером обновлений.",
            "Could not establish a secure connection to the update server."
        ),
        _ => tr!(
            "Не удалось связаться с сервером обновлений. Проверьте подключение к интернету.",
            "Could not reach the update server. Check your internet connection."
        ),
    };
    let kind = if code == ERROR_WINHTTP_TIMEOUT {
        io::ErrorKind::TimedOut
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, format!("{message} (WinHTTP {code})"))
}

fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(network_error(last_code()))
    } else {
        Ok(())
    }
}

// Configure TLS before the first connection. Windows 10 builds without the
// no-fallback option or the TLS 1.3 flag get exactly one allowed version.
// Never retry a failed handshake or change certificate validity checks.
fn configure_tls(mut set: impl FnMut(u32, u32) -> Result<(), i32>) -> Result<(), i32> {
    match set(OPTION_DISABLE_SECURE_PROTOCOL_FALLBACK, 1) {
        Ok(()) => match set(OPTION_SECURE_PROTOCOLS, TLS_1_2 | TLS_1_3) {
            Err(ERROR_INVALID_PARAMETER) => set(OPTION_SECURE_PROTOCOLS, TLS_1_2),
            result => result,
        },
        Err(ERROR_WINHTTP_INVALID_OPTION) => set(OPTION_SECURE_PROTOCOLS, TLS_1_2),
        Err(code) => Err(code),
    }
}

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
            .ok_or_else(|| network_error(last_code()))
    }

    fn raw(&self) -> Raw {
        self.0.as_ptr()
    }

    fn option(&self, key: u32, mut value: u32) -> Result<(), i32> {
        let ok = unsafe {
            WinHttpSetOption(
                self.raw(),
                key,
                std::ptr::from_mut(&mut value).cast(),
                size_of::<u32>() as u32,
            )
        };
        if ok == 0 {
            Err(last_code())
        } else {
            Ok(())
        }
    }

    fn session() -> io::Result<Self> {
        let agent = wide("Snimzo-Updater");
        let session =
            Self::take(unsafe { WinHttpOpen(agent.as_ptr(), AUTOMATIC_PROXY, null(), null(), 0) })?;
        check(unsafe { WinHttpSetTimeouts(session.raw(), 10_000, 15_000, 15_000, 20_000) })?;
        session
            .option(OPTION_RECEIVE_RESPONSE_TIMEOUT, 20_000)
            .map_err(network_error)?;
        session
            .option(OPTION_CONNECT_RETRIES, 2)
            .map_err(network_error)?;
        session
            .option(OPTION_REDIRECT_POLICY, REDIRECT_NEVER)
            .map_err(network_error)?;

        configure_tls(|key, value| session.option(key, value)).map_err(network_error)?;
        Ok(session)
    }

    fn get(&self, object: &str, accept: &str) -> io::Result<Self> {
        let path = wide(object);
        let verb = wide("GET");
        let mime = wide(accept);
        let accept = [mime.as_ptr(), null()];
        let request = Self::take(unsafe {
            WinHttpOpenRequest(
                self.raw(),
                verb.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                accept.as_ptr(),
                FLAG_SECURE | FLAG_ESCAPE_DISABLE | FLAG_BYPASS_PROXY_CACHE,
            )
        })?;
        request
            .option(OPTION_AUTOLOGON_POLICY, AUTOLOGON_HIGH)
            .map_err(network_error)?;
        request
            .option(
                OPTION_DISABLE_FEATURE,
                DISABLE_COOKIES | DISABLE_AUTHENTICATION | DISABLE_REDIRECTS,
            )
            .map_err(network_error)?;
        let headers = wide("Accept-Encoding: identity\r\n");
        check(unsafe {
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
        check(unsafe { WinHttpReceiveResponse(request.raw(), null_mut()) })?;
        Ok(request)
    }

    fn status(&self) -> io::Result<u32> {
        let mut status = 0u32;
        let mut bytes = size_of::<u32>() as u32;
        check(unsafe {
            WinHttpQueryHeaders(
                self.raw(),
                QUERY_STATUS_CODE | QUERY_NUMBER,
                null(),
                std::ptr::from_mut(&mut status).cast(),
                &mut bytes,
                null_mut(),
            )
        })?;
        if bytes != size_of::<u32>() as u32 || !(100..600).contains(&status) {
            return Err(invalid_response());
        }
        Ok(status)
    }

    fn header(&self, field: u32) -> io::Result<Option<String>> {
        let limit = if field == QUERY_LOCATION {
            MAX_LOCATION
        } else {
            64
        };
        let mut buffer = vec![0u16; limit + 1];
        let mut index = 0;
        let mut result = None;
        loop {
            let mut bytes = (buffer.len() * 2) as u32;
            let ok = unsafe {
                WinHttpQueryHeaders(
                    self.raw(),
                    field,
                    null(),
                    buffer.as_mut_ptr().cast(),
                    &mut bytes,
                    &mut index,
                )
            };
            if ok == 0 {
                return match last_code() {
                    ERROR_WINHTTP_HEADER_NOT_FOUND => Ok(result),
                    code => Err(network_error(code)),
                };
            }
            // Header lengths exclude the terminating UTF-16 NUL. Reject
            // ambiguous duplicate Location, Content-Length and encoding.
            if result.is_some() || bytes & 1 != 0 || bytes as usize > limit * 2 {
                return Err(invalid_response());
            }
            result = Some(
                String::from_utf16(&buffer[..bytes as usize / 2])
                    .map_err(|_| invalid_response())?,
            );
        }
    }
}

struct Body<'a> {
    request: &'a Handle,
    deadline: Instant,
}

impl Read for Body<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(network_error(ERROR_WINHTTP_TIMEOUT));
        }
        let mut received = 0;
        check(unsafe {
            WinHttpReadData(
                self.request.raw(),
                data.as_mut_ptr().cast(),
                data.len().min(u32::MAX as usize) as u32,
                &mut received,
            )
        })?;
        Ok(received as usize)
    }
}

fn fetch(resource: Request) -> io::Result<Vec<u8>> {
    let deadline = resource.deadline();
    let session = Handle::session()?;
    let (mut host, path) = resource.endpoint();
    let mut object = path.to_owned();
    // Drop each request before its connection, and both before the session.
    // Redirects create fresh GETs with no Referer or inherited headers.
    for hop in 0..=MAX_REDIRECTS {
        if Instant::now() >= deadline {
            return Err(network_error(ERROR_WINHTTP_TIMEOUT));
        }
        let host_name = wide(host);
        let connection =
            Handle::take(unsafe { WinHttpConnect(session.raw(), host_name.as_ptr(), 443, 0) })?;
        let request = connection.get(&object, resource.accept())?;
        match request.status()? {
            200 => {
                if request
                    .header(QUERY_CONTENT_ENCODING)?
                    .is_some_and(|s| !s.eq_ignore_ascii_case("identity"))
                {
                    return Err(invalid_response());
                }
                let length = request.header(QUERY_CONTENT_LENGTH)?;
                return resource.read_body(
                    length.as_deref(),
                    Body {
                        request: &request,
                        deadline,
                    },
                );
            }
            301 | 302 | 303 | 307 | 308 => {
                let location = request
                    .header(QUERY_LOCATION)?
                    .ok_or_else(invalid_redirect)?;
                object = resource.redirect(&location, hop)?.to_owned();
                host = ASSETS;
            }
            code => return Err(status_error(code)),
        }
    }
    Err(invalid_redirect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "Snimzo-Setup-0.3.3-x64.exe";

    fn setup(size: u64) -> Request {
        Request::installer("v0.3.3", FILE, size).unwrap()
    }

    #[test]
    fn constructs_both_requests_locally() {
        assert_eq!(
            Request::Latest.endpoint(),
            ("api.github.com", "/repos/nisaev/snimzo/releases/latest")
        );
        assert_eq!(Request::Latest.accept(), "application/vnd.github+json");
        let request = setup(128 * 1024 * 1024);
        assert_eq!(
            request.endpoint(),
            (
                "github.com",
                "/nisaev/snimzo/releases/download/v0.3.3/Snimzo-Setup-0.3.3-x64.exe"
            )
        );
        assert_eq!(request.accept(), "application/octet-stream");
    }

    #[test]
    fn only_a_matching_stable_x64_asset_is_allowed() {
        for tag in [
            "",
            "v",
            "1.2.3",
            "v1.2",
            "v1.2.3.4",
            "v1..3",
            "v01.2.3",
            "v1.02.3",
            "v1.2.03",
            "v1.-2.3",
            "v+1.2.3",
            "v1.2.3-beta",
            "v1.2.3+build",
            "v18446744073709551616.0.1",
            "v1.2.3/../4",
            "v1.2.3?x",
            "v1.2.3%00",
            "v1.2.3\0",
            "v١.2.3",
        ] {
            let name = format!("Snimzo-Setup-{}-x64.exe", tag.trim_start_matches('v'));
            assert!(Request::installer(tag, &name, 1).is_err(), "{tag:?}");
        }
        for name in [
            "",
            "Snimzo-Setup-0.3.4-x64.exe",
            "snimzo-Setup-0.3.3-x64.exe",
            "Snimzo-Setup-0.3.3-arm64.exe",
            "../Snimzo-Setup-0.3.3-x64.exe",
            "Snimzo-Setup-0.3.3-x64.exe?x",
            "Snimzo-Setup-0.3.3-x64.exe ",
        ] {
            assert!(Request::installer("v0.3.3", name, 1).is_err());
        }
        for size in [0, MAX_INSTALLER as u64 + 1, u64::MAX] {
            assert!(Request::installer("v0.3.3", FILE, size).is_err());
        }
    }

    #[test]
    fn preserves_signed_asset_query_byte_for_byte_only_for_installer() {
        let object = "/github-production-release-asset/42/ab-cd?sig=a%2Bb%2Fc%3D&file=x+y%3B&x=v==";
        let url = format!("https://release-assets.githubusercontent.com{object}");
        assert_eq!(setup(1).redirect(&url, 0).unwrap(), object);
        assert!(setup(1).redirect(&url, MAX_REDIRECTS).is_err());
        let error = Request::Latest.redirect(&url, 0).unwrap_err();
        assert!(!error.to_string().contains("sig="));
    }

    #[test]
    fn rejects_downgrades_other_hosts_and_ambiguous_locations() {
        let request = setup(1);
        for url in [
            "http://release-assets.githubusercontent.com/file",
            "//release-assets.githubusercontent.com/file",
            "/path",
            "https://github.com/nisaev/snimzo",
            "https://evil.example@release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com@evil.example/file",
            "https://release-assets.githubusercontent.com.evil.example/file",
            "https://release-assets.githubusercontent.com:443/file",
            "https://release-assets.githubusercontent.com\\evil.example/file",
        ] {
            assert!(request.redirect(url, 0).is_err(), "{url:?}");
        }
        for object in [
            "",
            "/",
            "//other",
            "/../file",
            "/a/./b",
            "/a%2fb",
            "/file#fragment",
            "/file?a=%",
            "/file?a=%gg",
            "/file?a=%0d",
            "/file?a=%00",
            "/file?\0",
            "/file?\r\nHost: x",
            "/file?x#fragment",
            "/file?x\\y",
            "/file?я",
        ] {
            let url = format!("https://{ASSETS}{object}");
            assert!(request.redirect(&url, 0).is_err(), "{object:?}");
        }
        let huge = format!("https://{ASSETS}/asset?sig={}", "a".repeat(MAX_LOCATION));
        assert!(request.redirect(&huge, 0).is_err());
    }

    #[test]
    fn checks_length_headers_before_allocating_or_reading() {
        struct NoRead;
        impl Read for NoRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("an invalid length must fail before reading")
            }
        }
        for length in [
            "",
            "0",
            "3",
            "5",
            "-4",
            "+4",
            "4,",
            "4,4",
            " 4",
            "4 ",
            "4\0",
            "18446744073709551616",
        ] {
            assert!(setup(4).read_body(Some(length), NoRead).is_err());
        }
        assert!(Request::Latest.read_body(Some("1048577"), NoRead).is_err());
        assert!(Request::Latest.read_body(Some("0"), NoRead).is_err());
    }

    #[test]
    fn chunked_metadata_is_bounded_even_without_content_length() {
        assert!(Request::Latest.read_body(None, io::empty()).is_err());
        assert!(Request::Latest.read_body(Some("3"), &b"{}"[..]).is_err());
        let full = io::repeat(7).take(MAX_JSON as u64);
        assert_eq!(
            Request::Latest.read_body(None, full).unwrap().len(),
            MAX_JSON
        );
        let mut too_large = io::repeat(7).take(MAX_JSON as u64 + 10);
        assert!(Request::Latest.read_body(None, &mut too_large).is_err());
        assert_eq!(too_large.limit(), 9);
    }

    #[test]
    fn installer_requires_an_exact_body_even_with_a_matching_length_header() {
        for header in [None, Some("4")] {
            assert!(setup(4).read_body(header, &b"abc"[..]).is_err());
            assert_eq!(setup(4).read_body(header, &b"abcd"[..]).unwrap(), b"abcd");
            assert!(setup(4).read_body(header, &b"abcde"[..]).is_err());
        }
    }

    #[test]
    fn handles_fragmentation_and_propagates_read_errors() {
        struct Fragmented<'a>(&'a [u8]);
        impl Read for Fragmented<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let length = buf.len().min(997);
                self.0.read(&mut buf[..length])
            }
        }
        let contents: Vec<_> = (0..=255u8).cycle().take(65_537).collect();
        let actual = setup(65_537)
            .read_body(None, Fragmented(&contents))
            .unwrap();
        assert_eq!(actual, contents);

        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }
        let err = setup(4)
            .read_body(None, (&b"ab"[..]).chain(Broken))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(
            network_error(ERROR_WINHTTP_TIMEOUT).kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn tls_never_allows_legacy_versions_or_retries_negotiation_errors() {
        let prevent_fallback = (OPTION_DISABLE_SECURE_PROTOCOL_FALLBACK, 1);
        let both = (OPTION_SECURE_PROTOCOLS, TLS_1_2 | TLS_1_3);
        let only12 = (OPTION_SECURE_PROTOCOLS, TLS_1_2);
        for (error_at, code, expected, success) in [
            (0, 0, vec![prevent_fallback, both], true),
            (
                1,
                ERROR_WINHTTP_INVALID_OPTION,
                vec![prevent_fallback, only12],
                true,
            ),
            (
                2,
                ERROR_INVALID_PARAMETER,
                vec![prevent_fallback, both, only12],
                true,
            ),
            (1, 12175, vec![prevent_fallback], false),
            (2, 12175, vec![prevent_fallback, both], false),
        ] {
            let mut options = Vec::new();
            let result = configure_tls(|key, value| {
                options.push((key, value));
                if options.len() == error_at {
                    Err(code)
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_ok(), success);
            assert_eq!(options, expected);
        }
    }
}
