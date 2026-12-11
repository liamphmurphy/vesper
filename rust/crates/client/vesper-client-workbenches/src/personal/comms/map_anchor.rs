//! Portable routing-anchor resolution (4-tier cascade), virtual location filtering,
//! haversine distance, and greedy nearest-neighbor stop optimization (`MapAnchorLogic.swift`).

use serde::{Deserialize, Serialize};

pub const OUT_OF_TOWN_MILES: f64 = 50.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coord {
    pub lat: f64,
    pub lng: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAnchorOut {
    pub source: String,
    pub label: String,
    pub subtitle: String,
    pub coordinate: Option<Coord>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorEventInput {
    pub title: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub all_day: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorSavedPlaceInput {
    pub label: String,
    pub kind: String,
    pub location_title: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
    pub active_from: Option<String>,
    pub active_to: Option<String>,
}

/// Great-circle distance in miles between two WGS84 coordinates.
pub fn haversine_miles(a: Coord, b: Coord) -> f64 {
    const EARTH_RADIUS_MILES: f64 = 3958.7613;
    let d_lat = (b.lat - a.lat).to_radians();
    let d_lng = (b.lng - a.lng).to_radians();
    let lat1 = a.lat.to_radians();
    let lat2 = b.lat.to_radians();
    let h = (d_lat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (d_lng / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_MILES * h.clamp(0.0, 1.0).sqrt().asin()
}

/// Returns true if a location string looks like a virtual meeting link or non-geocodable room.
pub fn is_virtual_location(location: &str) -> bool {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    const VIRTUAL_TOKENS: &[&str] = &[
        "zoom.us",
        "zoom",
        "meet.google.com",
        "google meet",
        "teams.microsoft.com",
        "microsoft teams",
        "webex",
        "facetime",
        "discord.gg",
        "huddle",
        "slack",
        "whereby.com",
        "http://",
        "https://",
    ];
    VIRTUAL_TOKENS.iter().any(|tok| lower.contains(tok))
}

/// Returns true if an event looks like a hotel/lodging stay with coordinates.
pub fn is_lodging_event(event: &AnchorEventInput) -> bool {
    if event.location_lat.is_none() || event.location_lng.is_none() {
        return false;
    }
    let haystack = format!(
        "{} {} {}",
        event.title, event.location_title, event.location
    )
    .to_lowercase();
    const KEYWORDS: &[&str] = &[
        "hotel",
        "airbnb",
        "vrbo",
        "check-in",
        "check in",
        "stay at",
        "resort",
        "inn ",
        " inn",
        "suites",
        "motel",
        "marriott",
        "hilton",
        "hyatt",
        "kimpton",
        "westin",
        "sheraton",
        "fairmont",
        "four seasons",
        "ritz-carlton",
        "courtyard",
        "hampton",
    ];
    KEYWORDS.iter().any(|kw| haystack.contains(kw))
}

/// Resolves the starting routing anchor for a given day (`YYYY-MM-DD`) using the 4-tier cascade.
pub fn resolve_day_anchor(
    day_key: &str,
    is_today: bool,
    events: &[AnchorEventInput],
    saved_places: &[AnchorSavedPlaceInput],
    current_location: Option<Coord>,
) -> ResolvedAnchorOut {
    // Tier 1: Dated stay covering dayKey
    if let Some(stay) = saved_places.iter().find(|place| {
        if place.kind != "stay" {
            return false;
        }
        if let Some(from) = place.active_from.as_deref()
            && !from.is_empty()
            && day_key < from
        {
            return false;
        }
        if let Some(to) = place.active_to.as_deref()
            && !to.is_empty()
            && day_key > to
        {
            return false;
        }
        place.active_from.is_some() || place.active_to.is_some()
    }) {
        let sub = if stay.location_title.is_empty() {
            &stay.address
        } else {
            &stay.location_title
        };
        return ResolvedAnchorOut {
            source: "datedStay".to_string(),
            label: stay.label.clone(),
            subtitle: if sub.is_empty() {
                "Trip stay".to_string()
            } else {
                sub.clone()
            },
            coordinate: Some(Coord {
                lat: stay.lat,
                lng: stay.lng,
            }),
        };
    }

    // Tier 2: Auto-detected lodging event on calendar
    if let Some(lodging) = events.iter().find(|ev| is_lodging_event(ev))
        && let (Some(lat), Some(lng)) = (lodging.location_lat, lodging.location_lng)
    {
        let name = if lodging.location_title.is_empty() {
            &lodging.title
        } else {
            &lodging.location_title
        };
        return ResolvedAnchorOut {
            source: "calendarLodging".to_string(),
            label: name.clone(),
            subtitle: "From calendar stay".to_string(),
            coordinate: Some(Coord { lat, lng }),
        };
    }

    let physical_coords: Vec<Coord> = events
        .iter()
        .filter_map(|ev| {
            let (lat, lng) = (ev.location_lat?, ev.location_lng?);
            if is_virtual_location(&ev.location) {
                return None;
            }
            Some(Coord { lat, lng })
        })
        .collect();

    let home = saved_places.iter().find(|p| p.kind == "home");

    let is_out_of_town = if let Some(h) = home {
        let home_coord = Coord {
            lat: h.lat,
            lng: h.lng,
        };
        if physical_coords.is_empty() {
            is_today
                && current_location
                    .is_some_and(|cur| haversine_miles(home_coord, cur) > OUT_OF_TOWN_MILES)
        } else {
            let min_dist = physical_coords
                .iter()
                .map(|&c| haversine_miles(home_coord, c))
                .fold(f64::INFINITY, f64::min);
            min_dist > OUT_OF_TOWN_MILES
        }
    } else {
        false
    };

    // Tier 3: Out-of-town guardrail + Current Location for Today
    if is_out_of_town {
        if is_today && let Some(cur) = current_location {
            let near_events = physical_coords.is_empty()
                || physical_coords
                    .iter()
                    .map(|&c| haversine_miles(cur, c))
                    .fold(f64::INFINITY, f64::min)
                    <= OUT_OF_TOWN_MILES;
            if near_events {
                return ResolvedAnchorOut {
                    source: "currentLocation".to_string(),
                    label: "Current Location".to_string(),
                    subtitle: "Away from Home".to_string(),
                    coordinate: Some(cur),
                };
            }
        }
        return ResolvedAnchorOut {
            source: "firstStopOutOfTown".to_string(),
            label: "Start at Stop 1".to_string(),
            subtitle: "Out of town \u{00B7} Set hotel or origin".to_string(),
            coordinate: None,
        };
    }

    // Tier 4: Saved Home address
    if let Some(h) = home {
        let sub = if h.location_title.is_empty() {
            &h.address
        } else {
            &h.location_title
        };
        return ResolvedAnchorOut {
            source: "home".to_string(),
            label: if h.label.is_empty() {
                "Home".to_string()
            } else {
                h.label.clone()
            },
            subtitle: if sub.is_empty() {
                "Home anchor".to_string()
            } else {
                sub.clone()
            },
            coordinate: Some(Coord {
                lat: h.lat,
                lng: h.lng,
            }),
        };
    }

    // No Home configured yet
    if is_today && let Some(cur) = current_location {
        return ResolvedAnchorOut {
            source: "currentLocation".to_string(),
            label: "Current Location".to_string(),
            subtitle: "Set Home address to customize".to_string(),
            coordinate: Some(cur),
        };
    }
    ResolvedAnchorOut {
        source: "firstStopNoHome".to_string(),
        label: "Start at Stop 1".to_string(),
        subtitle: "Set Home address for departure times".to_string(),
        coordinate: None,
    }
}

/// Greedy nearest-neighbor ordering of stop indices from `origin` (or first stop).
pub fn optimize_stop_order(coords: &[Coord], origin: Option<Coord>) -> Vec<usize> {
    if coords.len() <= 2 {
        return (0..coords.len()).collect();
    }
    let mut remaining: Vec<usize> = (0..coords.len()).collect();
    let mut ordered = Vec::with_capacity(coords.len());
    let mut cursor = if let Some(orig) = origin {
        orig
    } else {
        let first_idx = remaining.remove(0);
        ordered.push(first_idx);
        match coords.get(first_idx).copied() {
            Some(c) => c,
            None => return ordered,
        }
    };

    while !remaining.is_empty() {
        let mut best_pos = 0usize;
        let mut best_dist = f64::MAX;
        for (pos, &orig_idx) in remaining.iter().enumerate() {
            if let Some(c) = coords.get(orig_idx).copied() {
                let d = haversine_miles(cursor, c);
                if d < best_dist {
                    best_dist = d;
                    best_pos = pos;
                }
            }
        }
        let next_idx = remaining.remove(best_pos);
        ordered.push(next_idx);
        if let Some(c) = coords.get(next_idx).copied() {
            cursor = c;
        }
    }
    ordered
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HaversineReq {
    a: Coord,
    b: Coord,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MilesRes {
    miles: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocationReq {
    location: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LodgingReq {
    event: AnchorEventInput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoolRes {
    value: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveAnchorReq {
    day_key: String,
    is_today: bool,
    events: Vec<AnchorEventInput>,
    saved_places: Vec<AnchorSavedPlaceInput>,
    current_location: Option<Coord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptimizeReq {
    coords: Vec<Coord>,
    origin: Option<Coord>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndicesRes {
    indices: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct PeMapCoordinate {
    pub lat: f64,
    pub lng: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeMapAnchorSource {
    DatedStay,
    CalendarLodging,
    CurrentLocation,
    Home,
    FirstStopOutOfTown,
    FirstStopNoHome,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeMapResolvedAnchor {
    pub source: PeMapAnchorSource,
    pub label: String,
    pub subtitle: String,
    pub coordinate: Option<PeMapCoordinate>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeMapAnchorEventInput {
    pub title: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub all_day: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeMapAnchorSavedPlaceInput {
    pub label: String,
    pub kind: String,
    pub location_title: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
    pub active_from: Option<String>,
    pub active_to: Option<String>,
}

impl From<PeMapCoordinate> for Coord {
    fn from(c: PeMapCoordinate) -> Self {
        Self {
            lat: c.lat,
            lng: c.lng,
        }
    }
}

impl From<Coord> for PeMapCoordinate {
    fn from(c: Coord) -> Self {
        Self {
            lat: c.lat,
            lng: c.lng,
        }
    }
}

impl From<PeMapAnchorEventInput> for AnchorEventInput {
    fn from(ev: PeMapAnchorEventInput) -> Self {
        Self {
            title: ev.title,
            location: ev.location,
            location_title: ev.location_title,
            location_lat: ev.location_lat,
            location_lng: ev.location_lng,
            all_day: ev.all_day,
        }
    }
}

impl From<PeMapAnchorSavedPlaceInput> for AnchorSavedPlaceInput {
    fn from(place: PeMapAnchorSavedPlaceInput) -> Self {
        Self {
            label: place.label,
            kind: place.kind,
            location_title: place.location_title,
            address: place.address,
            lat: place.lat,
            lng: place.lng,
            active_from: place.active_from,
            active_to: place.active_to,
        }
    }
}

fn anchor_source_from_str(s: &str) -> PeMapAnchorSource {
    match s {
        "datedStay" => PeMapAnchorSource::DatedStay,
        "calendarLodging" => PeMapAnchorSource::CalendarLodging,
        "currentLocation" => PeMapAnchorSource::CurrentLocation,
        "home" => PeMapAnchorSource::Home,
        "firstStopOutOfTown" => PeMapAnchorSource::FirstStopOutOfTown,
        _ => PeMapAnchorSource::FirstStopNoHome,
    }
}

#[uniffi::export]
pub fn pe_map_haversine_miles(a: PeMapCoordinate, b: PeMapCoordinate) -> f64 {
    if !a.lat.is_finite() || !a.lng.is_finite() || !b.lat.is_finite() || !b.lng.is_finite() {
        return 0.0;
    }
    haversine_miles(a.into(), b.into())
}

#[uniffi::export]
pub fn pe_map_is_virtual_location(location: String) -> bool {
    is_virtual_location(&location)
}

#[uniffi::export]
pub fn pe_map_is_lodging_event(event: PeMapAnchorEventInput) -> bool {
    let ev: AnchorEventInput = event.into();
    is_lodging_event(&ev)
}

#[uniffi::export]
pub fn pe_map_resolve_day_anchor(
    day_key: String,
    is_today: bool,
    events: Vec<PeMapAnchorEventInput>,
    saved_places: Vec<PeMapAnchorSavedPlaceInput>,
    current_location: Option<PeMapCoordinate>,
) -> PeMapResolvedAnchor {
    let evs: Vec<AnchorEventInput> = events.into_iter().map(Into::into).collect();
    let places: Vec<AnchorSavedPlaceInput> = saved_places.into_iter().map(Into::into).collect();
    let cur = current_location
        .filter(|c| c.lat.is_finite() && c.lng.is_finite())
        .map(Into::into);
    let out = resolve_day_anchor(&day_key, is_today, &evs, &places, cur);
    PeMapResolvedAnchor {
        source: anchor_source_from_str(&out.source),
        label: out.label,
        subtitle: out.subtitle,
        coordinate: out.coordinate.map(Into::into),
    }
}

#[uniffi::export]
pub fn pe_map_optimize_stop_order(
    coords: Vec<PeMapCoordinate>,
    origin: Option<PeMapCoordinate>,
) -> Vec<u32> {
    let cs: Vec<Coord> = coords
        .into_iter()
        .map(|c| Coord {
            lat: if c.lat.is_finite() { c.lat } else { 0.0 },
            lng: if c.lng.is_finite() { c.lng } else { 0.0 },
        })
        .collect();
    let orig = origin
        .filter(|c| c.lat.is_finite() && c.lng.is_finite())
        .map(Into::into);
    optimize_stop_order(&cs, orig)
        .into_iter()
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "map_anchor.haversine_miles" => {
            let req: HaversineReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let miles = haversine_miles(req.a, req.b);
            serde_json::to_string(&MilesRes { miles }).map_err(|e| e.to_string())
        }
        "map_anchor.is_virtual_location" => {
            let req: LocationReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let value = is_virtual_location(&req.location);
            serde_json::to_string(&BoolRes { value }).map_err(|e| e.to_string())
        }
        "map_anchor.is_lodging_event" => {
            let req: LodgingReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let value = is_lodging_event(&req.event);
            serde_json::to_string(&BoolRes { value }).map_err(|e| e.to_string())
        }
        "map_anchor.resolve_day_anchor" => {
            let req: ResolveAnchorReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = resolve_day_anchor(
                &req.day_key,
                req.is_today,
                &req.events,
                &req.saved_places,
                req.current_location,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "map_anchor.optimize_stop_order" => {
            let req: OptimizeReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let indices = optimize_stop_order(&req.coords, req.origin);
            serde_json::to_string(&IndicesRes { indices }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown map_anchor op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portland_home() -> AnchorSavedPlaceInput {
        AnchorSavedPlaceInput {
            label: "Home".to_string(),
            kind: "home".to_string(),
            location_title: "Pearl District".to_string(),
            address: "1100 NW Glisan St, Portland, OR".to_string(),
            lat: 45.5267,
            lng: -122.6821,
            active_from: None,
            active_to: None,
        }
    }

    fn seattle_hotel() -> AnchorSavedPlaceInput {
        AnchorSavedPlaceInput {
            label: "Hotel Monaco Seattle".to_string(),
            kind: "stay".to_string(),
            location_title: "Kimpton Hotel Monaco".to_string(),
            address: "1101 4th Ave, Seattle, WA".to_string(),
            lat: 47.6069,
            lng: -122.3336,
            active_from: Some("2026-12-12".to_string()),
            active_to: Some("2026-12-15".to_string()),
        }
    }

    #[test]
    fn four_tier_anchor_cascade() {
        let seattle_ev = AnchorEventInput {
            title: "Client Lunch".to_string(),
            location: "Seattle, WA".to_string(),
            location_title: String::new(),
            location_lat: Some(47.6097),
            location_lng: Some(-122.3331),
            all_day: false,
        };

        // Tier 1: Dated stay
        let t1 = resolve_day_anchor(
            "2026-12-13",
            false,
            std::slice::from_ref(&seattle_ev),
            &[portland_home(), seattle_hotel()],
            None,
        );
        assert_eq!(t1.source, "datedStay");
        assert_eq!(t1.label, "Hotel Monaco Seattle");

        // Tier 2: Calendar lodging
        let hotel_ev = AnchorEventInput {
            title: "Check-in: Kimpton Hotel Monaco".to_string(),
            location: "1101 4th Ave, Seattle, WA".to_string(),
            location_title: "Kimpton Hotel Monaco".to_string(),
            location_lat: Some(47.6069),
            location_lng: Some(-122.3336),
            all_day: true,
        };
        let t2 = resolve_day_anchor("2026-12-20", false, &[hotel_ev], &[portland_home()], None);
        assert_eq!(t2.source, "calendarLodging");

        // Tier 3: Out of town today with current location
        let cur = Coord {
            lat: 47.6101,
            lng: -122.3421,
        };
        let t3_today = resolve_day_anchor(
            "2026-12-22",
            true,
            std::slice::from_ref(&seattle_ev),
            &[portland_home()],
            Some(cur),
        );
        assert_eq!(t3_today.source, "currentLocation");
        assert_eq!(t3_today.coordinate, Some(cur));

        // Tier 3: Out of town future day
        let t3_future =
            resolve_day_anchor("2026-12-25", false, &[seattle_ev], &[portland_home()], None);
        assert_eq!(t3_future.source, "firstStopOutOfTown");
        assert!(t3_future.coordinate.is_none());

        // Tier 4: Local home
        let local_ev = AnchorEventInput {
            title: "Dentist".to_string(),
            location: "Portland, OR".to_string(),
            location_title: String::new(),
            location_lat: Some(45.5248),
            location_lng: Some(-122.6826),
            all_day: false,
        };
        let t4 = resolve_day_anchor("2026-12-05", true, &[local_ev], &[portland_home()], None);
        assert_eq!(t4.source, "home");
    }

    #[test]
    fn virtual_detection_and_stop_optimization() {
        assert!(is_virtual_location("https://zoom.us/j/123456"));
        assert!(is_virtual_location("Google Meet"));
        assert!(!is_virtual_location("345 SE Taylor St, Portland, OR"));

        let origin = Coord {
            lat: 45.52,
            lng: -122.68,
        };
        let coords = vec![
            Coord {
                lat: 45.60,
                lng: -122.60,
            },
            Coord {
                lat: 45.525,
                lng: -122.675,
            },
            Coord {
                lat: 45.55,
                lng: -122.65,
            },
        ];
        assert_eq!(optimize_stop_order(&coords, Some(origin)), vec![1, 2, 0]);
    }
}
