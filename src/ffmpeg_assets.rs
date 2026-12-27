//! Compile-time pins shared by the Windows recorder and the standalone
//! packer. No environment variable, installer payload or sidecar can
//! supply hashes. Update the three ASSETS records together after review.

pub(crate) type Asset = (&'static str, u64, [u8; 32]);

// Snimzo FFmpeg 9.1 for Windows x64, verified on Linux and Windows.
#[rustfmt::skip]
pub(crate) const ASSETS: [Asset; 3] = [
    pin("ffmpeg.exe", 34_803_712, b"1c60815b2c1329a89d7634bbe074a11b25b6c7335b4866ac74d6eb4910f01969"),
    pin("LICENSE", 333_687, b"3c4915ec521a8b57a575cf47dee24aecab2b3cd182e58d81e7e1e18502793b6f"),
    pin("README.txt", 3_443, b"c59c38892a787eeba134285beff97827c016040d5da11a0b831ef36a156118ca"),
];

// The optional integration-test probe never enters a release or installer.
#[cfg(test)]
#[allow(dead_code)]
#[rustfmt::skip]
pub(crate) const FFPROBE: Asset =
    pin("ffprobe.exe", 34_587_648, b"3bada6de38a59dd7eeb09a47958c41808a401e205f2b4388ad22f908aa2f9274");

// The existing Gyan 9.1 Full package is still valid for migration and use.
#[rustfmt::skip]
pub(crate) const GYAN_ASSETS: [Asset; 3] = [
    pin("ffmpeg.exe", 231_078_400, b"3ab4a9c404504ebff6662d6a48661db952f88ee7fb7d5949a711cad7a763b2cf"),
    pin("LICENSE",         35_147, b"8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903"),
    pin("README.txt",      48_006, b"25b75c3ab76c07ddabc1d2312543b1d1795b1f745b349db4c18e58a77e448ec8"),
];

#[cfg(test)]
#[allow(dead_code)]
#[rustfmt::skip]
pub(crate) const GYAN_FFPROBE: Asset =
    pin("ffprobe.exe", 230_862_848, b"ff181a5b52664aae7a9f673c3a718440706b33511e8a3e38064ff4f21f1a7bed");

const fn nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => panic!("Expected 64 hexadecimal digits in a SHA-256 pin"),
    }
}

const fn pin(name: &'static str, bytes: u64, hex: &[u8; 64]) -> Asset {
    assert!(bytes > 0 && bytes <= 256 * 1024 * 1024);
    let mut digest = [0; 32];
    let mut i = 0;
    while i < digest.len() {
        digest[i] = (nibble(hex[i * 2]) << 4) | nibble(hex[i * 2 + 1]);
        i += 1;
    }
    (name, bytes, digest)
}

// Never accept a partially updated package. A digest beginning with zero
// bytes is valid, only an entirely zero digest is the disabled sentinel.
pub(crate) const PINNED: bool = {
    let mut ready = true;
    let mut file = 0;
    while file < ASSETS.len() {
        let mut i = 0;
        let mut active = false;
        while i < 32 {
            active |= ASSETS[file].2[i] != 0;
            i += 1;
        }
        ready &= active;
        file += 1;
    }
    ready
};
