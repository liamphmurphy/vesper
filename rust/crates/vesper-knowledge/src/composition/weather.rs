use super::{get, key, public_term};
use reqwest::Client;
use serde_json::Value;
use vesper_proto::composition::{Hour, Resource};

// Open-Meteo uses full admin1 names. Do not silently select the largest
// city when the person supplied a region (Portland, ME vs Portland, OR).
const STATES: &str = "AL Alabama|AK Alaska|AZ Arizona|AR Arkansas|CA California|CO Colorado|CT Connecticut|DE Delaware|DC District of Columbia|FL Florida|GA Georgia|HI Hawaii|ID Idaho|IL Illinois|IN Indiana|IA Iowa|KS Kansas|KY Kentucky|LA Louisiana|ME Maine|MD Maryland|MA Massachusetts|MI Michigan|MN Minnesota|MS Mississippi|MO Missouri|MT Montana|NE Nebraska|NV Nevada|NH New Hampshire|NJ New Jersey|NM New Mexico|NY New York|NC North Carolina|ND North Dakota|OH Ohio|OK Oklahoma|OR Oregon|PA Pennsylvania|RI Rhode Island|SC South Carolina|SD South Dakota|TN Tennessee|TX Texas|UT Utah|VT Vermont|VA Virginia|WA Washington|WV West Virginia|WI Wisconsin|WY Wyoming";
fn region(s: &str) -> String {
    STATES
        .split('|')
        .filter_map(|s| s.split_once(' '))
        .find(|(code, _)| code.eq_ignore_ascii_case(s))
        .map_or_else(|| key(s), |(_, name)| key(name))
}

fn address(location: &str) -> (&str, &str) {
    if let Some((city, state)) = location.split_once(',') {
        return (
            city.trim(),
            state.split(',').next().unwrap_or_default().trim(),
        );
    }
    for (i, _) in location.match_indices(' ') {
        let suffix = &location[i + 1..];
        if suffix.len() == 2 && region(suffix) != key(suffix) || is_state(suffix) {
            return (&location[..i], suffix);
        }
    }
    (location, "")
}

fn is_state(s: &str) -> bool {
    STATES
        .split('|')
        .filter_map(|v| v.split_once(' '))
        .any(|(_, name)| name.eq_ignore_ascii_case(s))
}

fn choose<'a>(data: &'a Value, city: &str, state: &str) -> Option<&'a Value> {
    data["results"].as_array()?.iter().find(|r| {
        let matches = |k: &str, target: &str| r[k].as_str().is_some_and(|v| key(v) == target);
        matches("name", &key(city))
            && (state.is_empty()
                || matches("admin1", &region(state))
                || matches("country", &key(state))
                || matches("country_code", &key(state)))
    })
}

pub(super) async fn forecast(
    client: &Client,
    question: &str,
    location: &str,
    unit: &str,
) -> Option<Resource> {
    let (city, state) = address(location.trim());
    if !public_term(question, city) {
        return None;
    }
    let data = get(
        client,
        "https://geocoding-api.open-meteo.com/v1/search",
        &[("name", city), ("count", "20"), ("language", "en")],
    )
    .await?;
    let r = choose(&data, city, state)?;
    let lat = r["latitude"].as_f64()?.to_string();
    let lon = r["longitude"].as_f64()?.to_string();
    let weather = get(
        client,
        "https://api.open-meteo.com/v1/forecast",
        &[
            ("latitude", &lat),
            ("longitude", &lon),
            ("timezone", "auto"),
            ("forecast_hours", "24"),
            (
                "hourly",
                "temperature_2m,precipitation_probability,weather_code",
            ),
        ],
    )
    .await?;
    let place = format!(
        "{}, {}",
        r["name"].as_str()?,
        r["admin1"].as_str().or_else(|| r["country"].as_str())?
    );
    let fahrenheit = match unit.to_ascii_lowercase().as_str() {
        "c" | "celsius" => false,
        "f" | "fahrenheit" => true,
        _ => r["country_code"] == "US",
    };
    let hours = hours(&weather["hourly"])?;
    Some(Resource::Forecast {
        place,
        zone: weather["timezone"].as_str()?.into(),
        hours,
        fahrenheit,
    })
}

fn hours(data: &Value) -> Option<Vec<Hour>> {
    let times = data["time"].as_array()?;
    if times.is_empty() {
        return None;
    }
    times
        .iter()
        .take(24)
        .enumerate()
        .map(|(i, t)| {
            let time = t.as_str()?;
            chrono::NaiveDateTime::parse_from_str(time, "%Y-%m-%dT%H:%M").ok()?;
            let celsius = data["temperature_2m"][i].as_f64()?;
            if !(-100.0..=70.).contains(&celsius) {
                return None;
            }
            let rain = data["precipitation_probability"][i]
                .as_u64()
                .filter(|&p| p <= 100)
                .map(|p| p as u8);
            let condition = match data["weather_code"][i].as_u64()? {
                0 => "Clear",
                1 => "Mostly clear",
                2 => "Partly cloudy",
                3 => "Overcast",
                45 | 48 => "Fog",
                51..=57 => "Drizzle",
                61..=67 => "Rain",
                71..=77 | 85 | 86 => "Snow",
                80..=82 => "Showers",
                95..=99 => "Thunderstorms",
                _ => "",
            };
            Some(Hour {
                time: time.into(),
                celsius,
                rain,
                condition: condition.into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_state_and_never_invents_missing_hours_or_rain() {
        let data = json!({"results":[{"name":"Portland","admin1":"Oregon"},{"name":"Portland","admin1":"Maine"}]});
        for (q, state) in [
            ("Portland oregon", "Oregon"),
            ("Portland, ME", "Maine"),
            ("Portland OR", "Oregon"),
        ] {
            let (city, part) = address(q);
            assert_eq!(choose(&data, city, part).unwrap()["admin1"], state);
        }
        assert!(choose(&data, "Portland", "WA").is_none());
        let mut h = json!({"time":["2026-01-01T23:00"],"temperature_2m":[0.0],"weather_code":[71]});
        assert_eq!(hours(&h).unwrap()[0].rain, None);
        h["time"] = json!(["2026-01-01T23:00", "2026-01-02T00:00"]);
        assert!(hours(&h).is_none());
    }
}
