//! Opt-in per-user installation and a separate video preferences value.
//! The installer can carry a verified FFmpeg payload after the program image.

mod assets;
mod bundle;
mod files;
mod migration;
mod native;
mod record;
pub(in crate::windows) mod registry;
mod retire;
#[cfg(test)]
mod tests;
pub(in crate::windows) mod upgrade;

use assets::Assets;
use files::{Hash, NewDirs, Replacement};
use native::{Startup, TrayGuard};
use record::Record;
use registry::{Journal, Value, APP, KEYBOARD, RUN};
use retire::Retired;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type SetupResult<T> = Result<T, String>;
const PRINT: &str = "PrintScreenKeyForSnippingEnabled";
const AUTORUN: &str = "Snimzo";
const OWNER: &str = "SnimzoOwner";
const SCHEMA: &str = "Snimzo.9c1189c2-5985-45a1-8616-fdf9e23cf1ba.v1";
const PRIOR: &str = "SnimzoPreviousPrintScreen";
const EXE_HASH: &str = "SnimzoProgramSha256";
const LINK_HASH: &str = "SnimzoShortcutSha256";
const LINK_PATH: &str = "SnimzoShortcutPath";
const OWN_DIRECTORY: &str = "SnimzoOwnDirectory";
const ASSET_HASHES: &str = "SnimzoBundledAssetsV1";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Current user's actual LocalAppData, including redirected profiles.
pub(crate) fn local_app_data() -> Result<PathBuf, String> {
    native::local_app_data()
}

// Preferences belong to the user, not to the uninstall registration.
// The video module defines the encoding options and cursor flag in this
// fixed-size record. Never store capture permissions, paths or screen areas.
pub(in crate::windows) const VIDEO_KEY: &str = r"Software\Snimzo";
pub(in crate::windows) const VIDEO_NAME: &str = "VideoDefaultsV1";
#[cfg(test)]
thread_local! {
    static TEST_VIDEO_PROFILE: std::cell::RefCell<Option<Value>> = const { std::cell::RefCell::new(None) };
}

fn video_bytes(value: &Value) -> SetupResult<[u8; 16]> {
    value
        .as_binary::<16>()
        .filter(|bytes| bytes.starts_with(b"SNV1"))
        .ok_or_else(|| {
            tr!(
                "Неизвестный формат настроек видео. Значение оставлено без изменений.",
                "The saved video settings have an unknown format and were left unchanged."
            )
            .into()
        })
}

pub(crate) fn load_video_profile() -> Result<Option<[u8; 16]>, String> {
    #[cfg(not(test))]
    let value = registry::get(VIDEO_KEY, VIDEO_NAME)?;
    #[cfg(test)]
    let value = TEST_VIDEO_PROFILE.with_borrow(Clone::clone);
    value.as_ref().map(video_bytes).transpose()
}

/// Tests use a per-thread in-memory profile. Production writes the video
/// record and the user's other settings in one journal.
#[cfg(test)]
pub(crate) fn save_video_profile(profile: Option<[u8; 16]>) -> Result<(), String> {
    let after = profile.map(|bytes| Value::binary(&bytes));
    if let Some(value) = &after {
        video_bytes(value)?;
    }
    let current = load_video_profile()?;
    if current == profile {
        return Ok(());
    }
    TEST_VIDEO_PROFILE.set(after);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Install,
    Confirmed,
    Update(u32),
    Uninstall,
}

fn action(executable: &OsStr, args: &[OsString]) -> SetupResult<Option<Action>> {
    let setup_name = executable
        .to_string_lossy()
        .to_ascii_lowercase()
        .starts_with("snimzo-setup");
    match args {
        [] if setup_name => Ok(Some(Action::Install)),
        [arg] if arg == "--install" => Ok(Some(Action::Install)),
        [arg] if arg == "--install-confirmed" => Ok(Some(Action::Confirmed)),
        [arg, parent] if setup_name && arg == "--install-update" => parent
            .to_str()
            .and_then(|id| id.parse().ok())
            .filter(|&id| id != 0 && id != std::process::id())
            .map(|pid| Some(Action::Update(pid)))
            .ok_or_else(|| tr!("Неверная команда обновления.", "Invalid update request.").into()),
        [arg] if arg == "--uninstall" => Ok(Some(Action::Uninstall)),
        _ if setup_name
            || args.iter().any(|a| {
                a == "--install"
                    || a == "--install-confirmed"
                    || a == "--install-update"
                    || a == "--uninstall"
            }) =>
        {
            Err(tr!(
                "Укажите только одну команду установки или удаления.",
                "Specify only one install or uninstall command."
            )
            .into())
        }
        _ => Ok(None),
    }
}

// A browser or deployment tool may rename the single-file installer.
// Only the confirmed CLI switch can bypass the installation prompt.
fn launch_action(
    name: &OsStr,
    args: &[OsString],
    has_bundle: impl FnOnce() -> bool,
) -> SetupResult<Option<Action>> {
    let request = action(name, args)?;
    if request.is_none() && args.is_empty() && has_bundle() {
        return Ok(Some(Action::Install));
    }
    Ok(request)
}

/// Called once at startup, before initializing the tray or GPUI.
pub fn handle() -> bool {
    if cfg!(test) {
        return false;
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [arg] if arg == "--after-install") {
        upgrade::clean_after_install();
    }
    let quiet = args.iter().any(|arg| arg == "--install-confirmed");
    let mut resume = false;
    let title = if args.iter().any(|arg| arg == "--uninstall") {
        tr!("Удаление DD>Snimzo", "Uninstall DD>Snimzo")
    } else {
        tr!("Установка DD>Snimzo", "DD>Snimzo Setup")
    };
    let result = (|| {
        let exe = std::env::current_exe().map_err(|e| {
            trf!(
                "Не найден файл программы ({e}).",
                "Could not locate the executable ({e})."
            )
        })?;
        let name = exe.file_name().ok_or(tr!(
            "Не определено имя программы.",
            "Could not determine the executable name."
        ))?;
        let Some(command) = launch_action(name, &args, || bundle::present(&exe).unwrap_or(false))?
        else {
            return Ok(false);
        };
        let actual = exe.canonicalize().map_err(|e| {
            trf!(
                "Не удалось проверить источник ({e}).",
                "Could not verify the source path ({e})."
            )
        })?;
        if !files::allowed(&exe) || !files::allowed(&actual) {
            return Err(tr!(
                "Установка из общей папки запрещена.",
                "Setup cannot run from a shared sandbox folder."
            )
            .into());
        }
        let paths = Paths::load()?;
        let bundled = command != Action::Uninstall && bundle::present(&exe)?;
        match command {
            Action::Update(parent) => {
                native::wait_for_exit(parent)?;
                resume = true;
                if !bundled || !upgrade::owns_installation(&paths)? {
                    return Err(tr!(
                        "Не удалось проверить установку Snimzo.",
                        "Could not verify the Snimzo installation."
                    )
                    .into());
                }
            }
            Action::Confirmed => {}
            _ if !confirm(title, &paths, command, bundled) => return Ok(true),
            _ => {}
        }
        // The installer lock spans the handoff to the new tray. A second
        // installer must not enter the gap between releasing the tray lock
        // and the new process acquiring it.
        let _setup = TrayGuard::serialize_setup()?;
        let guard = TrayGuard::acquire()?;
        let previous = Record::read(&paths, APP)?;
        let note = match command {
            Action::Uninstall => {
                let info = previous.ok_or(tr!(
                    "Установка Snimzo для текущего пользователя не найдена.",
                    "Snimzo is not installed for the current user."
                ))?;
                uninstall(&paths, &exe, guard, info)?
            }
            Action::Install | Action::Confirmed | Action::Update(_) => {
                // Older installers and residents have their own mutex names.
                // Keep both generations excluded until rollback or commit.
                let _legacy_guards = migration::lock()?;
                let legacy = migration::Legacy::find(&paths)?;
                install(&paths, &exe, guard, previous, bundled, legacy)?
            }
        };
        if !quiet && !resume {
            native::dialog(title, &note, 0x40);
        }
        Ok::<bool, String>(true)
    })();

    match result {
        Ok(handled) => handled,
        Err(message) if quiet => {
            // Return after all RAII guards have rolled back. No message boxes
            // in the explicitly pre-confirmed command-line mode.
            let _ = writeln!(std::io::stderr(), "{message}");
            std::process::exit(1)
        }
        Err(message) => {
            if resume {
                // Transactional setup has rolled back and released its guards.
                let _ = upgrade::restart_registered();
            }
            native::dialog(title, &message, 0x10);
            true
        }
    }
}

fn prompt(paths: &Paths, command: Action, bundled: bool) -> String {
    let folder = paths.app.display();
    if command == Action::Uninstall {
        trf!("Удалить Snimzo из папки\n{folder}?\n\n\
              Будут удалены ярлык, запись автозапуска и файлы FFmpeg из комплекта Snimzo. \
              Если вы не меняли настройку Print Screen, будет восстановлено её прежнее значение.\n\n\
              Снимки, видеозаписи и ваш собственный FFmpeg сохранятся.",
             "Remove Snimzo from\n{folder}?\n\n\
              Setup will remove the shortcut, startup entry and any FFmpeg files installed by Snimzo. \
              Your previous Print Screen setting will be restored unless you changed it.\n\n\
              Your screenshots, recordings and separately installed FFmpeg will be kept.")
    } else {
        let version = env!("CARGO_PKG_VERSION");
        let encoder = if bundled {
            tr!("• Установить FFmpeg 9.1 (GPLv3) для записи видео вместе с лицензией и документацией. Проверенный комплект Gyan 9.1 Full в папке Snimzo сохранится.\n",
                "• Install FFmpeg 9.1 (GPLv3) for video recording with its license and documentation. A verified Gyan 9.1 Full package in the Snimzo folder will be kept.\n")
        } else {
            tr!("FFmpeg не входит в эту версию. Для записи видео потребуется проверенная копия FFmpeg 9.1.\n",
                "This build does not include FFmpeg. Recording requires a verified copy of FFmpeg 9.1.\n")
        };
        trf!(
            "Установить Snimzo {version} для текущего пользователя?\n\n\
             Папка установки\n{folder}\nSnimzo © 2026 DD. Лицензия MIT.\n\n\
             • Добавить ярлык в меню «Пуск».\n\
             • Запускать Snimzo в трее при входе в Windows.\n\
             • Отключить открытие системных «Ножниц» по Print Screen.\n\
             {encoder}\n\
             Если установлена предыдущая версия, Snimzo перенесёт настройки и заменит её проверенные файлы. Снимки и видео сохранятся.\n\n\
             Print Screen выделяет область, Ctrl+Print Screen снимает весь экран.\n\
             Для применения настройки Windows может потребоваться повторный вход.",
            "Install Snimzo {version} for the current user?\n\n\
             Installation folder\n{folder}\nSnimzo © 2026 DD. MIT license.\n\n\
             • Add a shortcut to the Start menu.\n\
             • Start Snimzo in the system tray when you sign in.\n\
             • Turn off the Windows Snipping Tool shortcut for Print Screen.\n\
             {encoder}\n\
             If an earlier version is installed, Snimzo will transfer its settings and replace its verified files. Your screenshots and videos will be kept.\n\n\
             Print Screen captures a region. Ctrl+Print Screen captures the whole desktop.\n\
             You may need to sign in again for Windows to apply this change."
        )
    }
}

fn confirm(title: &str, paths: &Paths, command: Action, bundled: bool) -> bool {
    const OK_CANCEL: u32 = 1;
    const INFO: u32 = 0x40;
    const DEFAULT_CANCEL: u32 = 0x100;
    native::dialog(
        title,
        &prompt(paths, command, bundled),
        OK_CANCEL | INFO | DEFAULT_CANCEL,
    )
}

struct Paths {
    programs: PathBuf,
    app: PathBuf,
    exe: PathBuf,
    start: PathBuf,
    shortcut: PathBuf,
    temp: PathBuf,
}

impl Paths {
    fn load() -> SetupResult<Self> {
        let local = local_app_data()?;
        let start = native::start_programs()?;
        if !files::directory_exists(&local)? || !files::directory_exists(&start)? {
            return Err(tr!(
                "Не найдены папки профиля Windows.",
                "Windows profile folders were not found."
            )
            .into());
        }
        let result = Self::new(&local, start);
        // Check before looking at anything below Programs or Snimzo.
        files::directory_exists(&result.programs)?;
        files::directory_exists(&result.app)?;
        Ok(result)
    }

    fn new(local: &Path, start: PathBuf) -> Self {
        let programs = local.join("Programs");
        let app = programs.join("Snimzo");
        Self {
            exe: app.join("snimzo.exe"),
            shortcut: start.join("Snimzo.lnk"),
            temp: local.join("Temp"),
            programs,
            app,
            start,
        }
    }

    fn command(&self) -> SetupResult<String> {
        let path = path_string(&self.exe)?;
        let command = format!("\"{path}\"");
        if command.encode_utf16().count() > 260 {
            return Err(tr!(
                "Путь к программе слишком длинный для автозапуска Windows.",
                "The program path is too long for Windows startup."
            )
            .into());
        }
        Ok(command)
    }
}

fn path_string(path: &Path) -> SetupResult<&str> {
    path.to_str()
        .filter(|s| !s.contains(['"', '\0']))
        .ok_or_else(|| {
            tr!(
                "Windows вернула путь, который невозможно безопасно записать в реестр.",
                "The path returned by Windows cannot be safely stored in the registry."
            )
            .to_owned()
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Original {
    Missing,
    Dword(u32),
}

impl Original {
    fn read(value: Option<&Value>) -> SetupResult<Self> {
        match value {
            None => Ok(Self::Missing),
            Some(value) => value.as_dword().map(Self::Dword).ok_or_else(|| {
                tr!(
                    "Неожиданный формат настройки Print Screen. Изменения отменены.",
                    "The Print Screen setting has an unexpected format. No changes were made."
                )
                .into()
            }),
        }
    }

    fn encode(self) -> Value {
        match self {
            Self::Missing => Value::binary(&[0]),
            Self::Dword(n) => Value::binary(&n.to_le_bytes()),
        }
    }

    fn decode(value: &Value) -> SetupResult<Self> {
        if value.as_binary::<1>() == Some([0]) {
            return Ok(Self::Missing);
        }
        value
            .as_binary::<4>()
            .map(|bytes| Self::Dword(u32::from_le_bytes(bytes)))
            .ok_or_else(|| {
                tr!(
                    "Повреждена резервная копия настройки Print Screen.",
                    "The saved Print Screen setting is damaged."
                )
                .into()
            })
    }

    fn restore(self, current: Option<Value>) -> Option<Value> {
        if current == Some(Value::dword(0)) {
            match self {
                Self::Missing => None,
                Self::Dword(n) => Some(Value::dword(n)),
            }
        } else {
            current
        }
    }
}

#[derive(Debug)]
struct Registration {
    program: Hash,
    shortcut: Hash,
    original: Original,
    owns_folder: bool,
    assets: Assets,
}

fn identity(paths: &Paths) -> SetupResult<[(&'static str, Value); 4]> {
    Ok([
        (OWNER, Value::string(SCHEMA)),
        ("InstallLocation", Value::string(path_string(&paths.app)?)),
        (
            "UninstallString",
            Value::string(&format!("{} --uninstall", paths.command()?)),
        ),
        (LINK_PATH, Value::string(path_string(&paths.shortcut)?)),
    ])
}

fn metadata(
    paths: &Paths,
    info: &Registration,
    size: u32,
) -> SetupResult<Vec<(&'static str, Value)>> {
    let mut values = identity(paths)?.to_vec();
    values.extend([
        ("DisplayName", Value::string("DD Snimzo")),
        ("Publisher", Value::string("DD")),
        ("DisplayVersion", Value::string(env!("CARGO_PKG_VERSION"))),
        (
            "DisplayIcon",
            Value::string(&format!("{},0", paths.command()?)),
        ),
        ("EstimatedSize", Value::dword(size + info.assets.size_kib())),
        ("NoModify", Value::dword(1)),
        ("NoRepair", Value::dword(1)),
        (EXE_HASH, Value::binary(&info.program)),
        (LINK_HASH, Value::binary(&info.shortcut)),
        (PRIOR, info.original.encode()),
        (OWN_DIRECTORY, Value::dword(u32::from(info.owns_folder))),
        (ASSET_HASHES, info.assets.encode()),
    ]);
    Ok(values)
}

fn autorun(current: &Option<Value>, command: Value, updating: bool) -> SetupResult<Value> {
    if current
        .as_ref()
        .is_some_and(|entry| !updating || entry != &command)
    {
        return Err(tr!(
            "Значение автозапуска «Snimzo» занято другой программой. Оно не изменено.",
            "The “Snimzo” startup entry belongs to another application. It was left unchanged."
        )
        .into());
    }
    Ok(command)
}

fn first_settings(
    prior: Option<&Registration>,
    current: Original,
    exists: bool,
) -> (Original, bool) {
    prior.map_or((current, !exists), |s| {
        // Zero is the value we installed. A later manual change, including
        // deleting the value, becomes the new restore point for uninstall.
        let restore = if current == Original::Dword(0) {
            s.original
        } else {
            current
        };
        (restore, s.owns_folder || !exists)
    })
}

fn install_settings(
    prior: Option<&Registration>,
    legacy: Option<&Registration>,
    current: Original,
    exists: bool,
) -> (Original, bool) {
    // Only the restore point travels across the rename. Ownership of a
    // different folder, executable or shortcut must never cross with it.
    let (mut original, own) = first_settings(prior, current, exists);
    if original == Original::Dword(0) {
        if let Some(old) = legacy {
            original = old.original;
        }
    }
    (original, own)
}

fn resident_command(paths: &Paths) -> Command {
    let mut command = Command::new(&paths.exe);
    command
        .arg("--after-install")
        .current_dir(&paths.app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn install(
    paths: &Paths,
    source: &Path,
    guard: TrayGuard,
    previous: Option<Record>,
    bundled: bool,
    legacy: Option<migration::Legacy>,
) -> SetupResult<String> {
    let prior = previous.as_ref().map(|record| &record.info);
    let present = files::check_contents(&paths.app)?;
    let mut assets = prior
        .map(|info| info.assets)
        .unwrap_or_default()
        .updated(present, bundled)?;
    let old_program = files::digest(&paths.exe)?;
    let old_shortcut = files::digest(&paths.shortcut)?;
    files::check_owner(&paths.exe, old_program, prior.map(|s| s.program))?;
    files::check_owner(&paths.shortcut, old_shortcut, prior.map(|s| s.shortcut))?;

    let run = registry::get(RUN, AUTORUN)?;
    let command = autorun(&run, Value::string(&paths.command()?), prior.is_some())?;
    let print = registry::get(KEYBOARD, PRINT)?;
    let current = Original::read(print.as_ref())?;
    let (original, owns_folder) = install_settings(
        prior,
        legacy.as_ref().map(|old| &old.record.info),
        current,
        files::directory_exists(&paths.app)?,
    );
    let mut dirs = NewDirs::default();
    dirs.ensure(&paths.programs)?;
    dirs.ensure(&paths.app)?;
    let mut program = Replacement::new(&paths.exe, &paths.programs, old_program)?;
    let (binary_hash, size) = program.copy_program(source, bundled)?;
    let added = assets.install(paths, present, &mut program)?;
    let mut link = Replacement::new(&paths.shortcut, &paths.start, old_shortcut)?;
    let link_hash = link.link_to(&paths.exe)?;
    let mut journal = Journal::default();
    let moved_settings = (prior.is_none() || legacy.is_some())
        && super::preferences::stage_migration(
            &mut journal,
            migration::PREFERENCES,
            legacy.is_some(),
        )?;
    let mut retired = legacy
        .as_ref()
        .map(|old| Retired::stage(&old.paths, &old.record, None, &mut journal))
        .transpose()?;
    if !bundled {
        if let Some(old) = &mut retired {
            assets.inherit(paths, present, &mut old.files)?;
        }
    }
    let info = Registration {
        program: binary_hash,
        shortcut: link_hash,
        original,
        owns_folder,
        assets,
    };

    for (name, value) in metadata(paths, &info, size)? {
        let before = previous.as_ref().and_then(|record| record.before(name));
        journal.stage(APP, name, before, Some(value));
    }
    journal.stage(RUN, AUTORUN, run, Some(command));
    journal.stage(KEYBOARD, PRINT, print, Some(Value::dword(0)));
    journal.apply()?;

    // Keep write and delete sharing disabled between final verification and
    // CreateProcess. The only process started is the just-installed program.
    if files::check_contents(&paths.app)? != assets.expected(present) {
        return Err(tr!(
            "Файлы FFmpeg изменились во время установки.",
            "The FFmpeg files changed during setup."
        )
        .into());
    }
    let locked = files::verify_for_launch(&paths.exe, binary_hash)?;
    let mut command = resident_command(paths);
    native::keyboard_changed();
    // The resident uses the very same Local mutex as TrayGuard. Release it
    // before spawn, while retaining the installer-only lock in handle().
    drop(guard);
    let startup = match command.spawn() {
        Ok(mut child) => native::wait_for_tray(&mut child),
        Err(e) => Startup::Stopped(trf!(
            "Не удалось запустить Snimzo ({e}).",
            "Could not start Snimzo ({e})."
        )),
    };
    drop(locked);

    let warning = match startup {
        Startup::Ready => None,
        Startup::Unconfirmed(message) => Some(message),
        Startup::Stopped(message) => match TrayGuard::acquire() {
            Ok(_rollback_guard) => {
                // Revert the registry before broadcasting its restored state.
                // Keep the tray locked until the files have also rolled back.
                drop(journal);
                native::keyboard_changed();
                drop(retired);
                drop(link);
                drop(added);
                drop(program);
                drop(dirs);
                return Err(message);
            }
            // Another instance won the race. Do not remove its mapped EXE
            // or leave a partially rolled-back registration behind.
            Err(reason) => Some(format!("{message} {reason}")),
        },
    };
    journal.commit();
    dirs.commit();
    if moved_settings {
        registry::remove_empty_key(migration::PREFERENCES);
    }
    let mut result = match &warning {
        Some(message) => trf!(
            "Файлы Snimzo установлены, но запуск в трее не подтверждён. {message}\n\n\
             Проверьте область уведомлений. Если значка нет, запустите Snimzo из меню «Пуск».",
            "Snimzo was installed, but setup could not confirm startup. {message}\n\n\
             Check the notification area. If the icon is missing, open Snimzo from the Start menu."
        ),
        None => String::from(tr!(
            "Snimzo установлен. Приложение запущено в области уведомлений.\n\n\
             Print Screen — область\nCtrl+Print Screen — весь экран",
            "Snimzo is installed and running in the system tray.\n\n\
             Print Screen — region\nCtrl+Print Screen — entire desktop"
        )),
    };
    for replacement in added.into_iter().chain([link, program]) {
        if let Some(remaining) = replacement.commit() {
            append_note(&mut result, &remaining);
        }
    }
    if let Some(old) = retired {
        old.commit(migration::APP, &mut result);
    }
    // In particular, --install-confirmed must not report a successful exit
    // if we could not confirm the launch. A live process is never killed.
    if warning.is_some() {
        Err(result)
    } else {
        Ok(result)
    }
}

fn append_note(message: &mut String, remaining: &Path) {
    message.push_str(&trf!(
        "\n\nWindows удерживает файл. После закрытия этого окна его можно удалить вручную.\n{}",
        "\n\nWindows is still using this file. You can delete it manually after closing this window.\n{}",
        remaining.display()
    ));
}

// Never remove a foreign file. If an installed image was replaced by a
// different program, still remove our own Run value pointing at that path.
fn removable(path: &Path, actual: Option<Hash>, expected: Hash, note: &mut String) -> Option<Hash> {
    if actual.is_some() && actual != Some(expected) {
        note.push_str(&trf!(
            "\n\nИзменённый файл оставлен на месте.\n{}",
            "\n\nThis modified file was left in place.\n{}",
            path.display()
        ));
        None
    } else {
        actual
    }
}

fn uninstall(
    paths: &Paths,
    caller: &Path,
    _guard: TrayGuard,
    record: Record,
) -> SetupResult<String> {
    let mut journal = Journal::default();
    let print = registry::get(KEYBOARD, PRINT)?;
    journal.stage(
        KEYBOARD,
        PRINT,
        print.clone(),
        record.info.original.restore(print),
    );
    let retired = Retired::stage(paths, &record, Some(caller), &mut journal)?;
    journal.apply()?;
    journal.commit();
    native::keyboard_changed();
    let mut result = String::from(tr!(
        "Snimzo удалён. Снимки и видеозаписи сохранены.",
        "Snimzo was removed. Your screenshots and recordings were kept."
    ));
    retired.commit(APP, &mut result);
    Ok(result)
}
