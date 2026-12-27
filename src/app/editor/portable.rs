//! GPUI window, dialog and clipboard integration for Linux and macOS.
use super::{close, png, Bitmap, Session};
use crate::{desktop, preferences::Preferences};
use gpui::{px, size, App, AsyncApp, Pixels, PromptButton, PromptLevel, Size, Window};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

pub(super) fn confirm_close(session: Rc<Session>, window: &mut Window, cx: &mut App) {
    if session.busy.replace(true) {
        return;
    }
    let handle = window.window_handle();
    let response = window.prompt(
        PromptLevel::Warning,
        tr!("Закрыть снимок без сохранения?", "Close without saving?"),
        Some(tr!(
            "Несохранённая разметка будет потеряна.",
            "Unsaved annotations will be lost."
        )),
        &[
            PromptButton::cancel(tr!("Продолжить работу", "Keep editing")),
            PromptButton::new(tr!("Закрыть без сохранения", "Discard changes")),
        ],
        cx,
    );
    cx.spawn(async move |cx| {
        // Dismissal or loss of the prompt is never consent to discard.
        if matches!(response.await, Ok(1)) {
            close(handle, cx);
        }
        session.busy.set(false);
    })
    .detach();
}

pub(super) fn resize(
    editing: bool,
    saved: Option<Size<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    // GPUI display bounds and the window viewport are both in logical pixels.
    let mut target = saved.unwrap_or_else(|| {
        if editing {
            size(px(1050.), px(720.))
        } else {
            size(px(566.), px(356.))
        }
    });
    if let Some(display) = window.display(cx) {
        let screen = display.bounds().size;
        target = target.min(&size(
            (screen.width - px(48.)).max(px(1.)),
            (screen.height - px(96.)).max(px(1.)),
        ));
    }
    window.resize(target);
}

// A remembered folder may be offline, and Snimzo's own folder does not
// exist before the first save. Opening the picker must not create either.
fn existing_folder(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    path.ancestors()
        .take_while(|p| *p == path || p.parent().is_some())
        .find(|p| p.is_dir())
        .map(Path::to_owned)
}

fn dialog_folder(preferred: Option<&Path>) -> PathBuf {
    preferred
        .and_then(existing_folder)
        .or_else(|| {
            desktop::io::documents_directory()
                .ok()
                .as_deref()
                .and_then(existing_folder)
        })
        // A missing HOME must not prevent the user from choosing a file.
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(super) async fn choose_save_path(cx: &AsyncApp) -> Result<Option<PathBuf>, String> {
    let (folder, name) = cx
        .background_executor()
        .spawn(async {
            let prefs = Preferences::load_or_default();
            let name = format!(
                "{}.{}",
                desktop::timestamped_stem(),
                prefs.format.extension()
            );
            (dialog_folder(prefs.folder.as_deref()), name)
        })
        .await;
    let prompt = cx
        .update(|app| app.prompt_for_new_path(&folder, Some(&name)))
        .map_err(|error| error.to_string())?;
    // Keep the exact path the user confirmed, including its extension.
    prompt
        .await
        .map_err(|_| tr!("Диалог сохранения прерван.", "Save dialog interrupted."))?
        .map_err(|error| {
            trf!(
                "Не удалось выбрать файл. {error}",
                "Could not choose a file. {error}"
            )
        })
}

#[cfg(target_os = "linux")]
pub(super) async fn copy(bitmap: Bitmap, cx: &AsyncApp) -> Result<(), String> {
    // GPUI 0.2.2 publishes only text to other X11 and Wayland clients.
    cx.background_executor()
        .spawn(async move { desktop::copy_png(&png::encode_png(&bitmap)?) })
        .await
}

#[cfg(target_os = "macos")]
pub(super) async fn copy(bitmap: Bitmap, cx: &AsyncApp) -> Result<(), String> {
    let bytes = cx
        .background_executor()
        .spawn(async move { png::encode_png(&bitmap) })
        .await?;
    // GPUI 0.2.2 discards the return value of the native pasteboard write.
    // Resume on the foreground executor and propagate both kinds of error.
    cx.update(|_| desktop::copy_png(&bytes))
        .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_finds_an_existing_ancestor_without_creating_a_folder() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"));
        let missing = project.join("Cargo.toml").join("Pictures").join("Snimzo");
        assert_eq!(existing_folder(&missing).as_deref(), Some(project));
        assert_eq!(existing_folder(project).as_deref(), Some(project));
        assert_eq!(existing_folder(Path::new("not-absolute")), None);
        assert_eq!(existing_folder(Path::new("/")), Some(PathBuf::from("/")));
    }
}
