//! Vista principal del personaje integrado dentro de la app Nova.
//! Implementa S9, S15 y S16: personaje centrado, chat a la derecha,
//! botón de ajustes arriba a la derecha, fondo cambiante y barra isla
//! inferior con micrófono, subir imagen, mensaje, ajustes y compartir pantalla.
//! También S11: advertencia de datos sensibles al compartir pantalla.
//! Y S13: micrófono siempre encendido con detección de voz (VAD).

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::voice::push_to_talk;
use crate::features::waifu::CharacterView;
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
}

impl CharacterMainView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let character = cx.new(|_cx| CharacterView::new());
        Self {
            character,
            sharing_screen: false,
            show_sensitive_warning: false,
            listening: false,
            wallpaper: None,
            wallpaper_path: None,
        }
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Fondo cambiante (S15): color de fondo de la ventana, o el fondo
        // personalizado de Ajustes cuando hay uno elegido.
        self.refresh_wallpaper(cx);
        let wallpaper = self.wallpaper.clone();
        let sharing = self.sharing_screen;
        let listening = self.listening;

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
                                        // Área de mensajes.
                                        div().flex_1().min_h_0().p_2().gap_2().child(
                                            v_flex().gap_2().child(
                                                div().text_sm().text_color(ui::muted()).child(
                                                    language::text(cx, "session.chat.empty"),
                                                ),
                                            ),
                                        ),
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
                                    .on_click(cx.listener(|_, _, _, cx| cx.notify())),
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
                                        this.sharing_screen = !this.sharing_screen;
                                        this.show_sensitive_warning = true;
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
