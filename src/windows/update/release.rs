//! Parse only the latest GitHub release. The release tag determines the
//! installer basename and URL. Remote file names never become arbitrary paths.

use std::{collections::BTreeMap, io};

const MAX_INSTALLER: u64 = 128 * 1024 * 1024;
const MAX_METADATA: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Release {
    pub tag: String,
    pub name: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid release metadata.")
}

fn version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut fields = [0; 3];
    for field in &mut fields {
        let part = parts.next()?;
        if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *field = part.parse().ok()?;
    }
    parts.next().is_none().then_some(fields)
}

fn digest(text: &str) -> io::Result<[u8; 32]> {
    let hex = text.strip_prefix("sha256:").ok_or_else(invalid)?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
    }
    Ok(bytes)
}

pub(super) fn newer(json: &[u8], current: &str) -> io::Result<Option<Release>> {
    let current = version(current).ok_or(io::ErrorKind::InvalidInput)?;
    let root = Json::parse(json)?;
    match (root.get("draft")?, root.get("prerelease")?) {
        (Json::Bool(false), Json::Bool(false)) => {}
        (Json::Bool(_), Json::Bool(_)) => return Ok(None),
        _ => return Err(invalid()),
    }
    let tag = root.text("tag_name")?;
    let Some(number) = tag.strip_prefix('v') else {
        return Ok(None);
    };
    if version(number).is_none_or(|v| v <= current) {
        return Ok(None);
    }

    let Json::Array(assets) = root.get("assets")? else {
        return Err(invalid());
    };
    let name = format!("Snimzo-Setup-{number}-x64.exe");
    let url = format!("https://github.com/nisaev/snimzo/releases/download/{tag}/{name}");
    let mut selected = None;
    for asset in assets {
        let actual = asset.text("name")?;
        if actual != name {
            // Portable executables, source archives and other platforms are
            // allowed alongside the installer. A mismatched x64 setup is not.
            let lower = actual.to_ascii_lowercase();
            if actual.is_empty()
                || (lower.starts_with("snimzo-setup-") && lower.ends_with("-x64.exe"))
            {
                return Err(invalid());
            }
            continue;
        }
        if selected.is_some()
            || asset.text("state")? != "uploaded"
            || asset.text("browser_download_url")? != url
        {
            return Err(invalid());
        }
        let Json::Unsigned(size @ 1..=MAX_INSTALLER) = *asset.get("size")? else {
            return Err(invalid());
        };
        selected = Some(Release {
            tag: tag.to_owned(),
            name: name.clone(),
            size,
            sha256: digest(asset.text("digest")?)?,
        });
    }
    Ok(selected)
}

// Decode the complete JSON document, including unknown fields. Limits on
// nesting and node count bound stack and heap use independently of wire size.
enum Json {
    Object(BTreeMap<String, Json>),
    Array(Vec<Json>),
    Text(String),
    Bool(bool),
    Unsigned(u64),
    Other, // null, negative, fractional or out-of-range numbers
}

impl Json {
    fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_METADATA {
            return Err(invalid());
        }
        let mut reader = Reader {
            rest: std::str::from_utf8(bytes).map_err(|_| invalid())?,
            remaining: 65_536,
        };
        let value = reader.value(32)?;
        if !reader.rest.is_empty() {
            return Err(invalid());
        }
        Ok(value)
    }

    fn get(&self, key: &str) -> io::Result<&Self> {
        match self {
            Self::Object(map) => map.get(key).ok_or_else(invalid),
            _ => Err(invalid()),
        }
    }

    fn text(&self, key: &str) -> io::Result<&str> {
        match self.get(key)? {
            Self::Text(value) => Ok(value),
            _ => Err(invalid()),
        }
    }
}

struct Reader<'a> {
    rest: &'a str,
    remaining: usize,
}

impl Reader<'_> {
    fn take(&mut self, token: &str) -> bool {
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> io::Result<()> {
        self.take(token).then_some(()).ok_or_else(invalid)
    }

    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    fn value(&mut self, depth: u8) -> io::Result<Json> {
        if depth == 0 || self.remaining == 0 {
            return Err(invalid());
        }
        self.remaining -= 1;
        self.space();
        let value = if self.take("{") {
            let mut fields = BTreeMap::new();
            self.space();
            if !self.take("}") {
                loop {
                    self.space();
                    let key = self.string()?;
                    self.space();
                    self.expect(":")?;
                    let value = self.value(depth - 1)?;
                    // Compare decoded keys, including escaped spellings.
                    if fields.insert(key, value).is_some() {
                        return Err(invalid());
                    }
                    if self.take("}") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
            Json::Object(fields)
        } else if self.take("[") {
            let mut items = Vec::new();
            self.space();
            if !self.take("]") {
                loop {
                    items.push(self.value(depth - 1)?);
                    if self.take("]") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
            Json::Array(items)
        } else if self.rest.starts_with('"') {
            Json::Text(self.string()?)
        } else if self.take("true") {
            Json::Bool(true)
        } else if self.take("false") {
            Json::Bool(false)
        } else if self.take("null") {
            Json::Other
        } else {
            self.number()?
        };
        self.space();
        Ok(value)
    }

    fn digits(&mut self) -> io::Result<()> {
        let before = self.rest.len();
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        (before != self.rest.len())
            .then_some(())
            .ok_or_else(invalid)
    }

    fn number(&mut self) -> io::Result<Json> {
        let start = self.rest;
        self.take("-");
        if !self.take("0") {
            self.digits()?;
        }
        if self.take(".") {
            self.digits()?;
        }
        if self.take("e") || self.take("E") {
            if !self.take("+") {
                self.take("-");
            }
            self.digits()?;
        }
        let token = &start[..start.len() - self.rest.len()];
        Ok(token.parse().map(Json::Unsigned).unwrap_or(Json::Other))
    }

    fn next(&mut self) -> io::Result<char> {
        let mut chars = self.rest.chars();
        let c = chars.next().ok_or_else(invalid)?;
        self.rest = chars.as_str();
        Ok(c)
    }

    fn hex4(&mut self) -> io::Result<u32> {
        let mut value = 0;
        for _ in 0..4 {
            value = value * 16 + self.next()?.to_digit(16).ok_or_else(invalid)?;
        }
        Ok(value)
    }

    fn unicode(&mut self) -> io::Result<char> {
        let mut code = self.hex4()?;
        if (0xd800..=0xdbff).contains(&code) {
            self.expect("\\u")?;
            let low = self.hex4()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(invalid());
            }
            code = 0x10000 + (code - 0xd800) * 1024 + (low - 0xdc00);
        }
        char::from_u32(code).ok_or_else(invalid)
    }

    fn string(&mut self) -> io::Result<String> {
        self.expect("\"")?;
        let mut text = String::new();
        loop {
            let ch = match self.next()? {
                '"' => return Ok(text),
                '\\' => match self.next()? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => self.unicode()?,
                    _ => return Err(invalid()),
                },
                c if c >= ' ' => c,
                _ => return Err(invalid()),
            };
            text.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSET: &str = r#"{
        "browser_download_url":"https://github.com/nisaev/snimzo/releases/download/v1.10.2/Snimzo-Setup-1.10.2-x64.exe",
        "name":"Snimzo-Setup-1.10.2-x64.exe",
        "state":"uploaded","size":123,
        "digest":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    }"#;

    fn release(assets: &str) -> String {
        format!(r#"{{"assets":[{assets}],"draft":false,"tag_name":"v1.10.2","prerelease":false}}"#)
    }

    fn reject(json: &str) {
        let err = newer(json.as_bytes(), "1.9.9").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn exact_asset_uses_decoded_keys_and_own_fields() {
        let asset = ASSET
            .replace("https://", r"https:\/\/")
            .replace("name", r"na\u006de");
        let body = format!(
            r#"
            {{"name":"snimzo.exe","size":7,"digest":null}},
            {asset},
            {{"name":"Snimzo-1.10.2-macOS-universal.zip"}}"#
        );
        let doc = release(&body).replace(
            r#""draft":false"#,
            r#""draft":false,"body":"\"name\":\uD83C\uDF10\nПривет","author":{"size":-2.5e+4,"assets":[]}"#,
        );
        let hit = newer(doc.as_bytes(), "1.9.9").unwrap().unwrap();
        assert_eq!(hit.tag, "v1.10.2");
        assert_eq!(hit.name, "Snimzo-Setup-1.10.2-x64.exe");
        assert_eq!(hit.size, 123);
        assert_eq!(
            hit.sha256.as_slice(),
            [1, 35, 69, 103, 137, 171, 205, 239].repeat(4)
        );
    }

    #[test]
    fn only_a_newer_stable_version_is_eligible() {
        let doc = release(ASSET);
        for current in ["1.10.2", "1.10.10", "1.11.0", "2.0.0"] {
            assert_eq!(newer(doc.as_bytes(), current).unwrap(), None);
        }
        for tag in [
            "1.11.0",
            "v2.0",
            "v2.0.0.0",
            "v01.10.2",
            "v2.0.0-rc.1",
            "v2.0.0+build",
            "v+2.0.0",
            "v2..0",
            "v2.0.0 ",
            "v18446744073709551616.0.0",
        ] {
            let other = doc.replace("v1.10.2", tag);
            assert_eq!(newer(other.as_bytes(), "1.9.9").unwrap(), None, "{tag}");
        }
        for key in ["draft", "prerelease"] {
            let hidden = doc.replace(&format!(r#""{key}":false"#), &format!(r#""{key}":true"#));
            assert_eq!(newer(hidden.as_bytes(), "1.9.9").unwrap(), None);
        }
        assert!(newer(doc.as_bytes(), "v1.9.9").is_err());
    }

    #[test]
    fn no_windows_installer_is_not_an_error() {
        for assets in [
            "",
            r#"{"name":"snimzo.exe"},{"name":"Snimzo-arm64.zip"}"#,
            r#"{"name":"Snimzo-Setup-1.10.2-x64.exe.sha256"}"#,
        ] {
            assert_eq!(newer(release(assets).as_bytes(), "1.0.0").unwrap(), None);
        }
        let hidden = release("").replace("[]", &format!(r#"[],"author":{{"assets":[{ASSET}]}}"#));
        assert_eq!(newer(hidden.as_bytes(), "1.0.0").unwrap(), None);
    }

    #[test]
    fn rejects_unverifiable_duplicate_or_mixed_assets() {
        reject(&release(&format!("{ASSET},{ASSET}")));
        for (from, to) in [
            ("uploaded", "open"),
            ("github.com/", "github.com.example/"),
            ("https://", "http://"),
            ("/nisaev/", "/other/"),
            ("/v1.10.2/", "/v1.10.1/"),
            ("Setup-1.10.2", "Setup-1.10.1"),
            ("sha256:", "sha512:"),
            ("sha256:0", "sha256:+"),
            ("sha256:", "sha256:00"),
            ("sha256:01", "sha256:"),
            (r#""digest":"#, r#""digest":null,"note":"#),
            (r#""size":123"#, r#""size":123,"s\u0069ze":123"#),
        ] {
            reject(&release(&ASSET.replace(from, to)));
        }
        let incomplete = ASSET.replace(r#""state":"uploaded","#, "");
        reject(&release(&format!(
            r#"{incomplete},{{"name":"snimzo.exe","state":"uploaded"}}"#
        )));
    }

    #[test]
    fn size_is_a_bounded_unsigned_json_integer() {
        for size in [
            "0",
            "-1",
            "1.0",
            "1e5",
            "null",
            r#""123""#,
            "134217729",
            "18446744073709551616",
        ] {
            reject(&release(&ASSET.replace("123,", &format!("{size},"))));
        }
        for n in [1, MAX_INSTALLER] {
            let doc = release(&ASSET.replace("123,", &format!("{n},")));
            assert_eq!(newer(doc.as_bytes(), "1.0.0").unwrap().unwrap().size, n);
        }
    }

    #[test]
    fn malformed_or_ambiguous_documents_are_rejected() {
        reject(&format!("{}{{}}", release(ASSET)));
        reject(&release(ASSET).replace(r#""draft":false"#, r#""draft":false,"draft":false"#));
        reject(&release(ASSET).replace(r#""draft":false"#, r#""draft":"false""#));
        for value in ["{}", "null", "[1]", "[{}]", r#"[{"name":null}]"#] {
            reject(&release("").replace("[]", value));
        }
        for bad in [
            "01",
            "1.",
            "1e",
            "1e+-1",
            "+0",
            "[true,]",
            r#"{"x":0,}"#,
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800\u0021""#,
            r#""\q""#,
            "\"\t\"",
        ] {
            reject(&release(ASSET).replace(r#""draft":"#, &format!(r#""extra":{bad},"draft":"#)));
        }
        assert!(newer(&[0xff], "1.0.0").is_err());
    }

    #[test]
    fn bounded_document_depth_size_and_node_count() {
        let doc = release(ASSET);
        reject(&format!("{}{doc}", " ".repeat(MAX_METADATA)));
        let deep = format!("{}0{}", "[".repeat(128), "]".repeat(128));
        let wide = format!("[{}0]", "0,".repeat(65_536));
        for value in [deep, wide] {
            reject(&doc.replace(r#""draft":"#, &format!(r#""extra":{value},"draft":"#)));
        }
    }
}
