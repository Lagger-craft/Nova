//! Vista principal del personaje integrado dentro de la app Nova.
//! Implementa S9, S15 y S16: personaje centrado, chat a la derecha,
//! botón de ajustes arriba a la derecha, fondo cambiante y barra isla
//! inferior con micrófono, subir imagen, mensaje, ajustes y compartir pantalla.
//! También S11: advertencia de datos sensibles al compartir pantalla.
//! Y S13: micrófono siempre encendido con detección de voz (VAD).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::attachments;
use crate::features::voice::push_to_talk;
use crate::features::waifu::CharacterView;
use crate::features::workspace::Workspace;
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

/// Altura de la barra isla inferior.
const ISLAND_HEIGHT: f32 = 56.;

/// Ancho del personaje (mismo que WaifuView).
const CHARACTER_WIDTH: f32 = 260.;

/// Alto del personaje.
const CHARACTER_HEIGHT: f32 = 380.;

/// Vista principal: personaje a la izquierda, chat a la derecha, isla inferior.
pub struct CharacterMainView {
    /// Entidad del personaje (waifu) integrada en la app.
    character: Entity<CharacterView>,
    /// Si se está compartiendo la pantalla (S11, S17).
    sharing_screen: bool,
    /// Si se muestra la advertencia de datos sensibles (S11).
    show_sensitive_warning: bool,
    /// Si el micrófono está escuchando (S13 - escucha continua con VAD).
    listening: bool,
    /// El fondo personalizado de Ajustes, detrás del panel (S15). Caché de la
    /// imagen, recargada solo cuando cambia el archivo elegido.
    wallpaper: Option<Arc<Image>>,
    /// El archivo del que `wallpaper` se leyó.
    wallpaper_path: Option<PathBuf>,
    /// Capturas adjuntadas con el botón compartir, listas para el siguiente mensaje.
    attachments: Vec<attachments::Attachment>,
    /// Por qué falló la última captura de pantalla, si falló.
    capture_error: Option<String>,
    /// El espacio de trabajo donde se abre la conversación del primer mensaje.
    workspace: WeakEntity<Workspace>,
    /// El campo de mensaje de esta vista, creado al primer dibujo (necesita ventana).
    composer: Option<Entity<TextareaState>>,
    /// La suscripción a Enter del campo de mensaje.
    _composer_sub: Option<Subscription>,
}

impl CharacterMainView {
    pub fn new(cx: &mut Context<Self>, workspace: WeakEntity<Workspace>) -> Self {
        let character = cx.new(|_cx| CharacterView::new());
        let view = Self {
            character,
            sharing_screen: false,
            show_sensitive_warning: false,
            listening: false,
            wallpaper: None,
            wallpaper_path: None,
            attachments: Vec::new(),
            capture_error: None,
            workspace,
            composer: None,
            _composer_sub: None,
        };
        cx.on_release(|this, cx| {
            for attachment in this.attachments.drain(..) {
                attachment.image.remove_asset(cx);
            }
        })
        .detach();
        view
    }

    /// El campo de mensaje, creado una vez cuando ya hay ventana.
    fn ensure_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some(composer) = &self.composer {
            return composer.clone();
        }
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .submit_on_enter(true)
                .placeholder(language::text(cx, "session.chat.placeholder"))
        });
        let subscription = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.submit_character_message(window, cx);
                }
            },
        );
        self.composer = Some(composer.clone());
        self._composer_sub = Some(subscription);
        composer
    }

    /// Primer mensaje desde la pantalla sin pestaña: abre la conversación de
    /// agente y le entrega el texto y las capturas para que salgan juntos en
    /// ese mensaje (la tira local se vacía al entregarlas).
    fn submit_character_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.clone() else {
            return;
        };
        let text = composer.read(cx).value().to_string();
        let Some(text) = submission_text(&text, !self.attachments.is_empty()) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let Some(session) = workspace.update(cx, |workspace, cx| {
            workspace.open_character_session(window, cx)
        }) else {
            return;
        };
        let images = std::mem::take(&mut self.attachments);
        self.capture_error = None;
        self.sharing_screen = false;
        self.show_sensitive_warning = false;
        composer.update(cx, |state, cx| state.set_value("", window, cx));
        session.update(cx, |session, cx| {
            session.start_character_prompt(text, images, window, cx);
        });
        cx.notify();
    }

    /// Recarga la imagen del fondo personalizado cuando cambió el archivo.
    fn refresh_wallpaper(&mut self, cx: &mut Context<Self>) {
        let path = crate::shared::backdrop::custom::custom(cx)
            .filter(|custom| !custom.is_video())
            .map(|custom| custom.path.clone());
        if self.wallpaper_path == path {
            return;
        }
        self.wallpaper_path = path.clone();
        self.wallpaper = path.and_then(|path| crate::shared::backdrop::custom::picture(&path));
    }
}

impl Render for CharacterMainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Fondo cambiante (S15): color de fondo de la ventana, o el fondo
        // personalizado de Ajustes cuando hay uno elegido.
        self.refresh_wallpaper(cx);
        let composer = self.ensure_composer(window, cx);
        let wallpaper = self.wallpaper.clone();
        let sharing = self.sharing_screen && self.show_sensitive_warning;
        let listening = self.listening;
        let capture_error = self.capture_error.clone();
        let shots: Vec<Arc<Image>> = self
            .attachments
            .iter()
            .map(|attachment| attachment.image.clone())
            .collect();

        div()
            .size_full()
            .relative()
            .when_some(wallpaper, |d, image| {
                d.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(
                v_flex()
                    .size_full()
                    .when(self.wallpaper.is_none(), |d| d.bg(ui::panel()))
                    .child(
                        // Área principal: personaje + chat.
                        h_flex()
                            .flex_1()
                            .size_full()
                            .gap_4()
                            .p_4()
                            .child(
                                // Personaje centrado a la izquierda (S15).
                                v_flex().items_center().justify_center().child(
                                    div()
                                        .w(px(CHARACTER_WIDTH))
                                        .h(px(CHARACTER_HEIGHT))
                                        .child(self.character.clone()),
                                ),
                            )
                            .child(
                                // Chat a la derecha (S15).
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .child(
                                        // Header del chat con botón de ajustes (S15).
                                        h_flex()
                                            .w_full()
                                            .justify_between()
                                            .items_center()
                                            .pb_2()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(ui::fg())
                                                    .child(language::text(
                                                        cx,
                                                        "session.chat.title",
                                                    )),
                                            )
                                            .child(
                                                // Botón de ajustes arriba a la derecha (S15).
                                                ActionButton::new("character-settings")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(Icon::new(IconName::Settings))
                                                    .tooltip(language::text(cx, "settings.title"))
                                                    .on_click(cx.listener(|_, _, _, cx| {
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .child(
                                        // Área de mensajes y capturas adjuntas.
                                        div().flex_1().min_h_0().p_2().gap_2().child(
                                            v_flex().gap_2()
                                                .when_some(capture_error, |d, error| {
                                                    let message = language::text(
                                                        cx,
                                                        "session.share.capture_failed",
                                                    )
                                                    .replace("{}", &error);
                                                    d.child(
                                                        h_flex()
                                                            .gap_2()
                                                            .items_center()
                                                            .child(
                                                                Icon::new(IconName::CircleX)
                                                                    .small()
                                                                    .text_color(ui::danger()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(ui::danger())
                                                                    .child(message),
                                                            ),
                                                    )
                                                })
                                                .when(!shots.is_empty(), |d| {
                                                    d.child(
                                                        v_flex()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(ui::muted())
                                                                    .child(language::text(
                                                                        cx,
                                                                        "session.share.attached",
                                                                    )),
                                                            )
                                                            .child(
                                                                h_flex().gap_2().children(
                                                                    shots.iter().enumerate().map(
                                                                        |(ix, image)| {
                                                                            super::image_tile(
                                                                                Some(image.clone()),
                                                                                rems(64. / 16.),
                                                                                rems(64. / 16.),
                                                                            )
                                                                            .debug_selector(
                                                                                move || {
                                                                                    format!(
                                                                                        "character-share-attachment-{ix}"
                                                                                    )
                                                                                },
                                                                            )
                                                                            .child(super::number_badge(ix + 1))
                                                                        },
                                                                    ),
                                                                ),
                                                            ),
                                                    )
                                                })
                                                .when(shots.is_empty(), |d| {
                                                    d.child(div().text_sm().text_color(ui::muted()).child(
                                                        language::text(cx, "session.chat.empty"),
                                                    ))
                                                }),
                                        ),
                                    )
                                    .child(
                                        // Campo del mensaje: el primer envío abre la pestaña del agente.
                                        div()
                                            .debug_selector(|| "character-composer".into())
                                            .w_full()
                                            .p_2()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(ui::border())
                                            .bg(ui::well())
                                            .child(Textarea::new(&composer).appearance(false)),
                                    ),
                            ),
                    )
                    .child(
                        // Barra isla inferior (S16).
                        div()
                            .w_full()
                            .h(px(ISLAND_HEIGHT))
                            .border_t_1()
                            .border_color(ui::border())
                            .bg(ui::panel())
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .p_2()
                            .child(
                                // Botón: micrófono (S13 - escucha continua con VAD).
                                ActionButton::new("character-mic")
                                    .small()
                                    .when(listening, |d| d.primary())
                                    .icon(Icon::new(IconName::Mic))
                                    .tooltip(if listening {
                                        language::text(cx, "session.island.mic_listening")
                                    } else {
                                        language::text(cx, "session.island.mic")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.listening = !this.listening;
                                        if this.listening {
                                            crate::features::waifu::set_listening(true);
                                            push_to_talk::start_listening();
                                        } else {
                                            crate::features::waifu::set_listening(false);
                                            push_to_talk::stop_listening();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                // Botón: subir imagen (S16).
                                ActionButton::new("character-image")
                                    .small()
                                    .secondary()
                                    .icon(Icon::new(IconName::Image))
                                    .tooltip(language::text(cx, "session.island.image"))
                                    .on_click(cx.listener(|_, _, _, cx| cx.notify())),
                            )
                            .child(
                                // Botón: mensaje/chat (S16).
                                ActionButton::new("character-message")
                                    .small()
                                    .primary()
                                    .icon(Icon::new(IconName::MessageSquare))
                                    .tooltip(language::text(cx, "session.island.message"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_character_message(window, cx)
                                    })),
                            )
                            .child(
                                // Botón: ajustes (S16).
                                ActionButton::new("character-settings-island")
                                    .small()
                                    .secondary()
                                    .icon(Icon::new(IconName::Settings))
                                    .tooltip(language::text(cx, "session.island.settings"))
                                    .on_click(cx.listener(|_, _, _, cx| cx.notify())),
                            )
                            .child(
                                // Botón: compartir pantalla (S16, S17).
                                ActionButton::new("character-share-screen")
                                    .small()
                                    .secondary()
                                    .icon(Icon::new(IconName::Monitor))
                                    .tooltip(language::text(cx, "session.island.share_screen"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let monitors = hyprland_monitors();
                                        let settings = crate::shared::themes::store_path();
                                        let output =
                                            resolve_screen_output(settings.as_deref(), &monitors);
                                        let captured =
                                            capture_screen_png(output.as_deref()).and_then(|bytes| {
                                                let name =
                                                    language::text(cx, "session.share.screenshot");
                                                attachments::Attachment::from_bytes(&name, bytes)
                                                    .map_err(|error| error.to_string())
                                            });
                                        match captured {
                                            Ok(image) => {
                                                attach_once(&mut this.attachments, image);
                                                this.capture_error = None;
                                                this.sharing_screen = true;
                                                this.show_sensitive_warning = true;
                                            }
                                            Err(error) => {
                                                this.capture_error = Some(error);
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    // Advertencia de datos sensibles (S11): se muestra al compartir pantalla.
                    .when(sharing, |d| {
                        d.child(
                            div()
                                .w_full()
                                .p_3()
                                .bg(ui::danger().opacity(0.1))
                                .border_1()
                                .border_color(ui::danger())
                                .rounded_lg()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .text_color(ui::danger())
                                                .small(),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(ui::fg())
                                                .child(language::text(
                                                    cx,
                                                    "session.share.sensitive_title",
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(ui::muted())
                                        .child(language::text(cx, "session.share.sensitive_hint")),
                                ),
                        )
                    }),
            )
    }
}

/// Output names Hyprland lists (`hyprctl monitors -j`), empty elsewhere.
fn hyprland_monitors() -> Vec<String> {
    use std::process::Stdio;

    let mut command = pi_rpc::command("hyprctl");
    command
        .args(["monitors", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let Some((true, text)) = pi_rpc::output_within(&mut command, std::time::Duration::from_secs(2))
    else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<serde_json::Value>>(&text)
        .unwrap_or_default()
        .iter()
        .filter_map(|monitor| monitor.get("name")?.as_str().map(str::to_string))
        .collect()
}

/// The monitor `screenOutput` in `settings.json` names, or the first monitor
/// Hyprland lists (the primary one) when the key is absent, blank or not text.
fn resolve_screen_output(settings: Option<&Path>, monitors: &[String]) -> Option<String> {
    let configured =
        settings.and_then(|path| crate::shared::themes::read_key(path, "screenOutput"));
    pick_screen_output(configured.as_ref(), monitors)
}

fn pick_screen_output(
    configured: Option<&serde_json::Value>,
    monitors: &[String],
) -> Option<String> {
    if let Some(output) = configured
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|output| !output.is_empty())
    {
        return Some(output.to_string());
    }
    monitors.first().cloned()
}

/// The saved PNG path in a `--screen --json` answer, or its error message.
fn screenshot_path(answer: &str) -> Result<String, String> {
    let answer = answer.trim();
    if answer.is_empty() {
        return Err("the screen tool gave no answer".into());
    }
    let value: serde_json::Value = serde_json::from_str(answer)
        .map_err(|error| format!("the screen tool gave no answer: {error}"))?;
    if let Some(path) = value
        .get("ok")
        .and_then(|ok| ok.get("path"))
        .and_then(serde_json::Value::as_str)
    {
        return Ok(path.to_string());
    }
    if let Some(message) = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(serde_json::Value::as_str)
    {
        return Err(message.to_string());
    }
    Err("the screen tool gave an unexpected answer".into())
}

/// One capture through the same CLI path the `screen` tool uses, returning
/// the PNG bytes. Never a stream or a loop.
fn capture_screen_png(output: Option<&str>) -> Result<Vec<u8>, String> {
    use std::process::Stdio;

    let exe = std::env::current_exe()
        .map_err(|error| format!("couldn't find this app's executable: {error}"))?;
    let mut request = serde_json::Map::new();
    request.insert("op".into(), serde_json::Value::from("screenshot"));
    if let Some(output) = output {
        request.insert("output".into(), serde_json::Value::from(output));
    }
    let request = serde_json::Value::Object(request).to_string();
    let mut command = pi_rpc::command(&exe);
    command
        .args(["--screen", "--json", &request])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let Some((_, answer)) = pi_rpc::output_within(&mut command, std::time::Duration::from_secs(12))
    else {
        return Err("screen capture timed out".into());
    };
    let path = screenshot_path(&answer)?;
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("couldn't read the captured screenshot: {error}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(bytes)
}

/// Keep one attachment per image: the same bytes already waiting are not
/// attached twice (as in the session composer's strip).
fn attach_once(
    attachments: &mut Vec<attachments::Attachment>,
    image: attachments::Attachment,
) -> bool {
    if attachments
        .iter()
        .any(|attachment| attachment.key == image.key)
    {
        return false;
    }
    attachments.push(image);
    true
}

/// The text of a first message from the character view: trimmed, and only
/// when there is text or at least one capture to send.
fn submission_text(text: &str, has_images: bool) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() || has_images).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        attach_once, attachments, resolve_screen_output, screenshot_path, submission_text,
    };
    use std::path::PathBuf;

    fn settings_file(tag: &str, body: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nova-character-main-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn screen_output_prefers_settings_and_defaults_to_the_first_monitor() {
        let monitors = vec!["DP-1".to_string(), "DP-2".to_string()];
        let configured = settings_file("configured", r#"{"screenOutput":"HDMI-A-1"}"#);
        assert_eq!(
            resolve_screen_output(Some(&configured), &monitors).as_deref(),
            Some("HDMI-A-1")
        );
        let spaced = settings_file("spaced", r#"{"screenOutput":"  DP-2  "}"#);
        assert_eq!(
            resolve_screen_output(Some(&spaced), &monitors).as_deref(),
            Some("DP-2")
        );
        let missing = settings_file("missing", r#"{"theme":"Studio"}"#);
        assert_eq!(
            resolve_screen_output(Some(&missing), &monitors).as_deref(),
            Some("DP-1")
        );
        let blank = settings_file("blank", r#"{"screenOutput":"   "}"#);
        assert_eq!(
            resolve_screen_output(Some(&blank), &monitors).as_deref(),
            Some("DP-1")
        );
        assert_eq!(
            resolve_screen_output(None, &monitors).as_deref(),
            Some("DP-1")
        );
        assert_eq!(resolve_screen_output(Some(&missing), &[]), None);
        for path in [configured, spaced, missing, blank] {
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn screenshot_answer_returns_the_path_or_the_error_message() {
        assert_eq!(
            screenshot_path(r#"{"ok":{"path":"/tmp/shot.png","width":2,"height":2}}"#).unwrap(),
            "/tmp/shot.png"
        );
        assert_eq!(
            screenshot_path(
                r#"{"error":{"kind":"failed","message":"wayland screenshot needs grim (install grim)"}}"#
            )
            .unwrap_err(),
            "wayland screenshot needs grim (install grim)"
        );
        assert!(screenshot_path("").is_err());
    }

    #[test]
    fn the_same_screenshot_bytes_are_attached_once() {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let mut attached = Vec::new();
        let first = attachments::Attachment::from_bytes("shot", PNG.to_vec()).unwrap();
        let same = attachments::Attachment::from_bytes("shot", PNG.to_vec()).unwrap();
        assert!(attach_once(&mut attached, first));
        assert!(!attach_once(&mut attached, same));
        assert_eq!(attached.len(), 1);
    }

    #[test]
    fn a_first_message_needs_text_or_a_capture_and_trims_its_text() {
        assert_eq!(submission_text("  ", false), None);
        assert_eq!(
            submission_text("  look at this  ", false).as_deref(),
            Some("look at this")
        );
        assert_eq!(submission_text("  ", true).as_deref(), Some(""));
        assert_eq!(submission_text("look", true).as_deref(), Some("look"));
    }
}
