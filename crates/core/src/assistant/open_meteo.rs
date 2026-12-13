//! Open-Meteo, keyless: the geocoding call that turns the configured city
//! into coordinates, and the forecast call that turns them into the compact
//! text the model reads.

use serde_json::Value;

use super::ENV_WEATHER_CITY;
use super::encode_component;

pub const GEOCODING_ENDPOINT: &str = "https://geocoding-api.open-meteo.com/v1/search";
pub const FORECAST_ENDPOINT: &str = "https://api.open-meteo.com/v1/forecast";
/// What `current` asks for: temperature, feels-like, humidity, wind and the
/// WMO code the text describes in words.
pub const CURRENT_FIELDS: &str =
    "temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code";
/// What `daily` asks for: the same code per day plus its extremes.
pub const DAILY_FIELDS: &str = "weather_code,temperature_2m_max,temperature_2m_min";
/// Today and the three days after it.
pub const FORECAST_DAYS: u8 = 4;

/// Why a weather payload could not become text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeteoError {
    /// The geocoding call found no place with that name.
    NotFound,
    /// A body that is not the JSON shape this module knows.
    Malformed,
}

/// One geocoded city.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub region: Option<String>,
    pub country: Option<String>,
    pub latitude: f64,
    pub longitude: f64,
}

impl Place {
    /// How the city is named in the text: `Santiago de Chile (Chile)`.
    pub fn label(&self) -> String {
        match self
            .country
            .as_deref()
            .filter(|country| !country.is_empty())
        {
            Some(country) => format!("{} ({country})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The geocoding request for a city name.
pub fn geocoding_url(city: &str) -> String {
    format!(
        "{GEOCODING_ENDPOINT}?name={}&count=1&language=es&format=json",
        encode_component(city)
    )
}

/// The first place in a geocoding response.
pub fn parse_geocoding(body: &str) -> Result<Place, MeteoError> {
    let json: Value = serde_json::from_str(body).map_err(|_| MeteoError::Malformed)?;
    let place = json
        .get("results")
        .and_then(Value::as_array)
        .and_then(|results| results.first())
        .ok_or(MeteoError::NotFound)?;
    let name = text(place, "name").ok_or(MeteoError::Malformed)?;
    let latitude = number(place, "latitude").ok_or(MeteoError::Malformed)?;
    let longitude = number(place, "longitude").ok_or(MeteoError::Malformed)?;
    Ok(Place {
        name,
        region: text(place, "admin1"),
        country: text(place, "country"),
        latitude,
        longitude,
    })
}

/// The forecast request for a place.
pub fn forecast_url(latitude: f64, longitude: f64) -> String {
    format!(
        "{FORECAST_ENDPOINT}?latitude={latitude:.4}&longitude={longitude:.4}\
         &current={CURRENT_FIELDS}&daily={DAILY_FIELDS}&timezone=auto&forecast_days={FORECAST_DAYS}"
    )
}

/// The forecast as the compact text the model reads.
pub fn render_forecast(body: &str, label: &str) -> Result<String, MeteoError> {
    let json: Value = serde_json::from_str(body).map_err(|_| MeteoError::Malformed)?;
    let current = json.get("current").ok_or(MeteoError::Malformed)?;
    let temperature = number(current, "temperature_2m").ok_or(MeteoError::Malformed)?;

    let mut now = format!("Clima en {label}: ahora {:.0} °C", whole(temperature));
    if let Some(feels) = number(current, "apparent_temperature") {
        now.push_str(&format!(" (sensación {:.0} °C)", whole(feels)));
    }
    if let Some(code) = current.get("weather_code").and_then(Value::as_i64) {
        now.push_str(", ");
        now.push_str(describe(code));
    }
    if let Some(wind) = number(current, "wind_speed_10m") {
        now.push_str(&format!(", viento {:.0} km/h", whole(wind)));
    }
    if let Some(humidity) = number(current, "relative_humidity_2m") {
        now.push_str(&format!(", humedad {:.0} %", whole(humidity)));
    }
    now.push('.');

    let mut lines = vec![now];
    let days = daily_rows(json.get("daily"));
    if let Some((_, high, low, code)) = days.first() {
        lines.push(format!(
            "Hoy: máxima {:.0} °C, mínima {:.0} °C, {}.",
            whole(*high),
            whole(*low),
            describe(*code)
        ));
        if days.len() > 1 {
            lines.push("Próximos días:".to_owned());
            for (day, high, low, code) in days.iter().skip(1) {
                lines.push(format!(
                    "- {day}: máxima {:.0} °C, mínima {:.0} °C, {}.",
                    whole(*high),
                    whole(*low),
                    describe(*code)
                ));
            }
        }
    }
    Ok(lines.join("\n"))
}

/// What the model reads when nobody configured a city.
pub fn not_configured() -> String {
    format!(
        "Clima: no hay ciudad configurada, así que no puedo consultarlo. Pídele al usuario que \
         defina {ENV_WEATHER_CITY} con su ciudad (por ejemplo {ENV_WEATHER_CITY}=Montevideo) y \
         vuelva a abrir Nova."
    )
}

/// What the model reads when the city does not geocode.
pub fn city_not_found(city: &str) -> String {
    format!(
        "Clima: Open-Meteo no encontró ninguna ciudad llamada «{city}». Pídele al usuario que \
         revise {ENV_WEATHER_CITY}."
    )
}

/// What the model reads when the payload is not the shape above.
pub fn malformed() -> String {
    "Clima: Open-Meteo devolvió una respuesta que no pude leer.".to_owned()
}

/// What the model reads when the service answers with an error status.
pub fn http_failed(status: u16) -> String {
    format!("Clima: Open-Meteo respondió HTTP {status}.")
}

/// What the model reads when the request never reached the service.
pub fn unreachable(detail: &str) -> String {
    format!("Clima: no pude conectarme con Open-Meteo ({detail}).")
}

/// The Spanish words for a WMO weather code.
pub fn describe(code: i64) -> &'static str {
    match code {
        0 => "despejado",
        1 => "mayormente despejado",
        2 => "parcialmente nublado",
        3 => "nublado",
        45 | 48 => "niebla",
        51 => "llovizna ligera",
        53 => "llovizna",
        55 => "llovizna intensa",
        56 | 57 => "llovizna helada",
        61 => "lluvia ligera",
        63 => "lluvia",
        65 => "lluvia intensa",
        66 | 67 => "lluvia helada",
        71 => "nieve ligera",
        73 => "nieve",
        75 => "nieve intensa",
        77 => "granos de nieve",
        80 => "chubascos ligeros",
        81 => "chubascos",
        82 => "chubascos fuertes",
        85 | 86 => "chubascos de nieve",
        95 => "tormenta",
        96 | 99 => "tormenta con granizo",
        _ => "sin datos",
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

/// Whole degrees and whole km/h: a spoken answer reads no decimals. Rounded
/// half away from zero, which `{:.0}` alone does not do.
fn whole(value: f64) -> f64 {
    value.round()
}

/// The `daily` block as rows of (date, high, low, code), in the service's own
/// order: today first, then the days after it.
fn daily_rows(daily: Option<&Value>) -> Vec<(String, f64, f64, i64)> {
    let Some(daily) = daily else {
        return Vec::new();
    };
    let dates = daily.get("time").and_then(Value::as_array);
    let highs = daily.get("temperature_2m_max").and_then(Value::as_array);
    let lows = daily.get("temperature_2m_min").and_then(Value::as_array);
    let codes = daily.get("weather_code").and_then(Value::as_array);
    let (Some(dates), Some(highs), Some(lows)) = (dates, highs, lows) else {
        return Vec::new();
    };
    let days = dates
        .len()
        .min(highs.len())
        .min(lows.len())
        .min(codes.map_or(usize::MAX, |codes| codes.len()))
        .min(usize::from(FORECAST_DAYS));
    (0..days)
        .filter_map(|index| {
            let date = dates[index].as_str()?.to_owned();
            let high = highs[index].as_f64()?;
            let low = lows[index].as_f64()?;
            let code = codes.and_then(|codes| codes[index].as_i64()).unwrap_or(-1);
            Some((date, high, low, code))
        })
        .collect()
}
