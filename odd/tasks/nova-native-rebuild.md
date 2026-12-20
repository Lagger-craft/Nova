# Nova — app nativa reconstruida (fork de gentle-shell-gpui)

Nova es una app de escritorio nativa en Rust + GPUI que reconstruye el asistente
con waifu, conservando lo útil de Gentle Shell (proveedores de IA y planes,
Engram, historial, arquitectura de modelos, skills, MCP/LangCore Live2D) y
quitando lo sobrante (música con IA, juegos internos tipo torre). La UI/UX se
rehace para que el personaje viva dentro de la app, no en el navegador, tomando
como referencia visual las pantallas de Hahlia Studio (personaje centrado, chat
a la derecha, ajustes arriba a la derecha, fondo cambiante, barra de botones
tipo isla en la parte inferior).

## Specs

S1 — "la manera de registra las apis y planes que tiene gentle-shell" → conservar el registro de proveedores de IA y planes tal como Gentle Shell lo hace.
S2 — "engram hay que manternerlo" → conservar Engram como sistema de memoria.
S3 — "la manera de guardar el historial" → conservar el guardado de historial de conversaciones.
S4 — "la gestion de los modelos ya que tambien tiene una arquitectura por detras que permite que sea mas barato a la hora de hacer consultas y trabajar con modelos de IA de manera agentica" → conservar la arquitectura de gestión de modelos (consultas baratas, trabajo agentico).
S5 — "Tiene buenas skills que podrian ser util" → conservar las skills.
S6 — "Hay qye tratar de mantener los MCP ya que con eso esta conectado la infraestructura de langcore live2d que es de donde sale el personaje" → conservar MCP por su conexión con LangCore Live2D (origen del personaje).
S7 — "Pero hay opciones que no me sirven como el crear musica con IA" → quitar la creación de música con IA.
S8 — "los juegos que tiee internamente de al torre" → quitar los juegos internos (tipo torre).
S9 — "La apariencia hay que cambiarla ya que en vez de que el personaje se vea en el navegador debe de verse desde la misma app, por ende hay que reacer la UI y la UX" → cambiar la apariencia; rehacer UI y UX para que el personaje viva dentro de la app, no en el navegador.
S10 — "el mismo asistente sea capaz de buscar informacion de internet" → el asistente debe poder buscar información en internet.
S11 — "tenga la capacidad de visualizar la pantalla que uno escoga para evitar mostrar datos sensibles" → capacidad de capturar pantalla eligiendo qué pantalla/monitor mostrar (evitar datos sensibles).
S12 — "Que de una advertencia que al escoger el modelo de IA no tenga vision, ya que con eso no podra ver el monitor que uno quiere para poder hacer consultas visuales o hablar de lo que se esta viendo" → advertencia al elegir un modelo de IA sin visión (no podrá ver el monitor para consultas visuales).
S13 — "Hay que hacer una arquitectura para que permita tener el microfono prendido y ella misma detecte si le estoy hablando a ella o a otra persona.Ya que si estoy en una llamada con amigos debe de poder interpretar si le estoy pidiendo algo o estoy charlando con otras personas." → micrófono siempre encendido con VAD para distinguir si le habla al asistente o a otras personas (incluso en llamadas).
S14 — "Hay que agregar la opcion de poder realizar el voz a texto con una api aasi evitamos la carga del ordenador, pero tambien tiene que estar la opcion para seguir con voxtype de manera local." → opción de STT vía API (evita carga del ordenador) y opción de seguir con voxtype local (mantener).
S15 — Referencia visual (Image #1): personaje en el centro de la app, chat a la derecha, botón de ajustes arriba a la derecha, fondo cambiante en tiempo real que se guarde.
S16 — Referencia visual (Image #2): barra de botones tipo isla en la parte inferior con micrófono, subir imagen, mensaje/chat, ajustes y compartir pantalla.
S17 — Botón para compartir el monitor que el asistente pueda "ver", integrado en la isla de botones.
S18 — "Puedes verificar porque al abrir la app se abre con el fork de gentle-shell y no la app con interfaz propia" → al abrir la app debe verse la interfaz propia de Nova: `CharacterMainView` (personaje, chat del agente activo a la derecha, ajustes arriba a la derecha, isla inferior) en vez del chrome y los paneles del fork, y la ventana con identidad propia (`app_id` y `StartupWMClass` `dev.nova.gpui`) para no mezclarse con Gentle Shell en el dock.
S19 — "Hay que ir viendo el personaje 3d ya que ya que esta el mcp de longa2d-live" → el personaje Live2D real (vía el MCP langcore-live2d) se ve dentro de la app nativa, no solo frames 2D.
S20 — "Tambien hay que revisar que podemos usar para hablar con el asistente" → el usuario puede hablar con el asistente: micrófono con VAD/STT de entrada y TTS de salida.
S22 — "entonces hagamoslo en el config.toml asi es exclusivo de la app y no depende de mi escritrio": las claves de API (LLM y TTS ElevenLabs) se configuran en `~/.config/nova/config.toml`, sin depender de variables de entorno del escritorio ni recompilar.
S21 — "Hay que hacer alguna branch o carpeta en donde permita la descarga de la misma waifu y que quede instalado para que funcione al abrir el programa y ya el usuario si quiere la cambia mas adelante" → descarga automática de una waifu por defecto que queda instalada en la carpeta de datos de la app, funciona al abrir el programa, y el usuario puede cambiarla después desde ajustes.

## Allowed edit surfaces

crates/core/src/llm.rs
crates/core/src/voice/elevenlabs.rs
crates/app/src/features/voice/speech.rs
docs/features.md

## Tasks

| ID | Spec | Route | Commit |
|----|------|-------|--------|
| T16 | S22 | worker | c7555a62 — Claves de API en `~/.config/nova/config.toml`: los providers del LLM pueden declarar la clave inline y ElevenLabs la lee del mismo archivo; se migran las claves fuera de las variables de sesión.
| T1 | S1-S6 | inline | — Auditar qué conservar de Gentle Shell (providers, Engram, historial, modelos, skills, MCP) y qué descartar (música, juegos) |
| T2 | S7,S8 | inline | — Quitar música con IA y juegos internos (torre) del código y de las dependencias |
| T3 | S9,S15,S16 | worker | — Rehacer UI/UX: personaje centrado dentro de la app, chat a la derecha, ajustes arriba a la derecha, barra de botones tipo isla inferior |
| T4 | S10 | worker | — Agregar búsqueda de internet al asistente |
| T5 | S11,S17 | worker | — Captura/compartir pantalla con selección de monitor/ventana, advertencia de datos sensibles y botón en la isla |
| T6 | S12 | inline | — Advertencia al seleccionar modelo de IA sin visión |
| T7 | S13 | worker | — Micrófono siempre encendido con VAD: detectar si habla al asistente o a otros (incluso en llamadas) |
| T8 | S14 | worker | — STT vía API (opcional, sin carga local) + voxtype local (opcional, mantener) |
| T9 | S15 (fondo) | worker | — Fondo cambiante en tiempo real que se guarde (persistencia) |
| T10 | S1-S18 | inline | — Verificación final: build limpio, clippy, tests, locales |
| T11 | S9,S18 | worker | 8fa728f2 — Abrir la app muestra la interfaz propia: `CharacterMainView` como vista principal con el chat del agente activo y `app_id`/`StartupWMClass` propios (`dev.nova.gpui`) |
| T12 | S1-S18 | worker | 7247024b + 8fa728f2 — Dejar limpio el gate de compilación: los 10 errores de `cargo clippy --workspace --all-targets --locked -- -D warnings` del WIP (código muerto de música/setup, `manual_range_contains` en `voice/stt.rs:304`, `redundant closure` en `workspace/view.rs:1055`) |
| T13 | S21 | worker | 804f5ba8 + 56bc58f0 — Descarga e instalación por defecto de la waifu: pipeline que descarga el modelo a la carpeta de datos de la app, persiste la elección, carga al arrancar con placeholder si no hay modelo, y permite cambiarla en ajustes. |
| T14 | S19 | worker | 7fdbcad4 — Integración del personaje Live2D (MCP langcore-live2d) dentro de la vista nativa. |
| T15 | S20 | worker | — Bucle de voz completo: micrófono con VAD → STT (API o local) → respuesta del agente → TTS. |

## Log

L1 — "Puedes ayudarme hacer un plan para rehacer la app nativa para el proyecto. Hay cosas que me gustaría mantener como la manera de registra las apis y planes que tiene gentle-shell, engram hay que manternerlo. la manera de guardar el historial, ademas de la gestion delos modelos ya que tambien tiene una arquitectura por detras que permite que sea mas barato a la hora de hacer consultas y trabajar con modelos de IA de manera agentica. Tiene buenas skills que podrian ser util. Pero hay opciones que no me sirven como el crear musica con IA, los juegos que tiee internamente de al torre. La apariencia hay que cambiarla ya que en vez de que el personaje se vea en el navegador debe de verse desde la misma app, por ende hay que reacer la UI y la UX. Hay qye tratar de mantener los MCP ya que con eso esta conectado la infraestructura de langcore live2d que es de donde sale el personaje. Tambien hay que hacer el mismo asistente sea capaz de buscar informacion de internet y que tenga la capacidad de visualizar la pantalla que uno escoga para evitar mostrar datos sensibles. Que de una advertencia que al escoger el modelo de IA no tenga vision, ya que con eso no podra ver el monitor que uno quiere para poder hacer consultas visuales o hablar de lo que se esta viendo. Tambien hay que hacer una arquitectura para que permita tener el microfono prendido y ella misma detecte si le estoy hablando a ella o a otra persona.Ya que si estoy en una llamada con amigos debe de poder interpretar si le estoy pidiendo algo o estoy charlando con otras personas. Hay que agregar la opcion de poder realizar el voz a texto con una api aasi evitamos la carga del ordenador, pero tambien tiene que estar la opcion para seguir con voxtype de manera local."
L3 — "Puedes verificar porque al abrir la app se abre con el fork de gentle-shell y no la app con interfaz propia" · "Si porfa sigue con el plan"
L5 — "Da error al compialrla por mi cuenta"
L4 — Actualización del plan con referencias visuales (Image #1 y Image #2): personaje centrado en la app, chat a la derecha, botón de ajustes arriba a la derecha, fondo cambiante en tiempo real que se guarde, barra de botones tipo isla inferior (micrófono, subir imagen, mensaje, ajustes, compartir pantalla) y botón de compartir monitor para que el asistente pueda ver. Se agregan specs S15-S17 y tareas T3, T5, T9 actualizadas.
L6 — "Hay que ir viendo el personaje 3d ya que ya que esta el mcp de longa2d-live. Tambien hay que revisar que podemos usar para hablar con el asistente. Hay que hacer alguna branch o carpeta en donde permita la descarga de la misma waifu y que quede instalado para que funcione al abrir el programa y ya el usuario si quiere la cambia mas adelante."
L9 — "entonces hagamoslo en el config.toml asi es exclusivo de la app y no depende de mi escritrio" · "Podemos agregar el tts que es con elevanlabs Ya que tengo una api": las claves de API viven en `~/.config/nova/config.toml` (S22, T16).
L8 — Verificación de S18: `app_id` seguía en `dev.gentle-shell.gpui` (la ventana se mezclaba con Gentle Shell en el dock). Corregido a `dev.nova.gpui` en `app/mod.rs`, `packaging/linux/nova.desktop` y `crates/app/src/platform/desktop_entry/launcher-v1.desktop` (StartupWMClass).
L7 — Correcciones de la review nativa de T13 aplicadas y verificadas (fmt, clippy -D warnings, workspace tests, check-locales en verde) en 56bc58f0: guarda contra auto-copia, instalación atómica por staging + backup y URL de descarga HTTPS configurable. Fila de T14 documentada con su commit 7fdbcad4.
