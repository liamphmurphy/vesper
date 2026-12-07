//! `itinerary`: a trip as days of timed items, each day with a map of what it pins.

use super::json::{self, Object};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbItinerary {
    pub title: Option<String>,
    pub days: Vec<RbItineraryDay>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbItineraryDay {
    /// The day's 1-based position as written, so dropping an empty day doesn't renumber the
    /// undated ones after it.
    pub number: i64,
    pub date: Option<String>,
    pub label: Option<String>,
    pub items: Vec<RbItineraryItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbItineraryItem {
    pub time: Option<String>,
    pub title: String,
    pub place: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub kind: RbItineraryKind,
    pub confirmation: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbItineraryKind {
    Flight,
    Train,
    Car,
    Stay,
    Food,
    Sight,
    Meeting,
    Other,
}

#[uniffi::export]
pub fn parse_rb_itinerary(source: String) -> Result<RbItinerary, RbError> {
    let obj = json::object(&source, "itinerary")?;
    let raws = json::objects(&obj, &["days"]);
    if raws.is_empty() {
        return Err(RbError::invalid("An itinerary block needs a days list."));
    }
    let days: Vec<_> = raws
        .into_iter()
        .enumerate()
        .filter_map(|(position, raw)| {
            let items: Vec<_> = json::objects(raw, &["items"])
                .into_iter()
                .filter_map(item)
                .collect();
            (!items.is_empty()).then(|| RbItineraryDay {
                number: position as i64 + 1,
                date: json::string(raw, &["date"]),
                label: json::string(raw, &["label", "title"]),
                items,
            })
        })
        .collect();
    if days.is_empty() {
        return Err(RbError::invalid(
            "None of this itinerary block's days has an item with a title.",
        ));
    }
    Ok(RbItinerary {
        title: json::string(&obj, &["title"]),
        days,
    })
}

fn item(o: &Object) -> Option<RbItineraryItem> {
    Some(RbItineraryItem {
        title: json::string(o, &["title"])?,
        time: json::text(o, &["time"]),
        place: json::string(o, &["place", "location"]),
        lat: json::number(o, &["lat", "latitude"]),
        lon: json::number(o, &["lon", "lng", "longitude"]),
        kind: kind(
            &json::string(o, &["kind", "type"])
                .unwrap_or_default()
                .to_lowercase(),
        ),
        confirmation: json::text(o, &["confirmation"]),
        note: json::string(o, &["note"]),
    })
}

fn kind(name: &str) -> RbItineraryKind {
    match name {
        "flight" => RbItineraryKind::Flight,
        "train" => RbItineraryKind::Train,
        "car" => RbItineraryKind::Car,
        "stay" => RbItineraryKind::Stay,
        "food" => RbItineraryKind::Food,
        "sight" => RbItineraryKind::Sight,
        "meeting" => RbItineraryKind::Meeting,
        _ => RbItineraryKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Lisbon long weekend","days":[{"date":"2027-03-12","label":"Arrive","items":[{"time":"14:05","title":"Land at LIS","kind":"flight","place":"Lisbon Airport","lat":38.7742,"lon":-9.1342,"confirmation":"QX7K2P"},{"time":"16:00","title":"Check in","kind":"stay","place":"Alfama","lat":38.7114,"lon":-9.1302}]},{"date":"2027-03-13","label":"Belém","items":[{"time":"10:00","title":"Jerónimos Monastery","kind":"sight","lat":38.6979,"lon":-9.2068},{"time":"13:00","title":"Lunch","kind":"food","note":"Somewhere without a queue"}]}]}"#;

    fn itinerary(code: &str) -> Result<RbItinerary, String> {
        parse_rb_itinerary(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = itinerary(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Lisbon long weekend"));
        assert_eq!(spec.days.len(), 2);
        assert_eq!(spec.days[0].date.as_deref(), Some("2027-03-12"));
        assert_eq!(spec.days[1].label.as_deref(), Some("Belém"));
        let kinds: Vec<_> = spec.days[0].items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [RbItineraryKind::Flight, RbItineraryKind::Stay]);
        let first = &spec.days[0].items[0];
        assert_eq!(first.confirmation.as_deref(), Some("QX7K2P"));
        assert_eq!(first.time.as_deref(), Some("14:05"));
        assert_eq!(first.place.as_deref(), Some("Lisbon Airport"));
        assert_eq!((first.lat, first.lon), (Some(38.7742), Some(-9.1342)));
        assert_eq!(spec.days[1].items[1].lat, None);
        assert_eq!(
            spec.days[1].items[1].note.as_deref(),
            Some("Somewhere without a queue")
        );
    }

    #[test]
    fn drops_untitled_items_and_empty_days() {
        let spec = itinerary(
            r#"{"days":[{"label":"Empty","items":[{"time":"9:00"}]},{"items":[{"title":"Walk","kind":"hike","lat":999,"lng":"0","confirmation":42}]}]}"#,
        )
        .unwrap();
        assert_eq!(spec.days.len(), 1);
        let day = &spec.days[0];
        assert_eq!(
            day.number, 2,
            "the dropped first day keeps the second its own number"
        );
        assert_eq!(day.items[0].kind, RbItineraryKind::Other);
        assert_eq!(
            (day.items[0].lat, day.items[0].lon),
            (Some(999.0), Some(0.0))
        );
        assert_eq!(day.items[0].confirmation.as_deref(), Some("42"));
        assert_eq!(
            itinerary(r#"{"title":"Trip"}"#).unwrap_err(),
            "An itinerary block needs a days list."
        );
        assert_eq!(
            itinerary(r#"{"days":[{"items":[]}]}"#).unwrap_err(),
            "None of this itinerary block's days has an item with a title."
        );
    }
}
