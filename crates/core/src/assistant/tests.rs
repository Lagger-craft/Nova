//! Tests for the assistant tools' pure logic. The fixtures are trimmed real
//! responses, fetched with `curl` while building this:
//! `https://geocoding-api.open-meteo.com/v1/search?name=Santiago&count=1&language=es&format=json`,
//! `https://api.open-meteo.com/v1/forecast?...` for Santiago and
//! `https://lite.duckduckgo.com/lite/?q=clima+en+santiago+de+chile` (and the
//! captcha wall the same host answers a non-browser user agent with).

use std::path::{Path, PathBuf};

use serde_json::json;

use super::duckduckgo::{self, SearchHit};
use super::launcher::{self, AppMatch, DesktopEntry};
use super::music::{self, IpcReply, LoadMode};
use super::open_meteo::{self, MeteoError, Place};
use super::*;

/// `curl 'https://geocoding-api.open-meteo.com/v1/search?name=Santiago&count=1&language=es&format=json'`
const GEOCODING_BODY: &str = r#"{"results":[{"id":3871336,"name":"Santiago de Chile","latitude":-33.45694,"longitude":-70.64827,"elevation":556.0,"feature_code":"PPLC","country_code":"CL","admin1_id":3873544,"admin2_id":3871332,"admin3_id":8261395,"timezone":"America/Santiago","population":4837295,"country_id":3895114,"country":"Chile","admin1":"Región Metropolitana de Santiago de Chile","admin2":"Santiago","admin3":"Santiago"}],"generationtime_ms":0.11086464}"#;

/// `curl 'https://api.open-meteo.com/v1/forecast?latitude=-33.4569&longitude=-70.6483&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=4'`
const FORECAST_BODY: &str = r#"{"latitude":-33.427067,"longitude":-70.64276,"generationtime_ms":0.5806684494018555,"utc_offset_seconds":-10800,"timezone":"America/Santiago","timezone_abbreviation":"GMT-3","elevation":549.0,"current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"°C","apparent_temperature":"°C","relative_humidity_2m":"%","wind_speed_10m":"km/h","weather_code":"wmo code"},"current":{"time":"2026-12-13T18:30","interval":900,"temperature_2m":18.2,"apparent_temperature":17.5,"relative_humidity_2m":60,"wind_speed_10m":4.7,"weather_code":51},"daily_units":{"time":"iso8601","weather_code":"wmo code","temperature_2m_max":"°C","temperature_2m_min":"°C"},"daily":{"time":["2026-12-13","2026-12-14","2026-12-15","2026-12-16"],"weather_code":[95,45,3,3],"temperature_2m_max":[18.5,25.3,29.9,28.0],"temperature_2m_min":[12.5,10.3,13.6,16.5]}}"#;

/// The results part of `https://lite.duckduckgo.com/lite/?q=clima+en+santiago+de+chile`,
/// cut down to its three shapes: two results with a snippet and one without.
const DDG_PAGE: &str = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01//EN">
<html><head><title>clima en santiago de chile at DuckDuckGo</title></head>
<body>
<tr>
  <td valign="top">1.&nbsp;</td>
  <td>
    <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.meteored.cl%2Ftiempo%2Den_Santiago%2Bde%2BChile%2DAmerica%2BSur%2DChile%2DRegion%2BMetropolitana%2Bde%2BSantiago%2DSCEL%2D1%2D18578.html&amp;rut=8646a9d37ac3c81a3f09894820ff36fb5b99421d5086b0d3eb30672227080ee3" class='result-link'>El Tiempo en Santiago de Chile 14 días - Meteored Chile</a>
  </td>
</tr>
<tr>
  <td>&nbsp;&nbsp;&nbsp;</td>
  <td class='result-snippet'>
    El Tiempo <b>en</b> <b>Santiago</b> <b>de</b> <b>Chile</b> - Pronóstico del tiempo a 14 días. Los datos sobre el Tiempo, temperatura, velocidad del viento, la humedad, la cota <b>de</b> nieve, presión, etc
  </td>
</tr>
<tr>
  <td>&nbsp;&nbsp;&nbsp;</td>
  <td>
    <span class='link-text'>www.meteored.cl/tiempo-en_Santiago+de+Chile-America+Sur-Chile-Region+Metropolitana+de+Santiago-SCEL-1-18578.html</span>
  </td>
</tr>
<tr>
  <td valign="top">2.&nbsp;</td>
  <td>
    <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.accuweather.com%2Fes%2Fcl%2Fsantiago%2F60449%2Fhourly%2Dweather%2Dforecast%2F60449&amp;rut=f3c20ee7a676ab020d4ac5929c8cb09e220a85962796756270e04be5b67192b5" class='result-link'>Tiempo cada hora en Santiago de Chile, Región Metropolitana de Santiago ...</a>
  </td>
</tr>
<tr>
  <td>&nbsp;&nbsp;&nbsp;</td>
  <td class='result-snippet'>
    Consiga la previsión local por hora para <b>Santiago</b> <b>de</b> <b>Chile</b>, Región Metropolitana <b>de</b> <b>Santiago</b>, <b>Chile</b>, incluida la temperatura, RealFeel y la probabilidad <b>de</b> precipitaciones. Todo lo que necesita ...
  </td>
</tr>
<tr>
  <td valign="top">3.&nbsp;</td>
  <td>
    <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.google.com%2F&amp;rut=1c350e395ae373b893a93547057f8646e48318cb444b8d797cdecb0eadd1c964" class='result-link'>Google</a>
  </td>
</tr>
<tr>
  <td>&nbsp;&nbsp;&nbsp;</td>
  <td>&nbsp;</td>
</tr>
</table>
</body></html>
"#;

/// The captcha wall `lite.duckduckgo.com` answers with (HTTP 202) once it
/// rate-limits a client, trimmed to its marker and title.
const DDG_CAPTCHA: &str = r#"<!DOCTYPE html><html><head><title>lite.duckduckgo.com</title></head>
<body>
  <center id="lite_wrapper">
    <iframe name="ifr" width="0" height="0" border="0" class="hidden"></iframe>
    <form id="challenge-form" action="//duckduckgo.com/anomaly.js?sv=lite&cc=sre&gk=d4cd0dabcf4caa22ad92fab40844c786" method="POST">
      <div class="anomaly-modal__mask">
        <div class="anomaly-modal__modal  is-ie" data-testid="anomaly-modal">
          <div class="anomaly-modal__title">Unfortunately, bots use DuckDuckGo too.</div>
          <div class="anomaly-modal__description">Please complete the following challenge to confirm this search was made by a human.</div>
          <div class="anomaly-modal__instructions">Select all squares containing a duck:</div>
        </div>
      </div>
    </form>
  </center>
</body></html>
"#;

#[test]
fn clock_formats_a_fixed_instant_in_local_time() {
    // 2026-12-13T18:30:00Z, a Sunday, in UTC-03:00 and in UTC.
    assert_eq!(
        clock_note(1_797_186_600, -10_800),
        "Fecha y hora local del sistema: domingo 13 de diciembre de 2026, 15:30 (UTC-03:00).\n\
         Responde las preguntas sobre la fecha o la hora con este dato; no las inventes."
    );
    assert_eq!(
        clock_note(1_797_186_600, 0),
        "Fecha y hora local del sistema: domingo 13 de diciembre de 2026, 18:30 (UTC+00:00).\n\
         Responde las preguntas sobre la fecha o la hora con este dato; no las inventes."
    );
}

#[test]
fn the_system_prompt_carries_the_clock_after_the_personality() {
    assert_eq!(
        system_prompt_with_clock("Eres Nova.", "Fecha y hora local del sistema: …", None),
        "Eres Nova.\n\nFecha y hora local del sistema: …"
    );
    // An empty note leaves the configured personality exactly as it was.
    assert_eq!(
        system_prompt_with_clock("Eres Nova.", "", None),
        "Eres Nova."
    );
    assert_eq!(
        system_prompt_with_clock("Eres Nova.\n", "Nota", None),
        "Eres Nova.\n\nNota"
    );
    // An empty taste note (or none) adds nothing: the prompt is byte-identical
    // to the one the two-part clock builder used to produce.
    assert_eq!(
        system_prompt_with_clock("Eres Nova.", "Fecha y hora local del sistema: …", Some("")),
        "Eres Nova.\n\nFecha y hora local del sistema: …"
    );
    assert_eq!(
        system_prompt_with_clock(
            "Eres Nova.",
            "Fecha y hora local del sistema: …",
            Some("  ")
        ),
        "Eres Nova.\n\nFecha y hora local del sistema: …"
    );
}

#[test]
fn the_machine_note_names_the_platform_and_the_rule() {
    assert_eq!(
        machine_note("Void Linux · x64", "estacion"),
        format!("Equipo donde corre Nova: Void Linux · x64 (hostname: estacion).\n{MACHINE_RULE}")
    );
    // No hostname: the platform alone, never a dangling label.
    assert_eq!(
        machine_note("Windows 11 · x64", ""),
        format!("Equipo donde corre Nova: Windows 11 · x64.\n{MACHINE_RULE}")
    );
    assert!(machine_note("macOS 15 · arm64", "").contains(MACHINE_RULE));
}

#[test]
fn the_system_prompt_appends_taste_and_music_guidance_as_a_section() {
    let prompt = system_prompt_with_clock(
        "Eres Nova.",
        "Fecha y hora local del sistema: …",
        Some(
            "Música reciente que puse (de la más vieja a la más reciente):\n- Daft Punk - One More Time (me gusta)",
        ),
    );
    assert!(
        prompt.starts_with(
            "Eres Nova.\n\nFecha y hora local del sistema: …\n\nMúsica reciente que puse"
        ),
        "{prompt}"
    );
    assert!(
        prompt.contains("Daft Punk - One More Time (me gusta)"),
        "{prompt}"
    );
    // The guidance tells the model to self-pick on open-ended requests and to
    // record taste with the new tool.
    assert!(prompt.contains("sin nombrar un género"), "{prompt}");
    assert!(prompt.contains("elige tú la pista"), "{prompt}");
    assert!(
        prompt.contains("diferente de lo que pusiste recientemente"),
        "{prompt}"
    );
    assert!(prompt.contains("prefiriendo lo que le gustó"), "{prompt}");
    assert!(prompt.contains("valoración negativa"), "{prompt}");
    assert!(prompt.contains("dile qué elegiste"), "{prompt}");
    assert!(prompt.contains("music_feedback"), "{prompt}");
    // The autonomy rule: decide alone, chain alternatives, and ask only for
    // installing software, high-risk/unknown actions, or the emergency.
    assert!(prompt.contains("decide tú"), "{prompt}");
    assert!(prompt.contains("encadena"), "{prompt}");
    assert!(prompt.contains("sin pedir permiso"), "{prompt}");
    assert!(prompt.contains("instalar software"), "{prompt}");
    assert!(prompt.contains("riesgo alto"), "{prompt}");
    assert!(prompt.contains("emergencia"), "{prompt}");
    assert!(prompt.contains("espera"), "{prompt}");
}

#[test]
fn the_tool_specs_offer_the_weather_the_search_the_music_and_the_launcher() {
    let specs = tool_specs();
    assert_eq!(specs.len(), 10);
    let names: Vec<&str> = specs
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, tool_names());

    let weather = &specs[0]["function"];
    assert_eq!(weather["name"], "get_weather");
    assert_eq!(weather["parameters"]["type"], "object");
    assert!(weather["parameters"].get("required").is_none(), "{weather}");

    let search = &specs[1]["function"];
    assert_eq!(search["name"], "web_search");
    assert_eq!(
        search["parameters"]["properties"]["query"]["type"],
        "string"
    );
    assert_eq!(search["parameters"]["required"], json!(["query"]));
}

#[test]
fn the_search_query_is_read_from_the_arguments() {
    assert_eq!(
        search_query(&json!({ "query": "  clima en Montevideo " })),
        Some("clima en Montevideo".into())
    );
    assert_eq!(search_query(&json!({})), None);
    assert_eq!(search_query(&json!({ "query": "   " })), None);
    assert_eq!(search_query(&json!({ "query": 7 })), None);
    // The parser keeps a malformed argument blob inspectable, not usable.
    assert_eq!(search_query(&json!({ "__raw__": "{\"query\"" })), None);
}

#[test]
fn the_weather_city_comes_from_its_variable_and_blank_means_unset() {
    assert_eq!(
        resolve_weather_city(|name| {
            assert_eq!(name, "NOVA_WEATHER_CITY");
            Some("  Montevideo ".into())
        }),
        Some("Montevideo".into())
    );
    assert_eq!(resolve_weather_city(|_| None), None);
    assert_eq!(resolve_weather_city(|_| Some("   ".into())), None);
}

#[test]
fn an_unknown_tool_names_the_ones_that_exist() {
    let text = unknown_tool("current_time");
    assert!(text.contains("current_time"), "{text}");
    for name in tool_names() {
        assert!(text.contains(name), "{text}");
    }
    assert!(text.contains(" y "), "{text}");
}

#[test]
fn url_components_are_percent_encoded_as_utf8() {
    assert_eq!(
        encode_component("Santiago de Chile"),
        "Santiago%20de%20Chile"
    );
    assert_eq!(
        encode_component("¿qué tal? & más/uno"),
        "%C2%BFqu%C3%A9%20tal%3F%20%26%20m%C3%A1s%2Funo"
    );
}

#[test]
fn the_geocoding_request_asks_for_one_place_in_spanish() {
    assert_eq!(
        open_meteo::geocoding_url("Santiago de Chile"),
        "https://geocoding-api.open-meteo.com/v1/search?name=Santiago%20de%20Chile&count=1&language=es&format=json"
    );
}

#[test]
fn the_geocoding_answer_becomes_a_place() {
    assert_eq!(
        open_meteo::parse_geocoding(GEOCODING_BODY),
        Ok(Place {
            name: "Santiago de Chile".into(),
            region: Some("Región Metropolitana de Santiago de Chile".into()),
            country: Some("Chile".into()),
            latitude: -33.45694,
            longitude: -70.64827,
        })
    );
    assert_eq!(
        open_meteo::parse_geocoding(GEOCODING_BODY).unwrap().label(),
        "Santiago de Chile (Chile)"
    );
    // No match: the service answers with no `results` at all.
    assert_eq!(
        open_meteo::parse_geocoding(r#"{"generationtime_ms":0.11}"#),
        Err(MeteoError::NotFound)
    );
    assert_eq!(
        open_meteo::parse_geocoding("<html>blocked</html>"),
        Err(MeteoError::Malformed)
    );
}

#[test]
fn the_forecast_request_asks_for_today_and_three_more_days() {
    assert_eq!(
        open_meteo::forecast_url(-33.45694, -70.64827),
        "https://api.open-meteo.com/v1/forecast?latitude=-33.4569&longitude=-70.6483\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code\
         &daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=4"
    );
}

#[test]
fn the_forecast_becomes_compact_spanish_text() {
    assert_eq!(
        open_meteo::render_forecast(FORECAST_BODY, "Santiago de Chile (Chile)"),
        Ok(concat!(
            "Clima en Santiago de Chile (Chile): ahora 18 °C (sensación 18 °C), llovizna ligera, viento 5 km/h, humedad 60 %.\n",
            "Hoy: máxima 19 °C, mínima 13 °C, tormenta.\n",
            "Próximos días:\n",
            "- 2026-12-14: máxima 25 °C, mínima 10 °C, niebla.\n",
            "- 2026-12-15: máxima 30 °C, mínima 14 °C, nublado.\n",
            "- 2026-12-16: máxima 28 °C, mínima 17 °C, nublado."
        )
        .to_owned())
    );
    // A body without a `current` block is not a forecast this module reads.
    assert_eq!(
        open_meteo::render_forecast("{}", "Montevideo (Uruguay)"),
        Err(MeteoError::Malformed)
    );
    assert_eq!(
        open_meteo::render_forecast("<html>", "Montevideo (Uruguay)"),
        Err(MeteoError::Malformed)
    );
}

#[test]
fn the_weather_text_always_names_the_setting() {
    assert!(
        open_meteo::not_configured().contains("NOVA_WEATHER_CITY"),
        "{}",
        open_meteo::not_configured()
    );
    assert!(
        open_meteo::city_not_found("Atlantis").contains("Atlantis"),
        "{}",
        open_meteo::city_not_found("Atlantis")
    );
    assert!(open_meteo::http_failed(500).contains("500"));
    assert!(open_meteo::unreachable("timed out").contains("timed out"));
    assert!(!open_meteo::malformed().is_empty());
}

#[test]
fn weather_codes_read_as_spanish_words() {
    assert_eq!(open_meteo::describe(0), "despejado");
    assert_eq!(open_meteo::describe(2), "parcialmente nublado");
    assert_eq!(open_meteo::describe(45), "niebla");
    assert_eq!(open_meteo::describe(51), "llovizna ligera");
    assert_eq!(open_meteo::describe(63), "lluvia");
    assert_eq!(open_meteo::describe(80), "chubascos ligeros");
    assert_eq!(open_meteo::describe(95), "tormenta");
    assert_eq!(open_meteo::describe(1234), "sin datos");
}

#[test]
fn the_search_request_asks_the_lite_endpoint() {
    assert_eq!(
        duckduckgo::search_url("clima en Santiago de Chile"),
        "https://lite.duckduckgo.com/lite/?q=clima%20en%20Santiago%20de%20Chile"
    );
}

#[test]
fn the_search_page_becomes_titles_links_and_snippets() {
    assert_eq!(
        duckduckgo::parse_results(DDG_PAGE),
        vec![
            SearchHit {
                title: "El Tiempo en Santiago de Chile 14 días - Meteored Chile".into(),
                url: "https://www.meteored.cl/tiempo-en_Santiago+de+Chile-America+Sur-Chile-Region+Metropolitana+de+Santiago-SCEL-1-18578.html".into(),
                snippet: "El Tiempo en Santiago de Chile - Pronóstico del tiempo a 14 días. Los datos sobre el Tiempo, temperatura, velocidad del viento, la humedad, la cota de nieve, presión, etc".into(),
            },
            SearchHit {
                title: "Tiempo cada hora en Santiago de Chile, Región Metropolitana de Santiago ...".into(),
                url: "https://www.accuweather.com/es/cl/santiago/60449/hourly-weather-forecast/60449".into(),
                snippet: "Consiga la previsión local por hora para Santiago de Chile, Región Metropolitana de Santiago, Chile, incluida la temperatura, RealFeel y la probabilidad de precipitaciones. Todo lo que necesita ...".into(),
            },
            // A result without a snippet keeps an empty one instead of the
            // next result's text.
            SearchHit {
                title: "Google".into(),
                url: "https://www.google.com/".into(),
                snippet: String::new(),
            },
        ]
    );
}

#[test]
fn the_captcha_wall_is_not_a_search_that_found_nothing() {
    assert!(duckduckgo::is_blocked(DDG_CAPTCHA));
    assert!(!duckduckgo::is_blocked(DDG_PAGE));
    assert!(duckduckgo::parse_results(DDG_CAPTCHA).is_empty());
    assert!(duckduckgo::blocked().contains("DuckDuckGo"));
    assert_ne!(duckduckgo::blocked(), duckduckgo::no_results("clima"));
}

#[test]
fn the_search_keeps_at_most_five_results() {
    let mut html = String::new();
    for index in 0..7 {
        html.push_str(&format!(
            "<tr><td><a rel=\"nofollow\" href=\"//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample{index}.test%2Fp&amp;rut=x\" class='result-link'>Resultado {index}</a></td></tr>\n\
             <tr><td class='result-snippet'>Fragmento {index}</td></tr>\n"
        ));
    }
    let hits = duckduckgo::parse_results(&html);
    assert_eq!(hits.len(), MAX_SEARCH_RESULTS);
    assert_eq!(hits[4].url, "https://example4.test/p");
}

#[test]
fn the_search_text_numbers_each_result_and_shortens_long_snippets() {
    let long = "a".repeat(400);
    let hits = [
        SearchHit {
            title: "Primero".into(),
            url: "https://uno.test/".into(),
            snippet: "Un fragmento".into(),
        },
        SearchHit {
            title: "Segundo".into(),
            url: "https://dos.test/".into(),
            snippet: long.clone(),
        },
    ];
    let text = duckduckgo::render_results("clima", &hits);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        &lines[..4],
        [
            "Resultados de DuckDuckGo para «clima»:",
            "1. Primero",
            "   https://uno.test/",
            "   Un fragmento",
        ]
    );
    assert_eq!(lines[4], "2. Segundo");
    let snippet = lines[6].trim();
    assert!(
        snippet.chars().count() <= 240,
        "{}",
        snippet.chars().count()
    );
    assert!(snippet.ends_with('…'), "{snippet}");
}

#[test]
fn the_search_text_says_why_it_has_nothing() {
    assert!(duckduckgo::no_results("clima").contains("clima"));
    assert!(duckduckgo::missing_query().contains("query"));
    assert!(duckduckgo::http_failed(429).contains("429"));
    assert!(duckduckgo::unreachable("timed out").contains("timed out"));
}

// ---- music (S3/T4): every fixture below is a line mpv v0.42.0 really sent --
//
// Captured from one detached instance launched exactly as `player_argv` does:
// `mpv --no-video --force-window=no --no-terminal --idle=no --volume=55
//  --ytdl-raw-options=yes-playlist= --input-ipc-server=/tmp/nova-t4/mpv-capture.sock
//  ytdl://ytsearch1:lofi hip hop`
// and then driven over its socket with `request_id` set, so each reply could
// be matched to its request while mpv's events streamed in between.

/// `{"command":["get_property","media-title"]}` while the search was playing.
const MPV_TITLE_REPLY: &str = r#"{"data":"lofi hip hop radio 📚 beats to relax/study to 2026-12-13 20:06","request_id":1,"error":"success"}"#;
/// The same title, as the model reads it.
const MPV_TITLE: &str = "lofi hip hop radio 📚 beats to relax/study to 2026-12-13 20:06";
/// `{"command":["get_property","pid"]}`: the instance answering.
const MPV_PID_REPLY: &str = r#"{"data":764873,"request_id":2,"error":"success"}"#;
/// `{"command":["get_property","path"]}`: a yt-dlp search resolves to the
/// video it picked, so `path` is not the media string that was loaded.
const MPV_PATH_REPLY: &str =
    r#"{"data":"https://www.youtube.com/watch?v=rFZHOHl-L8A","request_id":1,"error":"success"}"#;
/// `{"command":["loadfile","ytdl://ytsearch1:lofi hip hop radio","replace"]}`.
const MPV_LOADFILE_REPLY: &str =
    r#"{"data":{"playlist_entry_id":3},"request_id":6,"error":"success"}"#;
/// `{"command":["stop"]}`: mpv accepted it and, with `--idle=no`, exited 0.
const MPV_STOP_REPLY: &str = r#"{"data":null,"request_id":9,"error":"success"}"#;
/// `{"command":["playlist-next"]}` with one entry in the playlist.
const MPV_NEXT_FAILED_REPLY: &str = r#"{"request_id":8,"error":"error running command"}"#;
/// `{"command":["get_property","nonexistent-property"]}`.
const MPV_BAD_PROPERTY_REPLY: &str = r#"{"request_id":4,"error":"property not found"}"#;
/// `{"command":["bogus-command"]}`.
const MPV_BAD_COMMAND_REPLY: &str = r#"{"request_id":5,"error":"invalid parameter"}"#;
/// One of the events mpv sends on the same socket, between replies.
const MPV_EVENT: &str = r#"{"event":"end-file","reason":"redirect","playlist_entry_id":1,"playlist_insert_id":2,"playlist_insert_num_entries":1}"#;

#[test]
fn the_player_argv_is_one_detached_instance_on_a_socket() {
    assert_eq!(
        music::player_argv(
            Path::new("/run/user/1000/nova-mpv.sock"),
            &music::search_media("lofi hip hop"),
            music::DEFAULT_VOLUME,
        ),
        [
            "--no-video",
            "--force-window=no",
            "--no-terminal",
            "--idle=no",
            "--volume=55",
            "--ytdl-raw-options=yes-playlist=",
            "--input-ipc-server=/run/user/1000/nova-mpv.sock",
            "ytdl://ytsearch1:lofi hip hop",
        ]
    );
}

#[test]
fn the_launch_volume_is_one_option_and_lands_before_the_socket() {
    assert_eq!(music::ENV_MUSIC_VOLUME, "NOVA_MUSIC_VOLUME");
    assert_eq!(music::DEFAULT_VOLUME, 55.0);
    // Unset, blank and unusable all mean the user's default, never silence
    // and never a refused volume.
    assert_eq!(music::resolve_volume(|_| None), music::DEFAULT_VOLUME);
    assert_eq!(music::resolve_volume(|_| Some("   \t".into())), 55.0);
    assert_eq!(music::resolve_volume(|_| Some("alto".into())), 55.0);
    assert_eq!(music::resolve_volume(|_| Some("55%".into())), 55.0);
    assert_eq!(music::resolve_volume(|_| Some("NaN".into())), 55.0);
    assert_eq!(music::resolve_volume(|_| Some("inf".into())), 55.0);
    // A number is read trimmed and clamped to what mpv accepts: it refuses
    // anything above 130 instead of clamping it.
    assert_eq!(music::resolve_volume(|_| Some("80".into())), 80.0);
    assert_eq!(music::resolve_volume(|_| Some(" 80 ".into())), 80.0);
    assert_eq!(music::resolve_volume(|_| Some("40.5".into())), 40.5);
    assert_eq!(music::resolve_volume(|_| Some("200".into())), 130.0);
    assert_eq!(music::resolve_volume(|_| Some("-5".into())), 0.0);
    assert_eq!(
        music::resolve_volume(|name| {
            assert_eq!(name, "NOVA_MUSIC_VOLUME");
            Some("80".into())
        }),
        80.0
    );

    assert_eq!(music::volume_arg(55.0), "--volume=55");
    assert_eq!(music::volume_arg(80.0), "--volume=80");
    assert_eq!(music::volume_arg(40.5), "--volume=40.5");
    assert_eq!(music::volume_arg(200.0), "--volume=130");
    assert_eq!(music::volume_arg(-5.0), "--volume=0");
}

#[test]
fn a_playlist_url_is_asked_for_as_the_whole_playlist() {
    // mpv's yt-dlp hook does not expand a radio/autoplaylist URL by itself
    // (measured on v0.42.0: `playlist-count` stayed 1 and `playlist-next` was
    // refused): the raw option is what passes `--yes-playlist` down to yt-dlp.
    let url = "https://www.youtube.com/watch?v=6JpUu7ttpdI&list=RD6JpUu7ttpdI&start_radio=1";
    let argv = music::player_argv(
        Path::new("/run/user/1000/nova-mpv.sock"),
        &music::playlist_media(url),
        80.0,
    );
    assert_eq!(argv.len(), 8);
    assert_eq!(argv[4], "--volume=80");
    // One argument, one `key=value`: no shell ever splits it at the `=`.
    assert_eq!(argv[5], "--ytdl-raw-options=yes-playlist=");
    assert_eq!(argv[6], "--input-ipc-server=/run/user/1000/nova-mpv.sock");
    assert_eq!(argv[7], url);
}

#[test]
fn a_search_is_one_argv_element_and_never_shell_text() {
    // Quotes, a ñ, shell metacharacters: all of it stays inside the single
    // argument mpv receives, because no shell ever reads it.
    let query = "lofi ñandú \"mix\" 'x' $(touch /tmp/pwned); ls | grep -v nada";
    let media = music::search_media(query);
    assert_eq!(media, format!("ytdl://ytsearch1:{query}"));
    let argv = music::player_argv(Path::new("/tmp/nova-mpv.sock"), &media, 55.0);
    assert_eq!(argv.len(), 8);
    assert_eq!(argv[7], media);
    assert_eq!(argv[6], "--input-ipc-server=/tmp/nova-mpv.sock");
}

#[test]
fn a_playlist_url_is_handed_to_mpv_as_it_is() {
    assert_eq!(
        music::playlist_media("  https://www.youtube.com/playlist?list=PL123&x=a b  "),
        "https://www.youtube.com/playlist?list=PL123&x=a b"
    );
}

#[test]
fn the_socket_is_one_file_in_the_runtime_dir() {
    assert_eq!(
        music::socket_path(Path::new("/run/user/1000")),
        PathBuf::from("/run/user/1000/nova-mpv.sock")
    );
}

#[test]
fn the_ipc_requests_are_one_json_line_with_their_request_id() {
    assert_eq!(
        music::loadfile_request(3, "ytdl://ytsearch1:lofi", LoadMode::Replace),
        r#"{"command":["loadfile","ytdl://ytsearch1:lofi","replace"],"request_id":3}"#
    );
    assert_eq!(
        music::loadfile_request(4, "ytdl://ytsearch1:lofi", LoadMode::Append),
        r#"{"command":["loadfile","ytdl://ytsearch1:lofi","append"],"request_id":4}"#
    );
    assert_eq!(
        music::stop_request(5),
        r#"{"command":["stop"],"request_id":5}"#
    );
    assert_eq!(
        music::next_request(6),
        r#"{"command":["playlist-next"],"request_id":6}"#
    );
    assert_eq!(
        music::title_request(7),
        r#"{"command":["get_property","media-title"],"request_id":7}"#
    );
    assert_eq!(
        music::path_request(8),
        r#"{"command":["get_property","path"],"request_id":8}"#
    );
    // A newline or a quote in the media is JSON-escaped, never a second line.
    let escaped = music::loadfile_request(
        9,
        &music::search_media("uno \"dos\"\ntres"),
        LoadMode::Replace,
    );
    assert_eq!(escaped.lines().count(), 1);
    assert!(escaped.contains(r#"\"dos\""#), "{escaped}");
    assert!(escaped.contains(r#"\n"#), "{escaped}");
}

#[test]
fn the_replies_are_read_exactly_as_mpv_sent_them() {
    assert_eq!(
        music::parse_reply(MPV_TITLE_REPLY, 1),
        IpcReply::Ok(Some(json!(MPV_TITLE)))
    );
    assert_eq!(
        music::reply_text(&music::parse_reply(MPV_TITLE_REPLY, 1)),
        Some(MPV_TITLE.to_owned())
    );
    assert_eq!(
        music::parse_reply(MPV_LOADFILE_REPLY, 6),
        IpcReply::Ok(Some(json!({ "playlist_entry_id": 3 })))
    );
    // `stop` answers with `data: null`: a success that carries nothing.
    assert_eq!(music::parse_reply(MPV_STOP_REPLY, 9), IpcReply::Ok(None));
    assert_eq!(
        music::parse_reply(MPV_PID_REPLY, 2),
        IpcReply::Ok(Some(json!(764_873)))
    );
    assert_eq!(
        music::reply_text(&music::parse_reply(MPV_PATH_REPLY, 1)),
        Some("https://www.youtube.com/watch?v=rFZHOHl-L8A".to_owned())
    );
    // A number is not a title.
    assert_eq!(
        music::reply_text(&music::parse_reply(MPV_PID_REPLY, 2)),
        None
    );
    // Failures keep mpv's own words, so the sentence can repeat them.
    assert_eq!(
        music::parse_reply(MPV_BAD_PROPERTY_REPLY, 4),
        IpcReply::Failed("property not found".to_owned())
    );
    assert_eq!(
        music::parse_reply(MPV_BAD_COMMAND_REPLY, 5),
        IpcReply::Failed("invalid parameter".to_owned())
    );
    assert_eq!(
        music::parse_reply(MPV_NEXT_FAILED_REPLY, 8),
        IpcReply::Failed("error running command".to_owned())
    );
}

#[test]
fn events_and_other_requests_are_not_our_reply() {
    assert_eq!(music::parse_reply(MPV_EVENT, 1), IpcReply::Ignored);
    assert_eq!(music::parse_reply(MPV_TITLE_REPLY, 2), IpcReply::Ignored);
    assert_eq!(music::parse_reply(MPV_TITLE_REPLY, 0), IpcReply::Ignored);
    assert_eq!(music::parse_reply("", 1), IpcReply::Ignored);
    assert_eq!(music::parse_reply("no es json", 1), IpcReply::Ignored);
    assert_eq!(music::parse_reply("[]", 1), IpcReply::Ignored);
    assert_eq!(music::reply_text(&IpcReply::Ignored), None);
    assert_eq!(music::reply_text(&IpcReply::Ok(None)), None);
    assert_eq!(
        music::reply_text(&IpcReply::Ok(Some(json!("   ")))),
        None,
        "a blank title is no title"
    );
}

#[test]
fn only_a_resolved_title_is_worth_speaking() {
    // Until a search resolves, mpv reports the search string as the title and
    // the ytdl URL as the path (measured: 0.39s to 1.39s of a fresh spawn).
    assert_eq!(
        music::resolved_title(Some("ytsearch1:lofi hip hop".to_owned())),
        None
    );
    assert_eq!(
        music::resolved_title(Some("ytdl://ytsearch1:lofi hip hop".to_owned())),
        None
    );
    assert_eq!(
        music::resolved_title(Some(
            "https://www.youtube.com/watch?v=rFZHOHl-L8A".to_owned()
        )),
        None
    );
    assert_eq!(
        music::resolved_title(Some(MPV_TITLE.to_owned())),
        Some(MPV_TITLE.to_owned())
    );
    assert_eq!(music::resolved_title(None), None);
}

#[test]
fn a_bare_url_identifier_is_no_title_either() {
    // Measured live on the RD radio mix: while yt-dlp is still expanding the
    // URL (20-40 s), mpv's media-title is the URL without its scheme, so the
    // reply would say "ya está sonando «watch?v=6JpUu7ttpdI&list=RD…»".
    for url_ish in [
        "watch?v=6JpUu7ttpdI&list=RD6JpUu7ttpdI&start_radio=1",
        "watch%3Fv=6JpUu7ttpdI&list=RD6JpUu7ttpdI&start_radio=1",
        "youtu.be/6JpUu7ttpdI",
        "6JpUu7ttpdI&list=RD6JpUu7ttpdI&start_radio=1",
    ] {
        assert_eq!(
            music::resolved_title(Some(url_ish.to_owned())),
            None,
            "{url_ish}"
        );
    }
}

#[test]
fn a_title_that_merely_says_watch_is_still_a_title() {
    // The markers are the URL forms themselves, never the word "watch":
    // filtering by substring would eat real songs.
    for title in [
        "Watch Me (Whip/Nae Nae)",
        "Watch the Throne — Otis",
        "Someone is watching",
    ] {
        assert_eq!(
            music::resolved_title(Some(title.to_owned())),
            Some(title.to_owned()),
            "{title}"
        );
    }
}

#[test]
fn the_playlist_url_comes_from_its_variable_and_blank_means_unset() {
    assert_eq!(music::ENV_MUSIC_PLAYLIST, "NOVA_MUSIC_PLAYLIST");
    assert_eq!(
        music::resolve_playlist(|name| {
            assert_eq!(name, "NOVA_MUSIC_PLAYLIST");
            Some("  https://www.youtube.com/playlist?list=PL123  ".into())
        }),
        Some("https://www.youtube.com/playlist?list=PL123".into())
    );
    // Unset or blank: the tool says so instead of guessing a playlist.
    assert_eq!(music::resolve_playlist(|_| None), None);
    assert_eq!(music::resolve_playlist(|_| Some("   \t ".into())), None);
}

#[test]
fn the_music_tools_need_the_player_and_the_downloader() {
    assert!(music::player_available(
        |name| (name == "mpv").then(|| PathBuf::from("/usr/bin/mpv"))
    ));
    assert!(music::downloader_available(
        |name| (name == "yt-dlp").then(|| PathBuf::from("/home/quien/.local/bin/yt-dlp"))
    ));
    assert_eq!(music::PLAYER_PROGRAM, "mpv");
    assert_eq!(music::DOWNLOADER_PROGRAM, "yt-dlp");
    assert!(!music::player_available(|_| None));
    assert!(!music::downloader_available(|_| None));
}

#[test]
fn the_fallback_decision_prefers_browser_then_gentle_stream_then_emergency() {
    use music::FallbackStep;
    // mpv/yt-dlp unavailable or failed, browser available: browser first.
    assert_eq!(music::next_fallback(true, true), FallbackStep::Browser);
    assert_eq!(music::next_fallback(true, false), FallbackStep::Browser);
    // Browser unavailable: gentle-stream background music.
    assert_eq!(
        music::next_fallback(false, true),
        FallbackStep::GentleStream
    );
    // Everything down: the emergency text.
    assert_eq!(music::next_fallback(false, false), FallbackStep::Emergency);
}

#[test]
fn a_youtube_search_url_percent_encodes_the_query() {
    assert_eq!(
        music::youtube_search_url("lofi hip hop"),
        "https://www.youtube.com/results?search_query=lofi%20hip%20hop"
    );
    assert_eq!(
        music::youtube_search_url("  música ñandú & más  "),
        "https://www.youtube.com/results?search_query=m%C3%BAsica%20%C3%B1and%C3%BA%20%26%20m%C3%A1s"
    );
}

#[test]
fn the_fallback_texts_say_where_music_ended_up() {
    let browser = music::browser_fallback("lofi hip hop");
    assert!(
        browser.contains("abrí la búsqueda de YouTube en el navegador"),
        "{browser}"
    );
    assert!(browser.contains("lofi hip hop"), "{browser}");
    let gentle = music::gentle_stream_fallback(Some("Cafe Rain"));
    assert!(gentle.contains("gentle-stream"), "{gentle}");
    assert!(gentle.contains("Cafe Rain"), "{gentle}");
    let gentle_untitled = music::gentle_stream_fallback(None);
    assert!(
        gentle_untitled.contains("gentle-stream"),
        "{gentle_untitled}"
    );
    assert!(!gentle_untitled.contains("«»"), "{gentle_untitled}");
    let emergency = music::emergency();
    assert!(emergency.contains("espera"), "{emergency}");
    assert!(emergency.contains("reintentar"), "{emergency}");
    assert!(
        emergency.contains("mpv") && emergency.contains("yt-dlp"),
        "{emergency}"
    );
    // Missing tools are not a dead-end that tells the model to ask for an
    // install; the install hint belongs to the emergency text.
    assert!(
        !music::player_missing().contains("Pídele"),
        "{}",
        music::player_missing()
    );
    assert!(
        !music::downloader_missing().contains("Pídele"),
        "{}",
        music::downloader_missing()
    );
    assert!(music::player_missing().contains("mpv"));
    assert!(music::downloader_missing().contains("yt-dlp"));
}

#[test]
fn the_music_texts_say_what_happened() {
    assert!(music::started(MPV_TITLE).contains(&format!("«{MPV_TITLE}»")));
    assert!(music::started_unconfirmed("«lofi hip hop»").contains("«lofi hip hop»"));
    assert_ne!(music::started("x"), music::started_unconfirmed("x"));
    assert!(music::already_playing(Some(MPV_TITLE)).contains(&format!("«{MPV_TITLE}»")));
    assert!(music::already_playing(None).contains("no la reinicié"));
    assert!(music::stopped(Some(MPV_TITLE)).contains(&format!("«{MPV_TITLE}»")));
    assert!(music::stopped(None).contains("detuve"));
    assert!(music::advanced(Some("otra pista")).contains("«otra pista»"));
    assert!(music::advanced(None).contains("siguiente"));
    assert!(music::no_next().contains("cola"));
    assert!(music::nothing_playing().contains("nada sonando"));
    assert!(music::playlist_not_configured().contains("NOVA_MUSIC_PLAYLIST"));
    assert!(music::player_missing().contains("mpv"));
    assert!(music::downloader_missing().contains("yt-dlp"));
    assert!(music::spawn_failed("permission denied").contains("permission denied"));
    assert!(music::timeout().contains("mpv"));
    assert!(music::missing_query().contains("query"));
    assert!(music::failed("invalid parameter").contains("invalid parameter"));
    // A blank title never becomes an empty pair of quotes.
    assert!(!music::started("").contains("«»"));
}

#[test]
fn the_music_tool_specs_are_one_query_three_without_arguments_the_volume_and_feedback() {
    let specs = music::tool_specs();
    assert_eq!(specs.len(), 6);
    let names: Vec<&str> = specs
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, music::TOOL_NAMES);
    assert_eq!(music::TOOL_PLAY_MUSIC, "play_music");
    let play_description = specs[0]["function"]["description"].as_str().unwrap();
    assert!(play_description.contains("navegador"), "{play_description}");
    assert!(
        play_description.contains("gentle-stream"),
        "{play_description}"
    );
    assert!(
        play_description.contains("sin pedir permiso"),
        "{play_description}"
    );
    assert!(
        play_description.contains("instalar software"),
        "{play_description}"
    );
    assert!(
        play_description.contains("riesgo alto"),
        "{play_description}"
    );
    assert!(
        play_description.contains("emergencia"),
        "{play_description}"
    );
    assert_eq!(
        specs[0]["function"]["parameters"]["required"],
        json!(["query"])
    );
    for spec in &specs[1..4] {
        assert_eq!(spec["function"]["parameters"]["type"], "object");
        assert!(
            spec["function"]["parameters"].get("required").is_none(),
            "{spec}"
        );
    }
    // One volume tool for every volume action, so the model's choice surface
    // stays as small as the other music tools'.
    let volume = &specs[4]["function"];
    assert_eq!(volume["name"], music::TOOL_MUSIC_VOLUME);
    assert_eq!(volume["parameters"]["required"], json!(["action"]));
    assert_eq!(
        volume["parameters"]["properties"]["action"]["enum"],
        json!(["up", "down", "set", "mute", "unmute", "status"])
    );
    assert_eq!(
        volume["parameters"]["properties"]["level"]["type"],
        "number"
    );
    // The feedback tool takes liked/disliked and an optional title.
    assert_eq!(music::TOOL_MUSIC_FEEDBACK, "music_feedback");
    let feedback = &specs[5]["function"];
    assert_eq!(feedback["name"], music::TOOL_MUSIC_FEEDBACK);
    assert_eq!(
        feedback["parameters"]["properties"]["feedback"]["enum"],
        json!(["liked", "disliked"])
    );
    assert_eq!(
        feedback["parameters"]["properties"]["title"]["type"],
        "string"
    );
    assert_eq!(feedback["parameters"]["required"], json!(["feedback"]));
    assert!(
        feedback["description"].as_str().unwrap().contains("gusta"),
        "{feedback}"
    );
}

#[test]
fn the_feedback_arguments_become_a_feedback_call() {
    use music::FeedbackCall;
    use music_history::Feedback;

    assert_eq!(
        music::feedback_call(&json!({ "feedback": "liked" })),
        FeedbackCall::Run {
            feedback: Feedback::Liked,
            title: None,
        }
    );
    assert_eq!(
        music::feedback_call(&json!({ "feedback": " DISLIKED ", "title": "  Artist - Song " })),
        FeedbackCall::Run {
            feedback: Feedback::Disliked,
            title: Some("Artist - Song".into()),
        }
    );
    assert_eq!(
        music::feedback_call(&json!({ "feedback": "liked", "title": "   " })),
        FeedbackCall::Run {
            feedback: Feedback::Liked,
            title: None,
        }
    );
    assert_eq!(music::feedback_call(&json!({})), FeedbackCall::Unknown);
    assert_eq!(
        music::feedback_call(&json!({ "feedback": "meh" })),
        FeedbackCall::Unknown
    );
}

#[test]
fn the_feedback_texts_say_what_was_recorded_or_why_not() {
    use music_history::Feedback;

    let liked = music::feedback_recorded(Feedback::Liked, Some("Daft Punk - One More Time"));
    let disliked = music::feedback_recorded(Feedback::Disliked, Some("Daft Punk - One More Time"));
    assert!(liked.contains("Daft Punk - One More Time"), "{liked}");
    assert!(liked.contains("te gusta"), "{liked}");
    assert!(disliked.contains("no te gusta"), "{disliked}");
    assert_ne!(liked, disliked);
    assert_ne!(
        music::feedback_recorded(Feedback::Liked, None),
        music::feedback_recorded(Feedback::Liked, Some("x"))
    );
    assert!(
        music::nothing_to_rate().contains("nada que valorar"),
        "{}",
        music::nothing_to_rate()
    );
    let unknown = music::feedback_unknown();
    assert!(
        unknown.contains("liked") && unknown.contains("disliked"),
        "{unknown}"
    );
    assert!(
        music::feedback_save_failed("denied").contains("denied"),
        "{}",
        music::feedback_save_failed("denied")
    );
}

// ---- local music: the folder play_music reads before searching online -----

fn local_track(name: &str) -> music::LocalTrack {
    music::LocalTrack {
        path: PathBuf::from(music::DEFAULT_LOCAL_DIR).join(name),
        name: name.to_owned(),
    }
}

#[test]
fn an_audio_file_is_what_the_local_scan_keeps() {
    assert!(music::is_audio_file(
        "3AM - ALBA (Video Oficial) [cm-ezE4URyg].opus"
    ));
    assert!(music::is_audio_file("12ROSAS - Mérida.M4A"));
    assert!(!music::is_audio_file("3AM - ALBA.png"));
    assert!(!music::is_audio_file("notes.txt"));
    assert!(!music::is_audio_file("no-extension"));
    assert!(!music::is_audio_file(".nomedia"));
}

#[test]
fn the_local_folder_is_the_env_override_or_the_default() {
    assert_eq!(music::ENV_MUSIC_LOCAL_DIR, "NOVA_MUSIC_LOCAL_DIR");
    assert_eq!(music::DEFAULT_LOCAL_DIR, "/mnt/externo/music");
    assert_eq!(
        music::resolve_local_dir(|_| None),
        PathBuf::from(music::DEFAULT_LOCAL_DIR)
    );
    assert_eq!(
        music::resolve_local_dir(
            |name| (name == music::ENV_MUSIC_LOCAL_DIR).then(|| "  /mnt/otra-musica ".to_owned())
        ),
        PathBuf::from("/mnt/otra-musica")
    );
    assert_eq!(
        music::resolve_local_dir(|_| Some("   ".to_owned())),
        PathBuf::from(music::DEFAULT_LOCAL_DIR)
    );
}

#[test]
fn a_query_plays_the_local_file_that_carries_every_word() {
    let tracks = vec![
        local_track("3AM - ALBA (Video Oficial) [cm-ezE4URyg].opus"),
        local_track("12ROSAS - Mérida (Videoclip Oficial).opus"),
    ];
    assert_eq!(
        music::local_lookup("3AM ALBA", &tracks, 0),
        music::LocalLookup::Match(0)
    );
    // The ask's own words never block a match.
    assert_eq!(
        music::local_lookup("el tema de 3am", &tracks, 0),
        music::LocalLookup::Match(0)
    );
    // Accents fold on both sides: the file says Mérida, the query need not.
    assert_eq!(
        music::local_lookup("merida", &tracks, 0),
        music::LocalLookup::Match(1)
    );
    // A word the folder does not have is the online search, never a guess.
    assert_eq!(
        music::local_lookup("3AM rosalia", &tracks, 0),
        music::LocalLookup::NoMatch
    );
    assert_eq!(
        music::local_lookup("lofi hip hop", &tracks, 0),
        music::LocalLookup::NoMatch
    );
}

#[test]
fn a_partial_match_with_a_strong_word_still_plays_local() {
    let tracks = vec![
        local_track(
            "Piter-G ｜ El inventor del beso (VIDEOCLIP YA DISPONIBLE EN EL CANAL) [h3krVQ9Fq1M].opus",
        ),
        local_track("Darling - ZeroTwo Amor y Caos ｜ Proyecto Isekai ｜ Trap [EpA6FqJLl5U].opus"),
    ];
    // The microphone mangles titles: only one word of the request survives
    // in the file's name, and that is enough when the survivor is a strong
    // one — these are the user's real requests, verbatim from the history.
    assert_eq!(
        music::local_lookup("Peter Heavey The Inventor of the Kiss", &tracks, 0),
        music::LocalLookup::Match(0)
    );
    assert_eq!(
        music::local_lookup("Darling in the FranXX OST battle action theme", &tracks, 0),
        music::LocalLookup::Match(1)
    );
    // Only short words surviving is coincidence, not resemblance: the
    // online search takes it.
    assert_eq!(
        music::local_lookup("net ring", &[local_track("net vibe.opus")], 0),
        music::LocalLookup::NoMatch
    );
    // The best cover wins: track 0 carries three of the four words.
    assert_eq!(
        music::local_lookup(
            "piter inventor beso rola",
            &[local_track("x.opus"), tracks[0].clone()],
            0
        ),
        music::LocalLookup::Match(1)
    );
}

#[test]
fn the_words_of_asking_which_folder_leave_a_pick_over_the_folder() {
    let tracks = vec![local_track("a.opus"), local_track("b.opus")];
    // "poné música de mi carpeta" folds to noise on every word: the folder
    // itself is the request, so a pick over it (seed 3 % 2 = 1).
    assert_eq!(
        music::local_lookup("poné música de mi carpeta", &tracks, 3),
        music::LocalLookup::Match(1)
    );
    assert_eq!(
        music::local_lookup("la música local", &tracks, 0),
        music::LocalLookup::Match(0)
    );
}

#[test]
fn a_query_without_track_words_is_a_pick_over_the_folder() {
    let tracks = vec![
        local_track("a.opus"),
        local_track("b.opus"),
        local_track("c.opus"),
    ];
    assert_eq!(
        music::local_lookup("mi música", &tracks, 0),
        music::LocalLookup::Match(0)
    );
    assert_eq!(
        music::local_lookup("mi música", &tracks, 2),
        music::LocalLookup::Match(2)
    );
    assert_eq!(
        music::local_lookup("pon algo", &tracks, 1),
        music::LocalLookup::Match(1)
    );
    // Nothing local at all: the caller searches online as it always did.
    assert_eq!(
        music::local_lookup("mi música", &[], 0),
        music::LocalLookup::NoMatch
    );
}

// ---- music volume (S4/T5): every fixture is a line mpv v0.42.0 really sent --
//
// Captured from one detached instance launched exactly as `player_argv` does:
// `mpv --no-video --force-window=no --no-terminal --idle=no
//  --input-ipc-server=/tmp/nova-vol/mpv-capture.sock ytdl://ytsearch1:lofi`,
// driven over its socket with `request_id` set (events skipped).

/// `{"command":["get_property","volume"]}` while the search was playing.
const MPV_VOLUME_REPLY: &str = r#"{"data":100.000000,"request_id":1,"error":"success"}"#;
/// The same property read back after `set_property volume 60`.
const MPV_VOLUME_60_REPLY: &str = r#"{"data":60.000000,"request_id":4,"error":"success"}"#;
/// `{"command":["set_property","volume",60]}`: accepted, and it carries no
/// `data` at all, exactly like `set_property mute`.
const MPV_SET_VOLUME_REPLY: &str = r#"{"request_id":3,"error":"success"}"#;
/// `{"command":["set_property","volume",150]}`: mpv refuses instead of
/// clamping (measured), which is why the builder clamps before sending.
const MPV_VOLUME_OVER_REPLY: &str =
    r#"{"request_id":7,"error":"unsupported format for accessing property"}"#;
/// `{"command":["get_property","mute"]}` before and after `set_property mute true`.
const MPV_MUTE_FALSE_REPLY: &str = r#"{"data":false,"request_id":13,"error":"success"}"#;
const MPV_MUTE_TRUE_REPLY: &str = r#"{"data":true,"request_id":15,"error":"success"}"#;

#[test]
fn the_volume_requests_are_one_json_line_with_their_request_id() {
    assert_eq!(
        music::volume_request(1, 60.0),
        r#"{"command":["set_property","volume",60],"request_id":1}"#
    );
    // A percent that is not whole is sent as it is.
    assert_eq!(
        music::volume_request(2, 50.5),
        r#"{"command":["set_property","volume",50.5],"request_id":2}"#
    );
    // mpv answers `unsupported format for accessing property` to 150 and to
    // any negative value, so the builder clamps to its usable range first.
    assert_eq!(
        music::volume_request(3, 150.0),
        r#"{"command":["set_property","volume",130],"request_id":3}"#
    );
    assert_eq!(
        music::volume_request(4, -10.0),
        r#"{"command":["set_property","volume",0],"request_id":4}"#
    );
    assert_eq!(
        music::get_volume_request(5),
        r#"{"command":["get_property","volume"],"request_id":5}"#
    );
    assert_eq!(
        music::mute_request(6, true),
        r#"{"command":["set_property","mute",true],"request_id":6}"#
    );
    assert_eq!(
        music::mute_request(7, false),
        r#"{"command":["set_property","mute",false],"request_id":7}"#
    );
    assert_eq!(
        music::mute_state_request(8),
        r#"{"command":["get_property","mute"],"request_id":8}"#
    );
}

#[test]
fn the_volume_is_clamped_before_it_reaches_the_player() {
    assert_eq!(music::MAX_VOLUME, 130.0);
    assert_eq!(music::clamp_volume(60.0), 60.0);
    assert_eq!(music::clamp_volume(0.0), 0.0);
    assert_eq!(music::clamp_volume(130.0), 130.0);
    assert_eq!(music::clamp_volume(150.0), 130.0);
    assert_eq!(music::clamp_volume(130.5), 130.0);
    assert_eq!(music::clamp_volume(-10.0), 0.0);
    assert_eq!(music::clamp_volume(50.5), 50.5);
    // A value no JSON number should have produced still cannot reach mpv.
    assert_eq!(music::clamp_volume(f64::NAN), 0.0);
    assert_eq!(music::clamp_volume(f64::INFINITY), 130.0);
}

#[test]
fn one_bare_step_is_fifteen_percent_and_never_leaves_the_range() {
    assert_eq!(music::VOLUME_STEP, 15.0);
    assert_eq!(music::stepped_volume(100.0, music::VOLUME_STEP), 115.0);
    assert_eq!(music::stepped_volume(120.0, music::VOLUME_STEP), 130.0);
    assert_eq!(music::stepped_volume(130.0, music::VOLUME_STEP), 130.0);
    assert_eq!(music::stepped_volume(5.0, -music::VOLUME_STEP), 0.0);
    assert_eq!(music::stepped_volume(20.0, -music::VOLUME_STEP), 5.0);
    assert_eq!(music::stepped_volume(0.0, -music::VOLUME_STEP), 0.0);
}

#[test]
fn a_volume_reply_is_read_as_a_number_and_a_mute_reply_as_a_flag() {
    assert_eq!(
        music::reply_volume(&music::parse_reply(MPV_VOLUME_REPLY, 1)),
        Some(100.0)
    );
    assert_eq!(
        music::reply_volume(&music::parse_reply(MPV_VOLUME_60_REPLY, 4)),
        Some(60.0)
    );
    // `set_property` answers with no `data` at all: a success that says
    // nothing, like `stop`.
    assert_eq!(
        music::parse_reply(MPV_SET_VOLUME_REPLY, 3),
        IpcReply::Ok(None)
    );
    assert_eq!(music::data_volume(Some(&json!(50.5))), Some(50.5));
    // A title is not a volume, and neither is a missing value.
    assert_eq!(
        music::reply_volume(&music::parse_reply(MPV_TITLE_REPLY, 1)),
        None
    );
    assert_eq!(music::reply_volume(&IpcReply::Ok(None)), None);
    assert_eq!(music::reply_volume(&IpcReply::Ignored), None);
    // mpv's own refusal keeps its words, so the sentence can repeat them.
    assert_eq!(
        music::parse_reply(MPV_VOLUME_OVER_REPLY, 7),
        IpcReply::Failed("unsupported format for accessing property".to_owned())
    );
    assert_eq!(
        music::parse_reply(MPV_MUTE_TRUE_REPLY, 15),
        IpcReply::Ok(Some(json!(true)))
    );
    assert_eq!(music::data_muted(Some(&json!(true))), Some(true));
    assert_eq!(
        music::parse_reply(MPV_MUTE_FALSE_REPLY, 13),
        IpcReply::Ok(Some(json!(false)))
    );
    assert_eq!(music::data_muted(Some(&json!(false))), Some(false));
    assert_eq!(music::data_muted(Some(&json!(1))), None);
    assert_eq!(music::data_muted(None), None);
}

#[test]
fn the_volume_arguments_become_one_action() {
    use music::{VolumeAction, VolumeCall};

    assert_eq!(
        music::volume_call(&json!({ "action": "up" })),
        VolumeCall::Run(VolumeAction::Up)
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "down" })),
        VolumeCall::Run(VolumeAction::Down)
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "mute" })),
        VolumeCall::Run(VolumeAction::Mute)
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "unmute" })),
        VolumeCall::Run(VolumeAction::Unmute)
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "status" })),
        VolumeCall::Run(VolumeAction::Status)
    );
    // The action is read forgivingly: trimmed, any case, a number or a
    // percent sign in the level a model may write.
    assert_eq!(
        music::volume_call(&json!({ "action": " UP " })),
        VolumeCall::Run(VolumeAction::Up)
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "set", "level": 60 })),
        VolumeCall::Run(VolumeAction::Set(60.0))
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "set", "level": 50.5 })),
        VolumeCall::Run(VolumeAction::Set(50.5))
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "set", "level": "60 %" })),
        VolumeCall::Run(VolumeAction::Set(60.0))
    );
    // `set` without a usable number is its own sentence, not a bad action.
    assert_eq!(
        music::volume_call(&json!({ "action": "set" })),
        VolumeCall::MissingLevel
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "set", "level": "alto" })),
        VolumeCall::MissingLevel
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "set", "level": true })),
        VolumeCall::MissingLevel
    );
    assert_eq!(
        music::volume_call(&json!({ "action": "subir" })),
        VolumeCall::Unknown
    );
    assert_eq!(music::volume_call(&json!({})), VolumeCall::Unknown);
    assert_eq!(
        music::volume_call(&json!({ "__raw__": "{\"action\"" })),
        VolumeCall::Unknown
    );
}

#[test]
fn the_volume_texts_say_the_number_that_was_really_set() {
    // The percent in the sentence is the clamped one, so the model starts the
    // next bare "sube"/"baja" from the truth.
    assert_eq!(music::volume_set(60.0), "Música: volumen al 60 %.");
    assert_eq!(music::volume_set(50.5), "Música: volumen al 50.5 %.");
    assert_eq!(music::volume_set(150.0), "Música: volumen al 130 %.");
    assert_eq!(music::volume_set(-10.0), "Música: volumen al 0 %.");
    assert!(music::muted().contains("silencio") || music::muted().contains("silencié"));
    assert_ne!(music::muted(), music::unmuted());
    assert!(music::unmuted().contains("silencio"));
    // Status: the volume, whether it is silenced, and the title when it has one.
    assert_eq!(
        music::volume_status(60.0, false, Some(MPV_TITLE)),
        format!("Música: «{MPV_TITLE}» suena al 60 %.")
    );
    assert_eq!(
        music::volume_status(40.0, true, Some(MPV_TITLE)),
        format!("Música: «{MPV_TITLE}» está al 40 %, en silencio.")
    );
    assert_eq!(
        music::volume_status(60.0, false, None),
        "Música: el volumen está al 60 %."
    );
    assert_eq!(
        music::volume_status(60.0, true, None),
        "Música: el volumen está al 60 %, en silencio."
    );
    // A blank title is no title at all.
    assert_eq!(
        music::volume_status(60.0, false, Some("  ")),
        "Música: el volumen está al 60 %."
    );
    assert!(music::volume_missing_level().contains("level"));
    let unknown = music::volume_unknown_action();
    for action in ["up", "down", "set", "mute", "unmute", "status"] {
        assert!(unknown.contains(action), "{unknown}");
    }
    assert!(music::volume_unreadable().contains("volumen"));
    // With nothing playing the volume tool says what the other music tools
    // say, so the model has one sentence for it.
    assert!(music::nothing_playing().contains("nada sonando"));
}

// ---- launcher (S1/S2/S4): desktop entries, app matching and URLs ---------

#[test]
fn launcher_tool_specs_take_an_app_name_and_a_url() {
    let specs = launcher::tool_specs();
    assert_eq!(specs.len(), 2);
    let names: Vec<&str> = specs
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, launcher::TOOL_NAMES);
    assert_eq!(launcher::TOOL_OPEN_APP, "open_app");
    assert_eq!(launcher::TOOL_OPEN_URL, "open_url");

    let open_app = &specs[0]["function"];
    assert_eq!(open_app["name"], "open_app");
    assert_eq!(
        open_app["parameters"]["properties"]["app"]["type"],
        "string"
    );
    assert_eq!(open_app["parameters"]["required"], json!(["app"]));

    let open_url = &specs[1]["function"];
    assert_eq!(open_url["name"], "open_url");
    let open_url_description = open_url["description"].as_str().unwrap();
    assert!(
        open_url_description.contains("música"),
        "{open_url_description}"
    );
    assert!(
        open_url_description.contains("YouTube"),
        "{open_url_description}"
    );
    assert!(
        open_url_description.contains("pregunta"),
        "{open_url_description}"
    );
    assert_eq!(
        open_url["parameters"]["properties"]["url"]["type"],
        "string"
    );
    assert_eq!(open_url["parameters"]["required"], json!(["url"]));

    // The names also appear in the full catalog, after the music tools.
    let all: Vec<&str> = tool_names().to_vec();
    assert_eq!(all.len(), 10);
    assert_eq!(&all[8..], &["open_app", "open_url"]);
}

#[test]
fn launcher_parses_the_main_desktop_entry_section() {
    let content = concat!(
        "# a comment\n",
        "[Desktop Entry]\n",
        "Type=Application\n",
        "Name=Firefox\n",
        "Name[es]=Navegador\n",
        "Exec=firefox %u\n",
        "NoDisplay=false\n",
        "Hidden=false\n",
        "\n",
        "[Desktop Action new-window]\n",
        "Name=Nueva ventana\n",
        "Exec=firefox --new-window\n",
    );
    let entry = launcher::desktop_entry(content).unwrap();
    assert_eq!(
        entry,
        DesktopEntry {
            name: "Firefox".into(),
            exec: Some("firefox %u".into()),
            no_display: false,
            hidden: false,
        }
    );
    assert!(entry.displays());

    // A `[Desktop Action …]` section before `[Desktop Entry]` must not hide
    // the real section, and its keys never replace the main ones.
    let reversed = concat!(
        "[Desktop Action private]\n",
        "Name=Private\n",
        "Exec=firefox --private-window\n",
        "[Desktop Entry]\n",
        "Name=Firefox\n",
        "Exec=firefox %u\n",
    );
    assert_eq!(launcher::desktop_entry(reversed).unwrap().name, "Firefox");

    // Flags are read as booleans; any other value is false.
    let hidden = launcher::desktop_entry(
        "[Desktop Entry]\nName=Oculta\nExec=oculta\nNoDisplay=true\nHidden=TRUE\n",
    )
    .unwrap();
    assert!(hidden.no_display && hidden.hidden);
    assert!(!hidden.displays());
    let shown = launcher::desktop_entry(
        "[Desktop Entry]\nName=Visible\nExec=visible\nNoDisplay=1\nHidden=yes\n",
    )
    .unwrap();
    assert!(!shown.no_display && !shown.hidden);
    assert!(shown.displays());

    // Not an application entry: no main section, or no Name.
    assert_eq!(
        launcher::desktop_entry("[Desktop Action x]\nName=X\n"),
        None
    );
    assert_eq!(
        launcher::desktop_entry("[Desktop Entry]\nExec=sin-nombre\n"),
        None
    );
    assert_eq!(launcher::desktop_entry(""), None);
}

#[test]
fn launcher_matches_apps_by_exact_word_prefix_and_substring() {
    let candidates = [
        ("firefox", "Firefox"),
        ("firefox-nightly", "Firefox Nightly"),
        ("terminal", "Terminal"),
        ("terminal-emulator", "Terminal Emulator"),
        ("foxit", "Foxit Reader"),
        ("videos", "Vídeos"),
        ("gimp", "GIMP"),
    ];

    // Exact beats word prefix, even with case differences.
    assert_eq!(
        launcher::match_app(&candidates, "FIREFOX"),
        AppMatch::Found(("firefox", "Firefox"))
    );
    assert_eq!(
        launcher::match_app(&candidates, "terminal"),
        AppMatch::Found(("terminal", "Terminal"))
    );

    // Word prefix beats substring: "fox" starts the word "Foxit", while
    // "Firefox" only contains it.
    assert_eq!(
        launcher::match_app(&candidates, "fox"),
        AppMatch::Found(("foxit", "Foxit Reader"))
    );

    // Substring alone still finds the app.
    let only_firefox = [("firefox", "Firefox")];
    assert_eq!(
        launcher::match_app(&only_firefox, "fox"),
        AppMatch::Found(("firefox", "Firefox"))
    );

    // Accents are ignored on both sides.
    assert_eq!(
        launcher::match_app(&candidates, "videos"),
        AppMatch::Found(("videos", "Vídeos"))
    );
    assert_eq!(
        launcher::match_app(&candidates, "VÍDEOS"),
        AppMatch::Found(("videos", "Vídeos"))
    );

    // A tie at the best rank is ambiguous, with the tied candidates.
    let tie = [
        ("editor-a", "Editor Norte"),
        ("editor-b", "Editor Sur"),
        ("other", "Otra Cosa"),
    ];
    assert_eq!(
        launcher::match_app(&tie, "editor"),
        AppMatch::Ambiguous(vec![
            ("editor-a", "Editor Norte"),
            ("editor-b", "Editor Sur"),
        ])
    );

    // No match, empty query and a substring that appears nowhere.
    assert_eq!(launcher::match_app(&candidates, "zzz"), AppMatch::None);
    assert_eq!(launcher::match_app(&candidates, "   "), AppMatch::None);
    assert_eq!(launcher::match_app(&[], "firefox"), AppMatch::None);
}

#[test]
fn launcher_arguments_are_read_trimmed_and_blank_is_missing() {
    assert_eq!(
        launcher::app_query(&json!({ "app": "  Firefox  " })),
        Some("Firefox".into())
    );
    assert_eq!(launcher::app_query(&json!({})), None);
    assert_eq!(launcher::app_query(&json!({ "app": "  " })), None);
    assert_eq!(launcher::app_query(&json!({ "app": 7 })), None);
    assert_eq!(
        launcher::url_argument(&json!({ "url": " https://example.com/a " })),
        Some("https://example.com/a".into())
    );
    assert_eq!(launcher::url_argument(&json!({})), None);
    assert_eq!(launcher::url_argument(&json!({ "url": "\t" })), None);
    assert_eq!(launcher::url_argument(&json!({ "url": false })), None);
}

#[test]
fn launcher_url_validator_allows_only_http_and_https() {
    for allowed in [
        "http://example.com",
        "https://example.com/a?b=c#d",
        "http://127.0.0.1:5173/",
        "https://es.wikipedia.org/wiki/Nova",
    ] {
        assert!(launcher::allowed_url(allowed), "{allowed}");
    }
    for rejected in [
        "",
        "   ",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,<h1>x</h1>",
        "ftp://example.com/file",
        "steam://run/123",
        "mailto:user@example.com",
        "https://",
        "http://",
        "--remote-debugging-port=9222",
        "https://example.com/a b",
        "https://exa\nmple.com",
        " https://example.com",
    ] {
        assert!(!launcher::allowed_url(rejected), "{rejected}");
    }
}

#[test]
fn launcher_texts_say_what_happened_in_spanish() {
    assert!(launcher::missing_app().contains("app"));
    assert!(launcher::missing_url().contains("url"));
    assert!(launcher::app_not_found("Zeppelin").contains("Zeppelin"));
    // No match lists nothing sensitive: the sentence names no installed app.
    let not_found = launcher::app_not_found("Zeppelin");
    assert!(!not_found.contains("Firefox"), "{not_found}");

    let ambiguous = launcher::app_ambiguous(
        "editor",
        &["Editor Norte", "Editor Sur", "Editor Oeste", "Editor Este"],
    );
    assert!(ambiguous.contains("Editor Norte"), "{ambiguous}");
    assert!(ambiguous.contains("Editor Sur"), "{ambiguous}");
    // Only the top candidates are named, not an endless list.
    assert!(!ambiguous.contains("Editor Este"), "{ambiguous}");

    let rejected = launcher::url_rejected();
    assert!(
        rejected.contains("http") && rejected.contains("https"),
        "{rejected}"
    );
    assert!(launcher::unsupported_platform().contains("plataforma"));
    assert!(launcher::app_opened("Firefox").contains("Firefox"));
    assert!(launcher::url_opened("https://example.com").contains("https://example.com"));
    assert!(launcher::spawn_failed("permission denied").contains("permission denied"));
}
