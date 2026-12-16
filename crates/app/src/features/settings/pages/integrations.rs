//! Integrations' MCP servers, Maestro and LangCore Live2D pages (Maestro with
//! a way to the devices it tests on). Music and Tower are single sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use super::super::{SettingsView, navigation::SettingsPage, snapshot::Snapshot};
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
