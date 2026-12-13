//! Tests for the assistant tools' pure logic. The fixtures are trimmed real
//! responses, fetched with `curl` while building this:
//! `https://geocoding-api.open-meteo.com/v1/search?name=Santiago&count=1&language=es&format=json`,
//! `https://api.open-meteo.com/v1/forecast?...` for Santiago and
//! `https://lite.duckduckgo.com/lite/?q=clima+en+santiago+de+chile` (and the
//! captcha wall the same host answers a non-browser user agent with).

use serde_json::json;

use super::duckduckgo::{self, SearchHit};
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
        system_prompt_with_clock("Eres Nova.", "Fecha y hora local del sistema: …"),
        "Eres Nova.\n\nFecha y hora local del sistema: …"
    );
    // An empty note leaves the configured personality exactly as it was.
    assert_eq!(system_prompt_with_clock("Eres Nova.", ""), "Eres Nova.");
    assert_eq!(
        system_prompt_with_clock("Eres Nova.\n", "Nota"),
        "Eres Nova.\n\nNota"
    );
}

#[test]
fn the_tool_specs_offer_the_weather_and_the_search() {
    let specs = tool_specs();
    assert_eq!(specs.len(), 2);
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
    assert!(
        text.contains("get_weather") && text.contains("web_search"),
        "{text}"
    );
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
