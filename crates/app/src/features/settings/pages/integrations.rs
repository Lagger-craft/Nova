//! Integrations' MCP servers, Maestro, LangCore Live2D and Voice pages (Maestro
//! with a way to the devices it tests on). Music and Tower are single sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use super::super::{
    SettingsView,
    layout::{self, Tone, section_described, setting},
    navigation::SettingsPage,
    snapshot::Snapshot,
};
use crate::features::voice::tts;
use crate::shared::language;

pub(super) fn mcp(view: &SettingsView, snapshot: &Snapshot, cx: &mut Context<SettingsView>) -> Div {
    view.mcp_section(snapshot, cx)
}

pub(super) fn live2d(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    view.live2d_section(cx)
}

pub(super) fn maestro(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex().gap_3().child(view.maestro_section(cx)).child(
        h_flex().child(
            ActionButton::new("integrations-device-settings")
                .secondary()
                .small()
                .icon(Icon::new(IconName::Smartphone))
                .label(language::text(cx, "settings.integrations.devices"))
                .on_click(
                    cx.listener(|this, _, _, cx| {
                        this.navigate_to(SettingsPage::DevicesDevices, cx)
                    }),
                ),
        ),
    )
}

/// Reply speech's provider switches: each voice can be turned off without
/// touching configuration, and all three off leaves replies silent.
pub(super) fn voice(cx: &mut Context<SettingsView>) -> Div {
    let xtts = tts::xtts_enabled();
    let kokoro = tts::kokoro_enabled();
    let elevenlabs = tts::elevenlabs_enabled();
    let section = section_described(
        IconName::Volume2,
        language::text(cx, "settings.integrations.voice.section"),
        language::text(cx, "settings.integrations.voice.description"),
    )
    .child(setting(
        language::text(cx, "settings.integrations.voice.xtts"),
        Some(language::text(cx, "settings.integrations.voice.xtts_hint").into()),
        layout::switch(
            "voice-xtts",
            xtts,
            cx.listener(|_, on: &bool, _, cx| {
                tts::set_xtts(*on);
                cx.notify();
            }),
        ),
    ))
    .child(setting(
        language::text(cx, "settings.integrations.voice.kokoro"),
        Some(language::text(cx, "settings.integrations.voice.kokoro_hint").into()),
        layout::switch(
            "voice-kokoro",
            kokoro,
            cx.listener(|_, on: &bool, _, cx| {
                tts::set_kokoro(*on);
                cx.notify();
            }),
        ),
    ))
    .child(setting(
        language::text(cx, "settings.integrations.voice.elevenlabs"),
        Some(language::text(cx, "settings.integrations.voice.elevenlabs_hint").into()),
        layout::switch(
            "voice-elevenlabs",
            elevenlabs,
            cx.listener(|_, on: &bool, _, cx| {
                tts::set_elevenlabs(*on);
                cx.notify();
            }),
        ),
    ));
    if !xtts && !kokoro && !elevenlabs {
        section.child(layout::note(
            Tone::Info,
            language::text(cx, "settings.integrations.voice.all_off"),
        ))
    } else {
        section
    }
}
