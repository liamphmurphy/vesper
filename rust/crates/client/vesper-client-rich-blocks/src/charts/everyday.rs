//! Conditions, results and upcoming games are dated snapshots supplied by the
//! reply. There is no background lookup of a user's location or team.
use super::{RbChartSpec, json::trimmed_string, parse_rb_chart};
use crate::RbError;
use serde_json::{Value, json};

fn required(v: &Value, key: &str) -> Result<String, RbError> {
    trimmed_string(v.get(key))
        .filter(|s| s.len() <= 200)
        .ok_or_else(|| RbError::invalid(format!("Include a short {key}.")))
}
pub struct Forecast {
    pub title: String,
    pub date: String,
    pub temperature: RbChartSpec,
    pub precipitation: RbChartSpec,
    pub conditions: Vec<Option<String>>,
}

pub fn forecast(source: &str) -> Result<Forecast, RbError> {
    let invalid = || {
        RbError::invalid(
            "Include 2–24 hourly temperatures and precipitation probabilities from 0 to 100.",
        )
    };
    let v: Value = serde_json::from_str(source).map_err(|_| invalid())?;
    let unit = match v["unit"].as_str() {
        Some("C" | "°C") => "°C",
        Some("F" | "°F") => "°F",
        _ => return Err(RbError::invalid("Use C or F.")),
    };
    let rows = v["hours"]
        .as_array()
        .filter(|a| (2..=24).contains(&a.len()))
        .ok_or_else(invalid)?;
    let mut times = vec![];
    let mut degrees = vec![];
    let mut rain = vec![];
    let mut conditions = vec![];
    for hour in rows {
        let time = required(hour, "time")?;
        if time.len() > 32 || times.contains(&time) {
            return Err(invalid());
        }
        times.push(time);
        conditions.push(trimmed_string(hour.get("condition")).filter(|s| s.len() <= 100));
        degrees.push(
            hour["temperature"]
                .as_f64()
                .filter(|n| (-200.0..=200.0).contains(n))
                .ok_or_else(invalid)?,
        );
        rain.push(
            hour["precipitation"]
                .as_f64()
                .filter(|n| (0.0..=100.0).contains(n))
                .ok_or_else(invalid)?,
        );
    }
    let chart = |title: &str, unit: &str, values: Vec<f64>| {
        parse_rb_chart(
        json!({"type":"line","y":{"unit":unit},"categories":times,"series":[{"name":title,"values":values}]}).to_string()
    )
    };
    Ok(Forecast {
        title: required(&v, "title")?,
        date: required(&v, "date")?,
        temperature: chart("Temperature", unit, degrees)?,
        precipitation: chart("Precipitation", "%", rain)?,
        conditions,
    })
}

pub struct Game {
    pub teams: [String; 2],
    pub scores: Option<[u64; 2]>,
    pub status: String,
}
pub struct Scoreboard {
    pub title: String,
    pub date: String,
    pub games: Vec<Game>,
}
pub fn scoreboard(source: &str) -> Result<Scoreboard, RbError> {
    let invalid = || {
        RbError::invalid("Include 1–12 games with two teams, a status and both scores or neither.")
    };
    let v: Value = serde_json::from_str(source).map_err(|_| invalid())?;
    let mut games = vec![];
    for game in v["games"]
        .as_array()
        .filter(|a| (1..=12).contains(&a.len()))
        .ok_or_else(invalid)?
    {
        let scores = match game.get("scores") {
            None | Some(Value::Null) => None,
            Some(pair) => {
                Some(serde_json::from_value::<[u64; 2]>(pair.clone()).map_err(|_| invalid())?)
            }
        };
        games.push(Game {
            teams: [required(game, "home")?, required(game, "away")?],
            scores,
            status: required(game, "status")?,
        });
    }
    Ok(Scoreboard {
        title: required(&v, "title")?,
        date: required(&v, "date")?,
        games,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forecast_keeps_units_separate_and_rejects_bad_samples() {
        let mut v = json!({"title":"Lake","date":"Tuesday · PDT","unit":"F","hours":[{"time":"10 AM","temperature":62,"precipitation":0},{"time":"11 AM","temperature":65,"precipitation":60}]});
        let f = forecast(&v.to_string()).unwrap();
        assert_eq!(f.temperature.y.unit.as_deref(), Some("°F"));
        assert_eq!(f.precipitation.y.unit.as_deref(), Some("%"));
        v["hours"][1]["precipitation"] = json!(101);
        assert!(forecast(&v.to_string()).is_err());
        v["hours"][1]["precipitation"] = Value::Null;
        assert!(forecast(&v.to_string()).is_err());
    }
    #[test]
    fn scheduled_game_is_not_a_tie() {
        let mut v = json!({"title":"League","date":"Sunday","games":[{"home":"West","away":"East","status":"5 pm"}]});
        assert!(
            scoreboard(&v.to_string()).unwrap().games[0]
                .scores
                .is_none()
        );
        v["games"][0]["scores"] = json!([0, 0]);
        assert_eq!(
            scoreboard(&v.to_string()).unwrap().games[0].scores,
            Some([0, 0])
        );
        v["games"][0]["scores"] = json!([1]);
        assert!(scoreboard(&v.to_string()).is_err());
    }
}
