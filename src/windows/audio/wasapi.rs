//! Windows SDK mmdeviceapi.h, audioclient.h, mmreg.h. Only interface slots
//! up to the last method used are declared. All COM calls stay on the
//! owning worker thread; the endpoint notification callback only sets atomics.

use super::{check_running, convert::Format, Stereo};
use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};

mod endpoints;
mod notify;
pub use endpoints::{default_microphone, microphones};

type Raw = *mut c_void;
type Hr = i32;
type Slot = *const c_void;
const CLSCTX_INPROC_SERVER: u32 = 1;
const ROLE_CONSOLE: i32 = 0;
const LOOPBACK: u32 = 0x0002_0000;
const DISCONTINUITY: u32 = 1;
const SILENT: u32 = 2;
const TIMESTAMP_ERROR: u32 = 4;

use crate::windows::{CoCreateInstance, Guid};

const fn guid(id: u128) -> Guid {
    Guid(
        (id >> 96) as u32,
        (id >> 80) as u16,
        (id >> 64) as u16,
        (id as u64).to_be_bytes(),
    )
}

const DEVICE_ENUMERATOR: Guid = guid(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const IID_ENUMERATOR: Guid = guid(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_CLIENT: Guid = guid(0x1cb9ad4c_dbfa_4c32_b178_c2f568a703b2);
const IID_CAPTURE: Guid = guid(0xc8adbd64_e71e_48a0_a4de_185c395cd317);
const PCM: Guid = guid(0x00000001_0000_0010_8000_00aa00389b71);
const FLOAT: Guid = guid(0x00000003_0000_0010_8000_00aa00389b71);

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> Hr;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: Raw);
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}

pub(super) fn qpc_100ns() -> Result<u64, String> {
    let (mut counter, mut frequency) = (0, 0);
    unsafe {
        if QueryPerformanceFrequency(&mut frequency) == 0
            || frequency <= 0
            || QueryPerformanceCounter(&mut counter) == 0
            || counter < 0
        {
            return Err(tr!(
                "Не удалось синхронизировать часы звуковых устройств.",
                "Could not synchronize the audio device clocks."
            )
            .into());
        }
    }
    Ok((i128::from(counter) * 10_000_000 / i128::from(frequency)) as u64)
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Endpoint {
    System = 0,
    Mic = 1,
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Mic(Option<&'a str>),
    System,
}

impl Source<'_> {
    fn kind(self) -> Endpoint {
        match self {
            Self::Mic(_) => Endpoint::Mic,
            Self::System => Endpoint::System,
        }
    }

    fn follows_default(self) -> bool {
        !matches!(self, Self::Mic(Some(_)))
    }
}

impl Endpoint {
    fn label(self) -> &'static str {
        match self {
            Self::System => tr!("Системный звук", "System audio"),
            Self::Mic => tr!("Микрофон", "Microphone"),
        }
    }

    fn check(self, hr: Hr, action: &str) -> Result<(), String> {
        if hr >= 0 {
            Ok(())
        } else {
            Err(self.error(hr, action))
        }
    }

    fn error(self, hr: Hr, action: &str) -> String {
        let detail = match hr as u32 {
            0x8007_0490 => tr!("устройство не найдено. Проверьте параметры звука Windows.", "Device not found. Check Windows sound settings."),
            0x8007_0005 if self == Self::Mic => tr!("доступ запрещён. Разрешите классическим приложениям использовать микрофон в параметрах конфиденциальности Windows.", "Access denied. Allow desktop apps to use the microphone in Windows privacy settings."),
            0x8007_0005 => tr!("Windows запретила доступ к устройству.", "Windows denied access to the device."),
            0x8889_0004 | 0x8889_0026 => tr!("устройство отключено или изменилось. Проверьте параметры звука и начните запись заново.", "The device was disconnected or changed. Check sound settings and restart the recording."),
            0x8889_000a => tr!("устройство занято. Закройте приложение, которое использует его в монопольном режиме.", "Device busy. Close the app using it in exclusive mode."),
            0x8889_0010 => tr!("служба Windows Audio не запущена.", "The Windows Audio service is not running."),
            0x8889_0008 => tr!("устройство не поддерживает выбранный формат.", "The device does not support the selected format."),
            _ => action,
        };
        format!("{} — {detail} (0x{hr:08X})", self.label())
    }
}

#[repr(C)]
struct Table<T> {
    query: Slot,
    add_ref: Slot,
    release: unsafe extern "system" fn(Raw) -> u32,
    methods: T,
}

#[repr(C)]
struct Devices {
    enumerate: unsafe extern "system" fn(Raw, i32, u32, *mut Raw) -> Hr,
    default: unsafe extern "system" fn(Raw, i32, i32, *mut Raw) -> Hr,
    get_device: Slot,
    register: unsafe extern "system" fn(Raw, *mut notify::Observer) -> Hr,
    unregister: unsafe extern "system" fn(Raw, *mut notify::Observer) -> Hr,
}

#[repr(C)]
struct Device {
    activate: unsafe extern "system" fn(Raw, *const Guid, u32, Raw, *mut Raw) -> Hr,
    properties: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
    id: unsafe extern "system" fn(Raw, *mut *mut u16) -> Hr,
}

#[repr(C)]
struct Client {
    initialize: unsafe extern "system" fn(Raw, i32, u32, i64, i64, *const Wave, *const Guid) -> Hr,
    buffer_size: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    latency: Slot,
    padding: Slot,
    supported: Slot,
    mix_format: unsafe extern "system" fn(Raw, *mut *mut Wave) -> Hr,
    period: Slot,
    start: unsafe extern "system" fn(Raw) -> Hr,
    stop: unsafe extern "system" fn(Raw) -> Hr,
    reset: Slot,
    set_event: Slot,
    service: unsafe extern "system" fn(Raw, *const Guid, *mut Raw) -> Hr,
}

#[repr(C)]
struct Capture {
    buffer:
        unsafe extern "system" fn(Raw, *mut *mut u8, *mut u32, *mut u32, *mut u64, *mut u64) -> Hr,
    release_buffer: unsafe extern "system" fn(Raw, u32) -> Hr,
}

// Each successful COM out parameter transfers exactly one reference.
// NonNull also keeps the interface !Send and !Sync.
struct Com<T>(NonNull<*const Table<T>>);

impl<T> Com<T> {
    /// The caller must request the interface matching T.
    unsafe fn acquire(call: impl FnOnce(*mut Raw) -> Hr) -> Result<Self, Hr> {
        let mut object = null_mut();
        let hr = call(&mut object);
        if hr < 0 {
            return Err(hr);
        }
        NonNull::new(object.cast())
            .map(Self)
            .ok_or(0x8000_4003u32 as i32)
    }
    fn raw(&self) -> Raw {
        self.0.as_ptr().cast()
    }
    fn methods(&self) -> &T {
        unsafe { &(**self.0.as_ptr()).methods }
    }
}

impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        unsafe {
            ((**self.0.as_ptr()).release)(self.raw());
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C, packed)]
struct Wave {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    align: u16,
    bits: u16,
    extra: u16,
}

#[derive(Clone, Copy)]
#[repr(C, packed)]
struct Extended {
    wave: Wave,
    valid: u16,
    mask: u32,
    subtype: Guid,
}

const _: [(); 18] = [(); size_of::<Wave>()];
const _: [(); 40] = [(); size_of::<Extended>()];
const _: [(); 15 * size_of::<Slot>()] = [(); size_of::<Table<Client>>()];
const _: [(); 8 * size_of::<Slot>()] = [(); size_of::<Table<Devices>>()];
const _: [(); 6 * size_of::<Slot>()] = [(); size_of::<Table<Device>>()];
const _: [(); 5 * size_of::<Slot>()] = [(); size_of::<Table<Capture>>()];

struct NativeFormat(NonNull<Wave>);

impl Drop for NativeFormat {
    fn drop(&mut self) {
        unsafe {
            CoTaskMemFree(self.0.as_ptr().cast());
        }
    }
}

impl NativeFormat {
    fn decode(&self) -> Result<Format, String> {
        // GetMixFormat returns a CoTaskMemAlloc buffer of 18 + cbSize bytes.
        // PCM with fewer valid bits is left-aligned in the sample container.
        let f = unsafe { self.0.as_ptr().read_unaligned() };
        let (subtype, mask) = match f.tag {
            1 => (PCM, 0),
            3 => (FLOAT, 0),
            0xfffe if f.extra >= 22 => {
                let ext = unsafe { self.0.cast::<Extended>().as_ptr().read_unaligned() };
                (ext.subtype, ext.mask)
            }
            _ => {
                return Err(tr!(
                    "Неизвестный формат звука Windows.",
                    "Unknown Windows audio format."
                )
                .into())
            }
        };
        if subtype != FLOAT && subtype != PCM {
            return Err(tr!(
                "Устройство не выдаёт несжатый звук PCM.",
                "The device does not provide uncompressed PCM audio."
            )
            .into());
        }
        Format::new(f.rate, f.channels, mask, f.bits, subtype == FLOAT, f.align)
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct Enumerator {
    devices: Com<Devices>,
    _apartment: Apartment,
}

impl Enumerator {
    fn open() -> Result<Self, String> {
        unsafe {
            // Dedicated MTA worker. S_FALSE must also be balanced.
            let hr = CoInitializeEx(null(), 0);
            if hr < 0 {
                return Err(trf!(
                    "Не удалось инициализировать COM для записи звука (0x{hr:08X}).",
                    "Could not initialize COM for audio capture (0x{hr:08X})."
                ));
            }
            let apartment = Apartment;
            let devices = Com::<Devices>::acquire(|out| {
                CoCreateInstance(
                    &DEVICE_ENUMERATOR,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ENUMERATOR,
                    out,
                )
            })
            .map_err(|hr| {
                trf!(
                    "Не удалось получить устройства звука Windows (0x{hr:08X}).",
                    "Could not access Windows audio devices (0x{hr:08X})."
                )
            })?;
            Ok(Self {
                devices,
                _apartment: apartment,
            })
        }
    }
}

pub(super) struct Session {
    enumerator: Enumerator,
    observer: *mut notify::Observer,
}

impl Session {
    pub fn open(microphone_id: Option<&str>) -> Result<Self, String> {
        let enumerator = Enumerator::open()?;
        let observer = notify::register(&enumerator.devices, microphone_id)?;
        Ok(Self {
            enumerator,
            observer,
        })
    }

    pub fn check(&self, stream: &Stream) -> Result<(), String> {
        if unsafe { (*self.observer).changed(stream.kind) } {
            if !stream.follows_default {
                return Err(endpoints::unavailable().into());
            }
            Err(trf!(
                "{} — сменилось устройство по умолчанию. Начните запись заново.",
                "{} — the default device changed. Restart the recording.",
                stream.kind.label()
            ))
        } else {
            Ok(())
        }
    }

    pub fn stream(&self, source: Source<'_>, stop: &AtomicBool) -> Result<Stream, String> {
        let kind = source.kind();
        check_running(stop)?;
        let device = self.enumerator.resolve(source, stop)?;
        unsafe {
            check_running(stop)?;
            let client = Com::<Client>::acquire(|out| {
                (device.methods().activate)(
                    device.raw(),
                    &IID_CLIENT,
                    CLSCTX_INPROC_SERVER,
                    null_mut(),
                    out,
                )
            })
            .map_err(|hr| {
                kind.error(
                    hr,
                    tr!(
                        "не удалось открыть устройство.",
                        "Could not open the device."
                    ),
                )
            })?;
            check_running(stop)?;
            let api = client.methods();
            let mut raw = null_mut();
            kind.check(
                (api.mix_format)(client.raw(), &mut raw),
                tr!(
                    "не удалось запросить формат звука.",
                    "Could not determine the audio format."
                ),
            )?;
            let native = NativeFormat(NonNull::new(raw).ok_or(tr!(
                "Windows не вернула формат звука.",
                "Windows did not return an audio format."
            ))?);
            let format = native
                .decode()
                .map_err(|e| format!("{} — {e}", kind.label()))?;
            let flags = if kind == Endpoint::System {
                LOOPBACK
            } else {
                0
            };
            // Shared mode, 250 ms capacity, engine's own period and format.
            check_running(stop)?;
            kind.check(
                (api.initialize)(client.raw(), 0, flags, 2_500_000, 0, raw, null()),
                tr!(
                    "не удалось настроить захват звука.",
                    "Could not configure audio capture."
                ),
            )?;
            check_running(stop)?;
            let mut max_frames = 0;
            kind.check(
                (api.buffer_size)(client.raw(), &mut max_frames),
                tr!(
                    "не удалось определить размер аудиобуфера.",
                    "Could not determine the audio buffer size."
                ),
            )?;
            if max_frames == 0 || max_frames > 2 * format.rate {
                return Err(tr!(
                    "Windows вернула недопустимый размер звукового буфера.",
                    "Windows reported an invalid audio buffer size."
                )
                .into());
            }
            check_running(stop)?;
            let capture =
                Com::<Capture>::acquire(|out| (api.service)(client.raw(), &IID_CAPTURE, out))
                    .map_err(|hr| {
                        kind.error(
                            hr,
                            tr!(
                                "не удалось подключить службу захвата.",
                                "Could not connect to the capture service."
                            ),
                        )
                    })?;
            Ok(Stream {
                capture,
                client,
                format,
                kind,
                follows_default: source.follows_default(),
                max_frames,
                samples: Vec::with_capacity(max_frames as usize),
                started: false,
            })
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            notify::unregister(&self.enumerator.devices, self.observer);
        }
    }
}

pub(super) struct Packet<'a> {
    pub frames: &'a [Stereo],
    pub position: u64,
    pub qpc: Option<u64>,
    pub discontinuous: bool,
}

pub(super) struct Stream {
    // Release the service before its IAudioClient.
    capture: Com<Capture>,
    client: Com<Client>,
    format: Format,
    kind: Endpoint,
    follows_default: bool,
    max_frames: u32,
    samples: Vec<Stereo>,
    started: bool,
}

impl Stream {
    pub fn rate(&self) -> u32 {
        self.format.rate
    }

    pub fn start(&mut self, stop: &AtomicBool) -> Result<(), String> {
        check_running(stop)?;
        let hr = unsafe { (self.client.methods().start)(self.client.raw()) };
        self.kind.check(
            hr,
            tr!(
                "не удалось начать запись.",
                "Could not start audio capture."
            ),
        )?;
        self.started = true;
        Ok(())
    }

    pub fn drain(
        &mut self,
        stop: &AtomicBool,
        mut receive: impl FnMut(Packet<'_>),
    ) -> Result<(), String> {
        // All packets available on entry fit into one endpoint buffer.
        // A slow CPU must not chase newly arriving packets indefinitely.
        let mut budget = self.max_frames as usize;
        while budget > 0 {
            let Some(packet) = self.next(stop)? else {
                break;
            };
            budget = budget.saturating_sub(packet.frames.len());
            receive(packet);
        }
        Ok(())
    }

    fn next(&mut self, stop: &AtomicBool) -> Result<Option<Packet<'_>>, String> {
        let api = self.capture.methods();
        let raw = self.capture.raw();
        let (mut data, mut count, mut flags) = (null_mut(), 0, 0);
        let (mut position, mut timestamp) = (0, 0);
        unsafe {
            if stop.load(Ordering::Acquire) {
                return Ok(None);
            }
            let hr = (api.buffer)(
                raw,
                &mut data,
                &mut count,
                &mut flags,
                &mut position,
                &mut timestamp,
            );
            self.kind
                .check(hr, tr!("ошибка чтения звука.", "Could not read audio."))?;
            // AUDCLNT_S_BUFFER_EMPTY has no pending ReleaseBuffer call.
            if count == 0 {
                return Ok(None);
            }
            let silent = flags & SILENT != 0;
            let invalid = count > self.max_frames || (!silent && data.is_null());
            if !invalid {
                if silent {
                    self.samples.clear();
                    self.samples.resize(count as usize, [0.0; 2]);
                } else {
                    let bytes =
                        std::slice::from_raw_parts(data, count as usize * self.format.stride);
                    self.format.decode(bytes, &mut self.samples);
                }
            }
            // No WASAPI slice escapes this pair. Release before resampling.
            self.kind.check(
                (api.release_buffer)(raw, count),
                tr!(
                    "не удалось освободить аудиобуфер.",
                    "Could not release the audio buffer."
                ),
            )?;
            if invalid {
                return Err(trf!(
                    "{} — повреждён пакет звука.",
                    "{} — corrupted audio packet.",
                    self.kind.label()
                ));
            }
        }
        Ok(Some(Packet {
            frames: &self.samples,
            position,
            qpc: (flags & TIMESTAMP_ERROR == 0).then_some(timestamp),
            discontinuous: flags & DISCONTINUITY != 0,
        }))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.started {
            unsafe {
                (self.client.methods().stop)(self.client.raw());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidation_and_privacy_errors_name_the_affected_endpoint() {
        let mic = Endpoint::Mic.error(0x8007_0005u32 as i32, "ошибка");
        assert!(mic.contains("Микрофон") && mic.contains("конфиденциальности"));
        let device = Endpoint::System.error(0x8889_0004u32 as i32, "ошибка");
        assert!(device.contains("Системный звук") && device.contains("отключено"));
        assert!(Endpoint::System.check(0x0889_0001, "ошибка").is_ok());
    }

    #[test]
    fn extensible_header_is_interpreted_in_sdk_byte_order() {
        use std::mem::ManuallyDrop;
        // The mock points to stack memory, so skip the CoTaskMemFree owner.
        let mut bytes = [
            0xfe, 0xff, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xdc, 5, 0, 8, 0, 32, 0, 22, 0, 32, 0, 3, 0, 0,
            0, 3, 0, 0, 0, 0, 0, 16, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71u8,
        ];
        let ptr = NonNull::from(&mut bytes).cast::<Wave>();
        let mock = ManuallyDrop::new(NativeFormat(ptr));
        let format = mock.decode().unwrap();
        assert_eq!(format.rate, 48_000);
        let mut stereo = vec![];
        format.decode(
            [0.75f32, -0.5].map(f32::to_le_bytes).as_flattened(),
            &mut stereo,
        );
        assert_eq!(stereo, [[0.75, -0.5]]);
    }
}
