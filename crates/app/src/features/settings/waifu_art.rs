//! Configuration › Appearance › Waifu art (S21/T13): shows where the character
//! frames came from, re-copies them from the LangCore Live2D Studio model, or
//! installs them from any folder the user chooses.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, actions, note, row, section_described};
use crate::features::waifu::install::{self, WaifuInstallError};
use crate::shared::button::ActionButton;
use crate::shared::language;

/// The section's own feedback from the last install.
#[derive(Default)]
pub(super) struct WaifuArtUi {
    /// `(text, ok)`.
    note: Option<(String, bool)>,
}

impl SettingsView {
    pub(super) fn waifu_art_section(&self, cx: &mut Context<Self>) -> Div {
        let paths = install::default_paths();
        let status = install::status(&paths);
        let source = match (&status.source, status.ready) {
            (Some(source), _) => source.display().to_string(),
            (None, true) => language::text(cx, "settings.appearance.waifu.source_unrecorded"),
            (None, false) => language::text(cx, "settings.appearance.waifu.source_none"),
        };
        let studio = match &status.studio_source {
            Some(found) => format!(
                "{} {}",
                language::text(cx, "settings.appearance.waifu.studio_found"),
                found.display()
            ),
            None => format!(
                "{} {}",
                language::text(cx, "settings.appearance.waifu.studio_missing"),
                status.studio.display()
            ),
        };
        section_described(
            IconName::Image,
            language::text(cx, "settings.appearance.waifu.section"),
            language::text(cx, "settings.appearance.waifu.description"),
        )
        .child(row(
            language::text(cx, "settings.appearance.waifu.source"),
            source,
        ))
        .child(row(
            language::text(cx, "settings.appearance.waifu.target"),
            status.target.display().to_string(),
        ))
        .child(row(
            language::text(cx, "settings.appearance.waifu.studio"),
            studio,
        ))
        .child(div().pt_2().child(note(
            Tone::Info,
            language::text(cx, "settings.appearance.waifu.frames_note"),
        )))
        .child(
            actions()
                .mt_3()
                .child(
                    ActionButton::new("waifu-art-from-studio")
                        .small()
                        .secondary()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(language::text(
                            cx,
                            "settings.appearance.waifu.copy_from_studio",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.install_waifu_from_studio(cx))),
                )
                .child(
                    ActionButton::new("waifu-art-from-folder")
                        .small()
                        .secondary()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label(language::text(
                            cx,
                            "settings.appearance.waifu.choose_folder",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.choose_waifu_folder(cx))),
                ),
        )
        .when_some(self.waifu_art.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
    }

    fn install_waifu_from_studio(&mut self, cx: &mut Context<Self>) {
        let paths = install::default_paths();
        let result = install::install_from_studio(&paths);
        self.set_waifu_art_result(result, cx);
    }

    fn choose_waifu_folder(&mut self, cx: &mut Context<Self>) {
        let prompt = language::text(cx, "settings.appearance.waifu.choose_prompt");
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.install_waifu_from_folder(folder, cx));
        })
        .detach();
    }

    fn install_waifu_from_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let paths = install::default_paths();
        let result = install::install_from_folder(&paths, &folder);
        self.set_waifu_art_result(result, cx);
    }

    fn set_waifu_art_result(
        &mut self,
        result: Result<PathBuf, WaifuInstallError>,
        cx: &mut Context<Self>,
    ) {
        self.waifu_art.note = Some(match result {
            Ok(source) => (
                format!(
                    "{} {}",
                    language::text(cx, "settings.appearance.waifu.installed"),
                    source.display()
                ),
                true,
            ),
            Err(error) => (waifu_install_error(error, cx), false),
        });
        cx.notify();
    }
}

fn waifu_install_error(error: WaifuInstallError, cx: &App) -> String {
    match error {
        WaifuInstallError::StudioNotFound(path) => format!(
            "{} {}",
            language::text(cx, "settings.appearance.waifu.studio_missing"),
            path.display()
        ),
        WaifuInstallError::ArtNotFound(path) => format!(
            "{} {}",
            language::text(cx, "settings.appearance.waifu.art_missing"),
            path.display()
        ),
        WaifuInstallError::Io(message) => format!(
            "{} {message}",
            language::text(cx, "settings.appearance.waifu.install_failed")
        ),
    }
}
