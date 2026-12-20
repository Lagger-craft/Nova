//! LangCore Live2D: the studio's MCP bridge, set up and checked from one
//! place. Install registers the bridge with Pi through `gentle-shell mcp add`,
//! the status reports the agent's tools and whether the studio's HTTP bridge
//! answers, `test_connection` asks Pi what it sees and Disconnect removes the
//! server. The work itself is `setup::live2d`.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, note, row, section_described, setting, switch};
use super::{SettingsEvent, SettingsView};
use crate::features::settings::layout::stacked;
use crate::features::setup::Words;
use crate::features::setup::live2d::{self, DevServerStatus, Live2dStatus};
use crate::features::waifu;
use crate::shared::{language, ui};
use gentle_core::live2d::CHARACTER_ID;

/// Install output lines kept on screen.
const LOG_KEEP: usize = 8;

/// The section's own state.
#[derive(Default)]
pub(super) struct Live2d {
    status: Option<Live2dStatus>,
    /// What is running ("Connecting LangCore Live2D…").
    job: Option<String>,
    log: Vec<String>,
    /// The last test or job result: text and whether it went well.
    note: Option<(String, bool)>,
    /// Whether session state is mirrored to the studio bridge (off by default).
    mirror: bool,
    /// Whether Nova opens the avatar window when it starts (on by default).
    open_window: bool,
    /// Whether the studio's live canvas draws inside the app window (on by
    /// default when the studio is installed).
    native_character: bool,
    /// The persisted Live2D character id shown in the selector.
    character: String,
    task: Option<Task<()>>,
}

/// What a job does on the background executor.
type Work = fn(&(dyn Fn(String) + Send + Sync), &Words) -> Result<(), String>;

impl SettingsView {
    /// Look at the machine again (Pi's `mcp.json`, the studio folder and the
    /// bridge's status endpoint).
    pub(super) fn refresh_live2d(&mut self, cx: &mut Context<Self>) {
        self.live2d.mirror = live2d::mirror_enabled();
        self.live2d.open_window = live2d::open_window_on_start();
        self.live2d.character = waifu::persisted_character();
        let studio_ready = self
            .live2d
            .status
            .as_ref()
            .is_some_and(|status| status.studio_ready);
        self.live2d.native_character =
            crate::features::waifu::native_character_enabled(studio_ready);
        self.live2d.task = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { live2d::status() })
                .await;
            let native_character =
                crate::features::waifu::native_character_enabled(status.studio_ready);
            let _ = this.update(cx, |this, cx| {
                this.live2d.native_character = native_character;
                this.live2d.status = Some(status);
                cx.notify();
            });
        }));
    }

    /// Run `work`, streaming its output; `changes_agent` restarts the tabs'
    /// backends afterwards (when idle), so they pick the tools up or drop them.
    fn run_live2d(
        &mut self,
        label: String,
        work: Work,
        changes_agent: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live2d.job.is_some() {
            return;
        }
        self.live2d.job = Some(label.clone());
        self.live2d.log.clear();
        self.live2d.note = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.live2d.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let log = move |line: String| {
                    let _ = tx.send_blocking(line);
                };
                // The sender drops with `log` when this returns, ending the
                // stream below.
                work(&log, &words)
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.live2d.log.push(line);
                    let extra = this.live2d.log.len().saturating_sub(LOG_KEEP);
                    this.live2d.log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let status = cx
                .background_executor()
                .spawn(async { live2d::status() })
                .await;
            let native_character =
                crate::features::waifu::native_character_enabled(status.studio_ready);
            let _ = this.update(cx, |this, cx| {
                this.live2d.job = None;
                this.live2d.native_character = native_character;
                this.live2d.status = Some(status);
                this.live2d.note = Some(match result {
                    Ok(()) => (
                        format!(
                            "{label}: {}",
                            language::text(cx, "settings.integrations.live2d.done")
                        ),
                        true,
                    ),
                    Err(error) => (error, false),
                });
                if changes_agent {
                    cx.emit(SettingsEvent::Changed);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn set_live2d_mirror(&mut self, on: bool, cx: &mut Context<Self>) {
        match live2d::set_mirror_enabled(on) {
            Ok(()) => {
                self.live2d.mirror = on;
                self.live2d.note = None;
            }
            Err(error) => {
                self.live2d.mirror = live2d::mirror_enabled();
                let message = format!(
                    "{} {error}",
                    language::text(cx, "settings.integrations.live2d.mirror_save_failed")
                );
                self.live2d.note = Some((message, false));
            }
        }
        cx.notify();
    }

    fn set_live2d_open_window(&mut self, on: bool, cx: &mut Context<Self>) {
        match live2d::set_open_window_on_start(on) {
            Ok(()) => {
                self.live2d.open_window = on;
                self.live2d.note = None;
            }
            Err(error) => {
                self.live2d.open_window = live2d::open_window_on_start();
                let message = format!(
                    "{} {error}",
                    language::text(cx, "settings.integrations.live2d.open_window_save_failed")
                );
                self.live2d.note = Some((message, false));
            }
        }
        cx.notify();
    }

    fn set_live2d_character(&mut self, character: &str, cx: &mut Context<Self>) {
        match waifu::set_character(character) {
            Ok(()) => {
                self.live2d.character = character.to_string();
                self.live2d.note = None;
            }
            Err(error) => {
                self.live2d.character = waifu::persisted_character();
                let message = format!(
                    "{} {error}",
                    language::text(cx, "settings.integrations.live2d.character_save_failed")
                );
                self.live2d.note = Some((message, false));
            }
        }
        cx.notify();
    }

    fn set_live2d_native_character(&mut self, on: bool, cx: &mut Context<Self>) {
        match crate::features::waifu::set_native_character_enabled(on) {
            Ok(()) => {
                self.live2d.native_character = on;
                self.live2d.note = None;
            }
            Err(error) => {
                let studio_ready = self
                    .live2d
                    .status
                    .as_ref()
                    .is_some_and(|status| status.studio_ready);
                self.live2d.native_character =
                    crate::features::waifu::native_character_enabled(studio_ready);
                let message = format!(
                    "{} {error}",
                    language::text(
                        cx,
                        "settings.integrations.live2d.native_character_save_failed"
                    )
                );
                self.live2d.note = Some((message, false));
            }
        }
        cx.notify();
    }

    fn test_live2d(&mut self, cx: &mut Context<Self>) {
        if self.live2d.job.is_some() {
            return;
        }
        self.live2d.job = Some(language::text(cx, "settings.integrations.live2d.job_test"));
        self.live2d.note = None;
        let words = Words::read(cx);
        self.live2d.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { live2d::test_connection(&words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.live2d.job = None;
                this.live2d.note = Some(match result {
                    Ok(line) => {
                        let ok = line.contains("connected");
                        (line, ok)
                    }
                    Err(error) => (error, false),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn live2d_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Sparkles,
            language::text(cx, "settings.integrations.live2d.section"),
            language::text(cx, "settings.integrations.live2d.description"),
        );
        let Some(status) = &self.live2d.status else {
            return section.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent()))
                    .child(language::text(cx, "settings.integrations.live2d.looking")),
            );
        };
        let busy = self.live2d.job.is_some();
        let (state, color) = match (status.connected, status.bridge.is_some()) {
            (true, true) => (
                language::text(cx, "settings.integrations.live2d.ready"),
                ui::success(),
            ),
            (true, false) => (
                language::text(cx, "settings.integrations.live2d.connected_offline"),
                ui::warning(),
            ),
            (false, true) => (
                language::text(cx, "settings.integrations.live2d.online_not_connected"),
                ui::danger(),
            ),
            (false, false) => (
                language::text(cx, "settings.integrations.live2d.not_connected"),
                ui::faint(),
            ),
        };
        let action = |id: &'static str, icon: IconName, label: String| {
            ActionButton::new(id)
                .small()
                .secondary()
                .icon(Icon::new(icon))
                .label(label)
                .disabled(busy)
        };
        let dev_server = match &status.dev_server {
            DevServerStatus::Running { pid: Some(pid), .. } => format!(
                "{} {pid}",
                language::text(cx, "settings.integrations.live2d.server_running_pid")
            ),
            DevServerStatus::Running { pid: None, .. } => {
                language::text(cx, "settings.integrations.live2d.server_running")
            }
            DevServerStatus::Launching => {
                language::text(cx, "settings.integrations.live2d.server_launching")
            }
            DevServerStatus::Offline => {
                language::text(cx, "settings.integrations.live2d.server_offline")
            }
            DevServerStatus::Failed(reason) => format!(
                "{} {reason}",
                language::text(cx, "settings.integrations.live2d.server_failed")
            ),
        };
        let bridge = match &status.bridge {
            Some(bridge) => {
                let mut parts = vec![language::text(
                    cx,
                    "settings.integrations.live2d.bridge_online",
                )];
                let clients = bridge.clients.len().max(bridge.connected_clients);
                parts.push(format!(
                    "{} {clients}",
                    language::text(cx, "settings.integrations.live2d.bridge_clients")
                ));
                let character = bridge
                    .clients
                    .iter()
                    .find(|client| client.primary && !client.character_id.is_empty())
                    .or_else(|| {
                        bridge
                            .clients
                            .iter()
                            .find(|client| !client.character_id.is_empty())
                    })
                    .map(|client| client.character_id.clone());
                if let Some(character) = character {
                    parts.push(format!(
                        "{} {character}",
                        language::text(cx, "settings.integrations.live2d.bridge_character")
                    ));
                }
                parts.join(" · ")
            }
            None => language::text(cx, "settings.integrations.live2d.bridge_offline"),
        };
        section
            .child(h_flex().pb_2().child(ui::chip(state, color)))
            .child(row(
                language::text(cx, "settings.integrations.live2d.studio"),
                if status.studio_ready {
                    status.studio.display().to_string()
                } else {
                    format!(
                        "{} {}",
                        language::text(cx, "settings.integrations.live2d.studio_missing"),
                        status.studio.display()
                    )
                },
            ))
            .child(row(
                language::text(cx, "settings.integrations.live2d.agent_tools"),
                if status.connected {
                    language::text(cx, "settings.integrations.live2d.connected")
                } else {
                    language::text(cx, "settings.integrations.live2d.not_connected")
                },
            ))
            .child(row(
                language::text(cx, "settings.integrations.live2d.bridge"),
                bridge,
            ))
            .child(row(
                language::text(cx, "settings.integrations.live2d.dev_server"),
                dev_server,
            ))
            .child(setting(
                language::text(cx, "settings.integrations.live2d.mirror_state"),
                Some(language::text(cx, "settings.integrations.live2d.mirror_state_hint").into()),
                switch(
                    "live2d-mirror-state",
                    self.live2d.mirror,
                    cx.listener(|this, on: &bool, _, cx| this.set_live2d_mirror(*on, cx)),
                ),
            ))
            .child(setting(
                language::text(cx, "settings.integrations.live2d.open_window"),
                Some(language::text(cx, "settings.integrations.live2d.open_window_hint").into()),
                switch(
                    "live2d-open-window",
                    self.live2d.open_window,
                    cx.listener(|this, on: &bool, _, cx| this.set_live2d_open_window(*on, cx)),
                ),
            ))
            .child(setting(
                language::text(cx, "settings.integrations.live2d.native_character"),
                Some(
                    language::text(cx, "settings.integrations.live2d.native_character_hint").into(),
                ),
                switch(
                    "live2d-native-character",
                    self.live2d.native_character,
                    cx.listener(|this, on: &bool, _, cx| this.set_live2d_native_character(*on, cx)),
                ),
            ))
            .child(stacked(
                language::text(cx, "settings.integrations.live2d.character"),
                Some(language::text(cx, "settings.integrations.live2d.character_hint").into()),
                ui::segmented(
                    "live2d-character",
                    &[
                        language::text(cx, "settings.integrations.live2d.character_seria"),
                        language::text(cx, "settings.integrations.live2d.character_lop_demon_maid"),
                    ],
                    if self.live2d.character == CHARACTER_ID {
                        Some(0)
                    } else if self.live2d.character == "lop-demon-maid" {
                        Some(1)
                    } else {
                        None
                    },
                    cx.listener(|this, index: &usize, _, cx| {
                        let character = match *index {
                            0 => CHARACTER_ID.to_string(),
                            _ => "lop-demon-maid".to_string(),
                        };
                        this.set_live2d_character(&character, cx);
                    }),
                ),
            ))
            .child(
                actions()
                    .mt_3()
                    .when(status.bridge.is_none() && status.studio_ready, |d| {
                        d.child(
                            action(
                                "live2d-launch",
                                IconName::Play,
                                language::text(cx, "settings.integrations.live2d.launch"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.live2d.job_launch");
                                this.run_live2d(label, live2d::launch, false, cx)
                            })),
                        )
                    })
                    .when(
                        matches!(
                            &status.dev_server,
                            DevServerStatus::Running { owned: true, .. }
                        ),
                        |d| {
                            d.child(
                                action(
                                    "live2d-stop",
                                    IconName::Square,
                                    language::text(cx, "settings.integrations.live2d.stop"),
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        let label = language::text(
                                            cx,
                                            "settings.integrations.live2d.job_stop",
                                        );
                                        this.run_live2d(label, live2d::stop, false, cx)
                                    },
                                )),
                            )
                        },
                    )
                    .when(status.connected, |d| {
                        d.child(
                            action(
                                "live2d-test",
                                IconName::CircleCheck,
                                language::text(cx, "settings.integrations.live2d.test"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.test_live2d(cx))),
                        )
                        .child(
                            action(
                                "live2d-disconnect",
                                IconName::Unlink,
                                language::text(cx, "settings.integrations.live2d.disconnect"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.live2d.disconnect");
                                this.run_live2d(label, live2d::disconnect, true, cx)
                            })),
                        )
                    })
                    .child(
                        action(
                            "live2d-refresh",
                            IconName::RefreshCw,
                            language::text(cx, "settings.integrations.live2d.check_again"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_live2d(cx))),
                    )
                    .when(!status.connected, |d| {
                        d.child(
                            ActionButton::new("live2d-install")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::ArrowDown))
                                .label(language::text(
                                    cx,
                                    "settings.integrations.live2d.connect_agent",
                                ))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let label = language::text(
                                        cx,
                                        "settings.integrations.live2d.job_install",
                                    );
                                    this.run_live2d(label, live2d::install, true, cx)
                                })),
                        )
                    }),
            )
            .when_some(self.live2d.job.clone(), |d, job| {
                d.child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent()))
                        .child(format!("{job}…")),
                )
            })
            .when(!self.live2d.log.is_empty(), |d| {
                d.child(
                    ui::well_box().mt_2().px_3().py_2().gap_0p5().children(
                        self.live2d
                            .log
                            .iter()
                            .map(|line| div().text_color(ui::muted()).child(line.clone())),
                    ),
                )
            })
            .when_some(self.live2d.note.clone(), |d, (text, ok)| {
                d.child(
                    div()
                        .pt_2()
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }
}
