//! MCP servers: list what Pi's `mcp.json` has, add servers (including the
//! Supabase and Docker read-only presets) and remove them through
//! `gentle-shell mcp add|remove`. Pi owns `mcp.json`; the app only runs the
//! launcher and refreshes.

use std::io::{BufRead, BufReader};
use std::process::Stdio;

use gentle_core::mcp::{self, AddProblem, DOCKER_READ_ONLY_DEFAULT, NameProblem, ServerForm};
use gpui_kit::assets::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, field, note, row, section_described, setting, stacked};
use super::snapshot::Snapshot;
use super::{SettingsEvent, SettingsView};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// Output lines kept on screen.
const LOG_KEEP: usize = 8;

/// The MCP section's own state: the add form, the running job and its log.
pub(super) struct Mcp {
    name: Entity<InputState>,
    description: Entity<InputState>,
    command: Entity<InputState>,
    env: Entity<InputState>,
    access_token: Entity<InputState>,
    project_ref: Entity<InputState>,
    read_only: bool,
    /// Catalog key of why the form was refused.
    error: Option<&'static str>,
    job: Option<String>,
    log: Vec<String>,
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
}

/// The launcher's own words, read before work moves to the background.
struct Words {
    shell_missing: String,
    start: String,
    wait: String,
    exit: String,
    stopped: String,
}

impl Words {
    fn read(cx: &App) -> Self {
        Self {
            shell_missing: language::text(cx, "settings.integrations.mcp.error.shell_missing"),
            start: language::text(cx, "settings.integrations.mcp.error.start"),
            wait: language::text(cx, "settings.integrations.mcp.error.wait"),
            exit: language::text(cx, "settings.integrations.mcp.error.exit"),
            stopped: language::text(cx, "settings.integrations.mcp.error.stopped"),
        }
    }
}

impl Mcp {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let preset = mcp::supabase_command_line();
        let command = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(language::text(
                cx,
                "settings.integrations.mcp.form.command_placeholder",
            ));
            state.set_value(preset, window, cx);
            state
        });
        let mut field = |placeholder_key: &'static str, cx: &mut Context<SettingsView>| {
            let placeholder = language::text(cx, placeholder_key);
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        Self {
            name: field("settings.integrations.mcp.form.name_placeholder", cx),
            description: field("settings.integrations.mcp.form.description_placeholder", cx),
            command,
            env: field("settings.integrations.mcp.form.env_placeholder", cx),
            access_token: field(
                "settings.integrations.mcp.form.access_token_placeholder",
                cx,
            ),
            project_ref: field("settings.integrations.mcp.form.project_ref_placeholder", cx),
            read_only: false,
            error: None,
            job: None,
            log: Vec::new(),
            note: None,
            task: None,
        }
    }

    /// Set the inputs' prompts again after a language change.
    pub(super) fn refresh_placeholders(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let placeholders = [
            (
                &self.name,
                language::text(cx, "settings.integrations.mcp.form.name_placeholder"),
            ),
            (
                &self.description,
                language::text(cx, "settings.integrations.mcp.form.description_placeholder"),
            ),
            (
                &self.command,
                language::text(cx, "settings.integrations.mcp.form.command_placeholder"),
            ),
            (
                &self.env,
                language::text(cx, "settings.integrations.mcp.form.env_placeholder"),
            ),
            (
                &self.access_token,
                language::text(
                    cx,
                    "settings.integrations.mcp.form.access_token_placeholder",
                ),
            ),
            (
                &self.project_ref,
                language::text(cx, "settings.integrations.mcp.form.project_ref_placeholder"),
            ),
        ];
        for (input, text) in placeholders {
            input.update(cx, |state, cx| state.set_placeholder(text, window, cx));
        }
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        for input in [
            &self.name,
            &self.description,
            &self.env,
            &self.access_token,
            &self.project_ref,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        let preset = mcp::supabase_command_line();
        self.command
            .update(cx, |state, cx| state.set_value(preset, window, cx));
        self.read_only = false;
        self.error = None;
    }
}

/// `KEY=VALUE, KEY2=VALUE2` (commas or newlines) into env pairs; `None` for
/// an entry without `=`.
fn parse_env(text: &str) -> Option<Vec<(String, String)>> {
    let mut env = Vec::new();
    for entry in text.split([',', '\n']) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (key, value) = entry.split_once('=')?;
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        env.push((key.to_string(), value.trim().to_string()));
    }
    Some(env)
}

fn pump(mut reader: impl BufRead, log: &(dyn Fn(String) + Send + Sync)) {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf);
                let line = text.trim_end_matches(['\r', '\n']);
                if !line.is_empty() {
                    log(line.to_string());
                }
            }
        }
    }
}

/// Blocking: run `argv` after `gentle-shell` in the backend launcher.
fn run_launcher(
    argv: &[String],
    log: &(dyn Fn(String) + Send + Sync),
    words: &Words,
) -> Result<(), String> {
    let spec = crate::features::backend::home_shell_spec()
        .map_err(|error| format!("{} {error:#}", words.shell_missing))?;
    let mut command = spec.launcher_command(argv);
    if !command.get_envs().any(|(key, _)| key == "PATH") {
        command.env("PATH", pi_rpc::child_path());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("{} {error}", words.start))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    std::thread::scope(|scope| {
        if let Some(stdout) = stdout {
            scope.spawn(move || pump(BufReader::new(stdout), log));
        }
        if let Some(stderr) = stderr {
            scope.spawn(move || pump(BufReader::new(stderr), log));
        }
    });
    let status = child
        .wait()
        .map_err(|error| format!("{} {error}", words.wait))?;
    if status.success() {
        Ok(())
    } else {
        Err(match status.code() {
            Some(code) => words.exit.replace("{}", &code.to_string()),
            None => words.stopped.clone(),
        })
    }
}

impl SettingsView {
    fn run_mcp(
        &mut self,
        label: String,
        argv: Vec<String>,
        reset_form: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mcp.job.is_some() {
            return;
        }
        self.mcp.job = Some(label.clone());
        self.mcp.log.clear();
        self.mcp.note = None;
        self.mcp.error = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.mcp.task = Some(cx.spawn_in(window, async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let log = move |line: String| {
                    let _ = tx.send_blocking(line);
                };
                run_launcher(&argv, &log, &words)
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.mcp.log.push(line);
                    let extra = this.mcp.log.len().saturating_sub(LOG_KEEP);
                    this.mcp.log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let succeeded = result.is_ok();
            let _ = this.update_in(cx, |this, window, cx| {
                this.mcp.job = None;
                this.mcp.note = Some(match result {
                    Ok(()) => (
                        format!(
                            "{label}: {}",
                            language::text(cx, "settings.integrations.mcp.done")
                        ),
                        true,
                    ),
                    Err(error) => (error, false),
                });
                if succeeded {
                    if reset_form {
                        this.mcp.reset(window, cx);
                    }
                    cx.emit(SettingsEvent::Changed);
                    this.reload(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn add_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.job.is_some() {
            return;
        }
        let name = self.mcp.name.read(cx).value().trim().to_string();
        let description = self.mcp.description.read(cx).value().trim().to_string();
        let command_line = self.mcp.command.read(cx).value().trim().to_string();
        let token = self.mcp.access_token.read(cx).value().trim().to_string();
        let project_ref = self.mcp.project_ref.read(cx).value().trim().to_string();
        let env_text = self.mcp.env.read(cx).value().to_string();
        let Some(env) = parse_env(&env_text) else {
            self.mcp.error = Some("settings.integrations.mcp.error.env_invalid");
            cx.notify();
            return;
        };
        let mut parts = pi_rpc::split_args(&command_line);
        let command = if parts.is_empty() {
            String::new()
        } else {
            parts.remove(0)
        };
        let mut args = parts;
        if !token.is_empty() {
            args.push("--access-token".into());
            args.push(token);
        }
        if !project_ref.is_empty() {
            args.push("--project-ref".into());
            args.push(project_ref);
        }
        let form = ServerForm {
            name,
            description,
            command,
            args,
            env,
            read_only: self.mcp.read_only,
        };
        let existing = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.mcp_servers.clone())
            .unwrap_or_default();
        match mcp::add_argv(&form, &existing) {
            Ok(argv) => {
                self.mcp.error = None;
                let label = language::text(cx, "settings.integrations.mcp.job_add");
                self.run_mcp(label, argv, true, window, cx);
            }
            Err(problem) => {
                self.mcp.error = Some(match problem {
                    AddProblem::Name(NameProblem::Empty) => {
                        "settings.integrations.mcp.error.name_empty"
                    }
                    AddProblem::Name(NameProblem::Whitespace) => {
                        "settings.integrations.mcp.error.name_spaces"
                    }
                    AddProblem::Name(NameProblem::Duplicate) => {
                        "settings.integrations.mcp.error.name_duplicate"
                    }
                    AddProblem::EmptyCommand => "settings.integrations.mcp.error.command_empty",
                    AddProblem::EmptyEnvKey => "settings.integrations.mcp.error.env_invalid",
                });
                cx.notify();
            }
        }
    }

    fn fill_supabase_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = mcp::supabase_command_line();
        self.mcp
            .command
            .update(cx, |state, cx| state.set_value(command, window, cx));
        self.mcp.read_only = false;
        self.mcp.error = None;
        cx.notify();
    }

    fn fill_docker_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = mcp::docker_command_line();
        self.mcp
            .command
            .update(cx, |state, cx| state.set_value(command, window, cx));
        // Supabase-only flags must not leak into the Docker server's argv.
        for input in [&self.mcp.access_token, &self.mcp.project_ref] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.mcp.read_only = DOCKER_READ_ONLY_DEFAULT;
        self.mcp.error = None;
        cx.notify();
    }

    fn remove_mcp(&mut self, server: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.job.is_some() {
            return;
        }
        match mcp::remove_argv(server) {
            Ok(argv) => {
                let label = language::text(cx, "settings.integrations.mcp.job_remove");
                self.run_mcp(label, argv, false, window, cx);
            }
            Err(problem) => {
                self.mcp.error = Some(match problem {
                    NameProblem::Empty => "settings.integrations.mcp.error.name_empty",
                    NameProblem::Whitespace | NameProblem::Duplicate => {
                        "settings.integrations.mcp.error.name_spaces"
                    }
                });
                cx.notify();
            }
        }
    }

    pub(super) fn mcp_section(&self, snapshot: &Snapshot, cx: &mut Context<Self>) -> Div {
        let busy = self.mcp.job.is_some();
        let servers: AnyElement = if snapshot.mcp_servers.is_empty() {
            row(
                language::text(cx, "settings.integrations.mcp.configured"),
                language::text(cx, "settings.integrations.mcp.empty"),
            )
            .into_any_element()
        } else {
            v_flex()
                .children(snapshot.mcp_servers.iter().map(|server| {
                    let server = server.clone();
                    setting(
                        server.clone(),
                        None,
                        ActionButton::new(SharedString::from(format!("mcp-remove-{server}")))
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Trash))
                            .label(language::text(cx, "settings.integrations.mcp.remove"))
                            .tooltip(language::text(
                                cx,
                                "settings.integrations.mcp.remove_tooltip",
                            ))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_mcp(&server, window, cx)
                            })),
                    )
                }))
                .into_any_element()
        };
        let input_field = |title: String, input: &Entity<InputState>| {
            stacked(
                title,
                None,
                field(Input::new(input).appearance(false).small(), false),
            )
        };
        section_described(
            IconName::Bot,
            language::text(cx, "settings.integrations.mcp.section"),
            language::text(cx, "settings.integrations.mcp.note"),
        )
        .child(servers)
        .child(
            v_flex()
                .pt_4()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(language::text(cx, "settings.integrations.mcp.form.title")),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(
                                    cx,
                                    "settings.integrations.mcp.form.presets",
                                )),
                        )
                        .child(
                            ActionButton::new("mcp-preset-supabase")
                                .small()
                                .secondary()
                                .label(language::text(
                                    cx,
                                    "settings.integrations.mcp.form.preset_supabase",
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.fill_supabase_preset(window, cx)
                                })),
                        )
                        .child(
                            ActionButton::new("mcp-preset-docker")
                                .small()
                                .secondary()
                                .label(language::text(
                                    cx,
                                    "settings.integrations.mcp.form.preset_docker",
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.fill_docker_preset(window, cx)
                                })),
                        ),
                )
                .child(input_field(
                    language::text(cx, "settings.integrations.mcp.form.name"),
                    &self.mcp.name,
                ))
                .child(input_field(
                    language::text(cx, "settings.integrations.mcp.form.description"),
                    &self.mcp.description,
                ))
                .child(stacked(
                    language::text(cx, "settings.integrations.mcp.form.command"),
                    Some(language::text(cx, "settings.integrations.mcp.form.command_hint").into()),
                    field(
                        Input::new(&self.mcp.command).appearance(false).small(),
                        false,
                    ),
                ))
                .child(
                    div().pt_2().child(
                        Checkbox::new("mcp-read-only")
                            .small()
                            .checked(self.mcp.read_only)
                            .label(language::text(
                                cx,
                                "settings.integrations.mcp.form.read_only",
                            ))
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.mcp.read_only = *checked;
                                cx.notify();
                            })),
                    ),
                )
                .child(
                    div()
                        .pt_3()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(
                            cx,
                            "settings.integrations.mcp.form.supabase_title",
                        )),
                )
                .child(input_field(
                    language::text(cx, "settings.integrations.mcp.form.access_token"),
                    &self.mcp.access_token,
                ))
                .child(input_field(
                    language::text(cx, "settings.integrations.mcp.form.project_ref"),
                    &self.mcp.project_ref,
                ))
                .child(input_field(
                    language::text(cx, "settings.integrations.mcp.form.env"),
                    &self.mcp.env,
                ))
                .when_some(self.mcp.error, |d, key| {
                    d.child(note(Tone::Danger, language::text(cx, key)))
                })
                .child(
                    actions().mt_2().child(
                        ActionButton::new("mcp-add")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Plus))
                            .label(language::text(cx, "settings.integrations.mcp.add"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.add_mcp(window, cx))),
                    ),
                ),
        )
        .when_some(self.mcp.job.clone(), |d, job| {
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
        .when(!self.mcp.log.is_empty(), |d| {
            d.child(
                ui::well_box().mt_2().px_3().py_2().gap_0p5().children(
                    self.mcp
                        .log
                        .iter()
                        .map(|line| div().text_color(ui::muted()).child(line.clone())),
                ),
            )
        })
        .when_some(self.mcp.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
    }
}
