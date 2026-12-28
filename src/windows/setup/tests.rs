//! No filesystem, registry, child process, shell or settings access.

use super::*;
use std::collections::BTreeMap;
use std::os::windows::process::ExitStatusExt;

fn paths() -> Paths {
    Paths::new(
        Path::new(r"D:\Профили\Иван Петров\AppData\Local"),
        PathBuf::from(r"D:\Профили\Иван Петров\Меню Пуск\Программы"),
    )
}

fn previous(original: Original) -> Registration {
    Registration {
        program: [3; 32],
        shortcut: [4; 32],
        original,
        owns_folder: false,
        assets: Assets::default(),
    }
}

fn package_files(manifest: &[(&str, u64, Hash); 3], slots: u8) -> Assets {
    Assets::from_hashes(std::array::from_fn(|i| {
        (slots & (1 << i) != 0).then_some(manifest[i].2)
    }))
    .unwrap()
}

#[test]
fn video_profile_roundtrips_and_reset_is_idempotent() {
    TEST_VIDEO_PROFILE.set(None);
    assert_eq!(load_video_profile().unwrap(), None);
    let mut profile = [0; 16];
    profile[..4].copy_from_slice(b"SNV1");
    for last in [1, 2] {
        profile[15] = last;
        save_video_profile(Some(profile)).unwrap();
        assert_eq!(load_video_profile().unwrap(), Some(profile));
        assert_eq!(
            TEST_VIDEO_PROFILE.with_borrow(Clone::clone),
            Some(Value::binary(&profile))
        );
    }
    assert!(save_video_profile(Some([0; 16])).is_err());
    assert_eq!(load_video_profile().unwrap(), Some(profile));
    for _ in 0..2 {
        save_video_profile(None).unwrap();
        assert_eq!(load_video_profile().unwrap(), None);
    }
}

#[test]
fn video_profile_never_overwrites_or_clears_an_unrecognized_value() {
    let valid = *b"SNV1abcdefghijkl";
    for foreign in [
        Value::string("SNV1abc"),
        Value::dword(1),
        Value::binary(&valid[..15]),
        Value::binary(b"SNV1abcdefghijklm"),
        Value::binary(b"SNV2abcdefghijkl"),
    ] {
        TEST_VIDEO_PROFILE.set(Some(foreign.clone()));
        assert!(load_video_profile().is_err());
        assert!(save_video_profile(Some(valid)).is_err());
        assert!(save_video_profile(None).is_err());
        assert_eq!(TEST_VIDEO_PROFILE.take(), Some(foreign));
    }
}

#[test]
fn ordinary_invocations_do_not_install() {
    for name in ["snimzo.exe", "app.exe", "old-snimzo-setup.exe"] {
        assert_eq!(action(OsStr::new(name), &[]).unwrap(), None);
        assert_eq!(
            action(OsStr::new(name), &["--session".into()]).unwrap(),
            None
        );
    }
    let setup = OsStr::new("SnImZo-SeTuP-0.3.0-x64.exe");
    assert_eq!(action(setup, &[]).unwrap(), Some(Action::Install));
    assert_eq!(
        action(setup, &["--uninstall".into()]).unwrap(),
        Some(Action::Uninstall)
    );
    assert!(action(setup, &["--invalid".into()]).is_err());
}

#[test]
fn renamed_bundle_confirms_installation_and_normal_app_does_not() {
    let name = OsStr::new("renamed.exe");
    assert_eq!(
        launch_action(name, &[], || true).unwrap(),
        Some(Action::Install)
    );
    assert_eq!(launch_action(name, &[], || false).unwrap(), None);
    for arg in ["--session", "--after-install", "--version", "--unexpected"] {
        let skipped = || panic!("ordinary flags must not open the executable");
        assert_eq!(launch_action(name, &[arg.into()], skipped).unwrap(), None);
    }
}

#[test]
fn quiet_install_requires_the_exact_explicit_option() {
    let name = OsStr::new("snimzo.exe");
    assert_eq!(
        action(name, &["--install".into()]).unwrap(),
        Some(Action::Install)
    );
    assert_eq!(
        action(name, &["--install-confirmed".into()]).unwrap(),
        Some(Action::Confirmed)
    );
    assert_eq!(
        action(name, &["--install-confirmed=no".into()]).unwrap(),
        None
    );
    for extra in ["--uninstall", "--install", "--session", "other.exe"] {
        assert!(action(name, &["--install-confirmed".into(), extra.into()]).is_err());
    }
}

#[test]
fn updater_requires_a_setup_executable_and_a_single_valid_parent_pid() {
    let setup = OsStr::new("Snimzo-Setup-test.exe");
    let args = ["--install-update".into(), "1".into()];
    assert_eq!(action(setup, &args).unwrap(), Some(Action::Update(1)));
    assert!(action(OsStr::new("snimzo.exe"), &args).is_err());
    for pid in ["0", "-1", "bad", "4294967296"] {
        assert!(action(setup, &["--install-update".into(), pid.into()]).is_err());
    }
    assert!(action(setup, &args[..1]).is_err());
    assert!(action(
        setup,
        &["--install-update".into(), "1".into(), "--uninstall".into()]
    )
    .is_err());
}

#[test]
fn installed_resident_starts_without_reentering_setup() {
    let paths = paths();
    let command = resident_command(&paths);
    assert_eq!(command.get_program(), paths.exe.as_os_str());
    assert_eq!(command.get_current_dir(), Some(paths.app.as_path()));
    let args: Vec<OsString> = command.get_args().map(OsStr::to_owned).collect();
    assert_eq!(args, [OsString::from("--after-install")]);
    assert_eq!(action(OsStr::new("snimzo.exe"), &args).unwrap(), None);
}

#[test]
fn only_a_live_responsive_child_confirms_startup() {
    use native::startup_state;
    use std::process::ExitStatus;
    assert_eq!(startup_state(Ok(None), false, false), None);
    assert_eq!(startup_state(Ok(None), true, false), Some(Startup::Ready));
    assert_eq!(startup_state(Ok(None), true, true), Some(Startup::Ready));
    assert!(matches!(
        startup_state(Ok(None), false, true),
        Some(Startup::Unconfirmed(_))
    ));
    assert!(matches!(
        startup_state(
            Err(std::io::ErrorKind::PermissionDenied.into()),
            false,
            false
        ),
        Some(Startup::Unconfirmed(_))
    ));
    // Even a zero exit code (or a window destroyed during the check) cannot
    // confirm a resident. Only this state permits a guarded file rollback.
    for code in [0, 1, 0xc000_0135] {
        for responded in [false, true] {
            assert!(matches!(
                startup_state(Ok(Some(ExitStatus::from_raw(code))), responded, false),
                Some(Startup::Stopped(_))
            ));
        }
    }
}

#[test]
fn updates_leave_only_a_verified_portable_encoder_next_to_the_program() {
    assert!(files::allowed_neighbor(
        OsStr::new("snimzo.exe"),
        || unreachable!()
    ));
    for name in ["ffmpeg.exe", "FFMPEG.EXE"] {
        assert!(files::allowed_neighbor(OsStr::new(name), || true));
        assert!(!files::allowed_neighbor(OsStr::new(name), || false));
    }
    for name in [
        "ffmpeg.exe.bak",
        "ffprobe.exe",
        "ffmpeg.dll",
        "snimzo.exe.config",
    ] {
        assert!(!files::allowed_neighbor(
            OsStr::new(name),
            || unreachable!()
        ));
    }
}

#[test]
fn installed_commands_point_to_the_quoted_profile_binary() {
    let paths = paths();
    let quoted = r#""D:\Профили\Иван Петров\AppData\Local\Programs\Snimzo\snimzo.exe""#;
    assert_eq!(paths.command().unwrap(), quoted);
    assert_eq!(paths.shortcut, paths.start.join("Snimzo.lnk"));
    let meta: BTreeMap<_, _> = metadata(&paths, &previous(Original::Missing), 421)
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(
        meta["UninstallString"],
        Value::string(&format!("{quoted} --uninstall"))
    );
    assert_eq!(meta["DisplayIcon"], Value::string(&format!("{quoted},0")));
    assert_eq!(meta["EstimatedSize"].as_dword(), Some(421));
    assert_eq!(meta[EXE_HASH].as_binary::<32>(), Some([3; 32]));
    assert_eq!(meta[LINK_HASH].as_binary::<32>(), Some([4; 32]));
    assert_eq!(
        meta["DisplayVersion"],
        Value::string(env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn rejects_ambiguous_commands_and_shared_roots() {
    assert!(files::allowed(&paths().exe));
    for path in [
        r"D:\Work\0_sbx_folder\output\snimzo.exe",
        r"C:\Profiles\..\Windows\exe",
        r"relative\snimzo.exe",
    ] {
        assert!(!files::allowed(Path::new(path)));
    }
    assert!(path_string(Path::new("D:\\a\"b.exe")).is_err());
    assert!(path_string(Path::new("D:\\a\0b.exe")).is_err());
    let mut long = paths();
    long.exe = PathBuf::from(format!("D:\\{}.exe", "я".repeat(280)));
    assert!(long.command().is_err());
}

#[test]
fn print_screen_absence_is_distinct_from_zero_and_manual_changes_survive() {
    for value in [None, Some(0u32), Some(1), Some(17)] {
        let current = value.map(Value::dword);
        let backup = Original::read(current.as_ref()).unwrap();
        let decoded = Original::decode(&backup.encode()).unwrap();
        assert_eq!(backup, decoded);
        assert_eq!(decoded.restore(Some(Value::dword(0))), current);
        assert_eq!(decoded.restore(None), None);
        assert_eq!(
            decoded.restore(Some(Value::dword(1))),
            Some(Value::dword(1))
        );
        assert_eq!(
            decoded.restore(Some(Value::string("new"))),
            Some(Value::string("new"))
        );
    }
    assert!(Original::read(Some(&Value::string("1"))).is_err());
    assert!(Original::decode(&Value::binary(&[7])).is_err());
    assert!(Original::decode(&Value::dword(0)).is_err());
}

#[test]
fn update_uses_first_install_backup_and_respects_existing_directories() {
    for original in [
        Original::Missing,
        Original::Dword(0),
        Original::Dword(1),
        Original::Dword(17),
    ] {
        let old = previous(original);
        assert_eq!(
            first_settings(Some(&old), Original::Dword(0), true),
            (original, false)
        );
        assert_eq!(first_settings(None, original, true), (original, false));
        assert_eq!(first_settings(None, original, false), (original, true));
    }
}

#[test]
fn update_remembers_manual_print_screen_changes_across_later_updates() {
    for original in [Original::Missing, Original::Dword(0), Original::Dword(1)] {
        for manual in [None, Some(1), Some(17)] {
            let current = manual.map(Value::dword);
            let setting = Original::read(current.as_ref()).unwrap();
            let old = previous(original);
            let (backup, _) = first_settings(Some(&old), setting, true);
            assert_eq!(backup, setting);
            let stored = previous(Original::decode(&backup.encode()).unwrap());
            let (next, _) = first_settings(Some(&stored), Original::Dword(0), true);
            assert_eq!(next.restore(Some(Value::dword(0))), current);
        }
    }
}

#[test]
fn foreign_autostart_and_files_are_never_claimed() {
    let app = paths();
    let value = Value::string(&app.command().unwrap());
    assert!(autorun(&None, value.clone(), false).is_ok());
    assert!(autorun(&Some(value.clone()), value.clone(), false).is_err());
    assert!(autorun(&Some(value.clone()), value.clone(), true).is_ok());
    assert!(autorun(&Some(Value::string("other.exe")), value, true).is_err());
    for target in [&app.exe, &app.shortcut] {
        let own = Some([5; 32]);
        assert!(files::check_owner(target, None, None).is_ok());
        assert!(files::check_owner(target, None, own).is_ok());
        assert!(files::check_owner(target, own, own).is_ok());
        assert!(files::check_owner(target, own, None).is_err());
        assert!(files::check_owner(target, Some([6; 32]), own).is_err());
    }
}

#[test]
fn uninstall_keeps_modified_files_and_reports_the_path() {
    let app = paths();
    let mut note = String::new();
    for path in [&app.exe, &app.shortcut] {
        let expected = [3; 32];
        assert_eq!(removable(path, None, expected, &mut note), None);
        assert_eq!(
            removable(path, Some(expected), expected, &mut note),
            Some(expected)
        );
        assert!(note.is_empty());
        assert_eq!(removable(path, Some([4; 32]), expected, &mut note), None);
        assert!(note.contains(path.to_str().unwrap()));
        note.clear();
    }
}

#[test]
fn the_current_name_is_language_independent_and_a_foreign_link_is_preserved() {
    use crate::i18n::{self, Language};
    let ru = paths();
    i18n::set(Language::English);
    let en = paths();
    i18n::set(Language::Russian);
    assert_eq!(ru.shortcut, ru.start.join("Snimzo.lnk"));
    assert_eq!(en.shortcut, ru.shortcut);
    assert_eq!(identity(&en).unwrap(), identity(&ru).unwrap());
    assert!(files::check_owner(&en.shortcut, Some([4; 32]), None).is_err());
    let fields = metadata(&en, &previous(Original::Missing), 0)
        .unwrap()
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    assert_eq!(fields["DisplayName"], Value::string("DD Snimzo"));
    assert_eq!(fields["Publisher"], Value::string("DD"));
    let record = Record::decode(&en, APP, fields.clone()).unwrap();
    let mut journal = Journal::default();
    record
        .stage_fields(
            &en,
            Some(Value::string(&en.command().unwrap())),
            &mut journal,
        )
        .unwrap();
    assert!(journal.removes(RUN, "Snimzo"));
    assert!(!journal.removes(RUN, migration::AUTORUN));
    for name in fields.keys() {
        assert!(journal.removes(APP, name));
        assert!(!journal.removes(migration::APP, name));
    }
}

#[test]
fn both_legacy_shortcut_names_are_scoped_to_the_current_users_start_menu() {
    let current = paths();
    for filename in ["Снимок.lnk", "Snimok.lnk"] {
        let path = current.start.join(filename);
        let old = migration::Legacy::paths(&current, &Value::string(path_string(&path).unwrap()))
            .unwrap();
        assert_eq!(old.shortcut, path);
        assert_eq!(old.app, current.programs.join("Snimok"));
        assert_eq!(old.exe, old.app.join("snimok.exe"));
        assert_ne!(old.exe, current.exe);
        assert_ne!(old.shortcut, current.shortcut);
    }
    for bad in [
        Value::string(r"C:\Other\Snimok.lnk"),
        Value::string(path_string(&current.start.join("unrelated.lnk")).unwrap()),
        Value::string(path_string(&current.shortcut).unwrap()),
        Value::string(path_string(&current.start.join(r"..\Programs\Snimok.lnk")).unwrap()),
        Value::binary(b"Snimok.lnk"),
    ] {
        assert!(migration::Legacy::paths(&current, &bad).is_err());
    }
}

#[test]
fn legacy_removal_uses_only_registered_values_and_an_exact_run_command() {
    let current = paths();
    for (version, file) in [("0.2.0", "Снимок.lnk"), ("0.3.0", "Snimok.lnk")] {
        let link = Value::string(path_string(&current.start.join(file)).unwrap());
        let old = migration::Legacy::paths(&current, &link).unwrap();
        let mut info = previous(Original::Dword(1));
        info.owns_folder = true;
        info.assets = package_files(&bundle::GYAN_ASSETS, 7);
        let mut fields: BTreeMap<_, _> = metadata(&old, &info, 17).unwrap().into_iter().collect();
        fields.insert(OWNER, Value::string(migration::SCHEMA));
        fields.insert("DisplayVersion", Value::string(version));
        fields.insert("DisplayName", Value::string("Снимок"));
        fields.insert("Foreign", Value::dword(1));
        if version == "0.2.0" {
            assert!(Record::decode(&old, migration::APP, fields.clone()).is_err());
            fields.remove(ASSET_HASHES);
        } else if bundle::PINNED {
            let mut forged = fields.clone();
            forged.insert(ASSET_HASHES, package_files(&bundle::ASSETS, 7).encode());
            assert!(Record::decode(&old, migration::APP, forged).is_err());
        }
        let record = Record::decode(&old, migration::APP, fields.clone()).unwrap();
        assert_eq!(record.info.original, Original::Dword(1));
        assert!(record.info.owns_folder);
        assert_eq!(record.info.assets == Assets::default(), version == "0.2.0");
        if version == "0.3.0" {
            assert_eq!(record.info.assets, info.assets);
        }
        for (command, remove) in [
            (None, false),
            (Some(Value::string("other.exe")), false),
            (Some(Value::string(&current.command().unwrap())), false),
            (Some(Value::string(&old.command().unwrap())), true),
        ] {
            let mut journal = Journal::default();
            record.stage_fields(&old, command, &mut journal).unwrap();
            assert_eq!(journal.removes(RUN, "Snimok"), remove);
            assert!(!journal.removes(RUN, AUTORUN));
            assert!(!journal.removes(KEYBOARD, PRINT));
            assert!(!journal.removes(migration::APP, "Publisher"));
            assert!(!journal.removes(migration::APP, "Foreign"));
            for name in [
                "SnimokOwner",
                "SnimokPreviousPrintScreen",
                "SnimokProgramSha256",
                "SnimokShortcutSha256",
                "SnimokShortcutPath",
                "SnimokOwnDirectory",
                "InstallLocation",
                "UninstallString",
                "DisplayVersion",
            ] {
                assert!(journal.removes(migration::APP, name));
                assert!(!journal.removes(APP, name));
            }
            assert_eq!(
                journal.removes(migration::APP, "SnimokBundledAssetsV1"),
                version == "0.3.0"
            );
        }
        assert!(Record::decode(&current, migration::APP, fields.clone()).is_err());
        assert!(Record::decode(&old, APP, fields.clone()).is_err());
        for name in [
            OWNER,
            PRIOR,
            EXE_HASH,
            LINK_HASH,
            LINK_PATH,
            "DisplayVersion",
            "InstallLocation",
            "UninstallString",
            OWN_DIRECTORY,
        ] {
            let mut changed = fields.clone();
            changed.insert(name, Value::string("foreign"));
            assert!(Record::decode(&old, migration::APP, changed).is_err());
        }
    }
}

#[test]
fn renaming_moves_only_the_keyboard_restore_point_not_directory_ownership() {
    for old_value in [Original::Missing, Original::Dword(0), Original::Dword(1)] {
        let mut old = previous(old_value);
        old.owns_folder = true;
        for exists in [false, true] {
            let (restore, owned) = install_settings(None, Some(&old), Original::Dword(0), exists);
            assert_eq!(owned, !exists);
            assert_eq!(restore, old_value);
            for manual in [Original::Missing, Original::Dword(1)] {
                assert_eq!(
                    install_settings(None, Some(&old), manual, exists),
                    (manual, !exists)
                );
            }
        }
        let new = previous(Original::Dword(17));
        assert_eq!(
            install_settings(Some(&new), Some(&old), Original::Dword(0), true),
            (Original::Dword(17), false)
        );
    }
}

#[test]
fn consent_in_both_languages_identifies_the_actual_payload() {
    use crate::i18n::{self, Language};
    let paths = paths();
    for (language, install, removal, portable) in [
        (
            Language::English,
            "Install Snimzo",
            "Remove Snimzo",
            "does not include FFmpeg",
        ),
        (
            Language::Russian,
            "Установить Snimzo",
            "Удалить Snimzo",
            "FFmpeg не входит",
        ),
    ] {
        i18n::set(language);
        let full = prompt(&paths, Action::Install, true);
        assert!(full.contains(install));
        assert!(full.contains("FFmpeg 9.1 (GPLv3)"));
        assert!(full.contains("Gyan 9.1 Full"));
        assert!(full.contains("Print Screen"));
        assert!(full.contains("MIT"));
        assert!(full.contains("© 2026 DD"));
        assert!(full.contains(path_string(&paths.app).unwrap()));
        let small = prompt(&paths, Action::Install, false);
        assert!(small.contains(portable));
        assert!(small.contains("MIT"));
        assert!(!small.contains("GPLv3"));
        assert!(prompt(&paths, Action::Uninstall, false).contains(removal));
    }
    i18n::set(Language::Russian);
}

#[test]
fn migration_from_v02_never_claims_a_verified_user_encoder() {
    let old = Assets::decode(None).unwrap();
    assert_eq!(old, Assets::default());
    let user = package_files(&bundle::GYAN_ASSETS, 1);
    for bundled in [true, false] {
        let updated = old.updated(user, bundled).unwrap();
        assert_eq!(updated, Assets::default());
        assert_eq!(updated.expected(user), user);
        assert_eq!(updated.size_kib(), 0);
    }
}

#[test]
fn every_payload_file_has_independent_ownership_and_a_pinned_hash() {
    for manifest in [&bundle::GYAN_ASSETS, &bundle::ASSETS] {
        if manifest == &bundle::ASSETS && !bundle::PINNED {
            assert!(Assets::from_hashes(manifest.map(|file| Some(file.2))).is_err());
            continue;
        }
        for slots in 0..8 {
            let owned = package_files(manifest, slots);
            let stored = owned.encode();
            assert_eq!(Assets::decode(Some(&stored)).unwrap(), owned);
            let bytes = stored.as_binary::<96>().unwrap();
            let mut size = 0u64;
            for (i, entry) in bytes.chunks_exact(32).enumerate() {
                if slots & (1 << i) == 0 {
                    assert_eq!(entry, [0; 32]);
                } else {
                    assert_eq!(entry, manifest[i].2);
                    size += manifest[i].1;
                }
            }
            assert_eq!(owned.size_kib(), size.div_ceil(1024) as u32);
            let full = package_files(manifest, 7);
            assert_eq!(owned.updated(full, true).unwrap(), owned);
            assert_eq!(owned.updated(full, false).unwrap(), owned);
        }
    }
    for invalid in [
        Value::binary(&[0; 95]),
        Value::binary(&[1; 96]),
        Value::dword(1),
    ] {
        assert!(Assets::decode(Some(&invalid)).is_err());
    }
}

#[test]
fn unknown_mixed_or_reordered_signatures_never_grant_ownership() {
    let mut reversed = package_files(&bundle::GYAN_ASSETS, 7)
        .encode()
        .as_binary::<96>()
        .unwrap();
    reversed[32..].rotate_left(32);
    assert!(Assets::decode(Some(&Value::binary(&reversed))).is_err());
    assert!(Assets::from_hashes([Some([0; 32]), None, None]).is_err());
    let mut mixed = bundle::GYAN_ASSETS.map(|file| Some(file.2));
    mixed[0] = Some(bundle::ASSETS[0].2);
    assert!(Assets::from_hashes(mixed).is_err());
    if bundle::PINNED {
        let mut record = package_files(&bundle::GYAN_ASSETS, 7)
            .encode()
            .as_binary::<96>()
            .unwrap();
        record[..32].copy_from_slice(&bundle::ASSETS[0].2);
        assert!(Assets::decode(Some(&Value::binary(&record))).is_err());
    }
}

#[test]
fn uninstall_uses_the_registered_generation_even_if_a_replacement_is_also_supported() {
    let paths = paths();
    for (original, other) in [
        (&bundle::GYAN_ASSETS, &bundle::ASSETS),
        (&bundle::ASSETS, &bundle::GYAN_ASSETS),
    ] {
        if original == &bundle::ASSETS && !bundle::PINNED {
            continue;
        }
        let mut info = previous(Original::Missing);
        info.assets = package_files(original, 7);
        let fields = metadata(&paths, &info, 999).unwrap().into_iter().collect();
        let record = Record::decode(&paths, APP, fields).unwrap();
        for (i, name) in assets::NAMES.iter().enumerate() {
            let path = paths.app.join(name);
            let expected = record.info.assets.hash(i).unwrap();
            let mut note = String::new();
            assert_eq!(
                removable(&path, Some(original[i].2), expected, &mut note),
                Some(expected)
            );
            assert!(note.is_empty());
            assert_eq!(
                removable(&path, Some(other[i].2), expected, &mut note),
                None
            );
            assert!(note.contains(*name));
        }
    }
}

#[test]
fn known_ffmpeg_documents_still_require_content_verification() {
    for (i, name) in assets::NAMES.into_iter().enumerate() {
        assert_eq!(assets::index(OsStr::new(name)), Some(i));
        assert_eq!(assets::index(OsStr::new(&name.to_uppercase())), Some(i));
        assert!(files::allowed_neighbor(OsStr::new(name), || true));
        assert!(!files::allowed_neighbor(OsStr::new(name), || false));
    }
    for name in [
        "LICENSE",
        "README.txt",
        "FFmpeg-README.txt.exe",
        "ffmpeg.exe.lnk",
    ] {
        assert!(!files::allowed_neighbor(
            OsStr::new(name),
            || unreachable!()
        ));
    }
}
