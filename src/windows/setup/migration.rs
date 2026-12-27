//! Compatibility with the registered 0.2.0 and 0.3.0 predecessor.
//! All legacy names stay here. No registry string becomes a filesystem path.

use super::{files, native::TrayGuard, path_string, registry, Paths, Record, SetupResult, Value};

pub(super) const APP: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Snimok.9c1189c2-5985-45a1-8616-fdf9e23cf1ba";
pub(super) const AUTORUN: &str = "Snimok";
pub(super) const PREFERENCES: &str = r"Software\Snimok";
pub(super) const SCHEMA: &str = "Snimok.9c1189c2-5985-45a1-8616-fdf9e23cf1ba.v1";

pub(super) fn name(current: &'static str) -> &'static str {
    match current {
        super::OWNER => "SnimokOwner",
        super::PRIOR => "SnimokPreviousPrintScreen",
        super::EXE_HASH => "SnimokProgramSha256",
        super::LINK_HASH => "SnimokShortcutSha256",
        super::LINK_PATH => "SnimokShortcutPath",
        super::OWN_DIRECTORY => "SnimokOwnDirectory",
        super::ASSET_HASHES => "SnimokBundledAssetsV1",
        name => name,
    }
}

pub(super) fn lock() -> SetupResult<(TrayGuard, TrayGuard)> {
    let setup = TrayGuard::acquire_named(
        r"Local\Snimok.Setup.9c1189c2-5985-45a1-8616-fdf9e23cf1ba",
        tr!(
            "Дождитесь завершения установки или удаления предыдущей версии.",
            "Wait for the previous version to finish installing or uninstalling."
        ),
    )?;
    let tray = TrayGuard::acquire_named(
        r"Local\Snimok.9c1189c2-5985-45a1-8616-fdf9e23cf1ba",
        tr!("Предыдущая версия ещё работает. Сохраните изменения, завершите запись и выберите «Выход» в меню значка в трее. Затем повторите установку Snimzo.",
            "The previous version is running. Save your changes, finish recording and choose Exit from its tray menu. Then run Snimzo Setup again."),
    )?;
    Ok((setup, tray))
}

pub(super) struct Legacy {
    pub paths: Paths,
    pub record: Record,
}

impl Legacy {
    pub fn paths(current: &Paths, shortcut: &Value) -> SetupResult<Paths> {
        for name in ["Снимок.lnk", "Snimok.lnk"] {
            let candidate = current.start.join(name);
            if shortcut == &Value::string(path_string(&candidate)?) {
                let app = current.programs.join("Snimok");
                return Ok(Paths {
                    programs: current.programs.clone(),
                    start: current.start.clone(),
                    temp: current.temp.clone(),
                    exe: app.join("snimok.exe"),
                    app,
                    shortcut: candidate,
                });
            }
        }
        Err(tr!(
            "Путь ярлыка предыдущей версии не распознан. Изменения отменены.",
            "The previous Start menu shortcut path is not recognized. No changes were made."
        )
        .into())
    }

    pub fn find(current: &Paths) -> SetupResult<Option<Self>> {
        let owner = registry::get(APP, name(super::OWNER))?;
        // A previous migration may have deliberately left unrelated values
        // under this key. Their presence does not indicate an installation.
        if owner.is_none()
            && registry::get(APP, "UninstallString")?.is_none()
            && registry::get(APP, name(super::LINK_PATH))?.is_none()
        {
            return Ok(None);
        }
        let incomplete = || {
            tr!(
                "Не удалось проверить регистрацию предыдущей версии. Изменения отменены.",
                "Could not verify the previous installation. No changes were made."
            )
            .to_owned()
        };
        if owner != Some(Value::string(SCHEMA)) {
            return Err(incomplete());
        }
        let shortcut = registry::get(APP, name(super::LINK_PATH))?.ok_or_else(incomplete)?;
        let paths = Self::paths(current, &shortcut)?;
        files::directory_exists(&paths.app)?;
        // Read the shortcut again as part of the complete snapshot. A change
        // since path selection makes the identity check fail closed.
        let record = Record::read(&paths, APP)?.ok_or_else(incomplete)?;
        Ok(Some(Self { paths, record }))
    }
}
