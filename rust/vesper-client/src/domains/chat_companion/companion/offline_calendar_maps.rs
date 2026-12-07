//! Offline-first UTC cache windowing, client-side calendar event slicing, overlay sorting,
//! and saved-place location resolution (`CompanionOfflineCalendarMapsLogic.swift`).

use super::time::{
    add_months, civil_from_days, cmp_case_insensitive, days_from_civil, format_utc_midnight_iso,
    parse_rfc3339_epoch_secs, rfc3339_epoch_or_zero,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompAgendaRange {
    Day,
    Week,
    Upcoming,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompUtcWindow {
    pub start_epoch_secs: i64,
    pub end_epoch_secs: i64,
    pub start_iso: String,
    pub end_iso: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompEventSliceInput {
    pub id: String,
    pub title: String,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcCompSavedPlaceInput {
    pub label: String,
    pub kind: String,
    pub location_title: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcCompResolvedLocation {
    pub lat: f64,
    pub lng: f64,
    pub title: String,
    pub address: String,
    pub from_saved_place: bool,
}

#[uniffi::export]
pub fn cc_comp_agenda_range_label(range: CcCompAgendaRange) -> String {
    match range {
        CcCompAgendaRange::Day => "Day".to_string(),
        CcCompAgendaRange::Week => "Week".to_string(),
        CcCompAgendaRange::Upcoming => "Upcoming".to_string(),
    }
}

/// Deterministic 4-month UTC window `[monthStart - 1m, monthStart + 3m)` for offline cache keys.
#[uniffi::export]
pub fn cc_comp_offline_events_window_utc(reference_epoch_secs: f64) -> CcCompUtcWindow {
    let days = (reference_epoch_secs.floor() as i64).div_euclid(86_400);
    let (year, month, _) = civil_from_days(days);
    let (start_y, start_m) = add_months(year, month, -1);
    let (end_y, end_m) = add_months(year, month, 3);
    let start_epoch_secs = days_from_civil(start_y, start_m, 1) * 86_400;
    let end_epoch_secs = days_from_civil(end_y, end_m, 1) * 86_400;
    CcCompUtcWindow {
        start_epoch_secs,
        end_epoch_secs,
        start_iso: format_utc_midnight_iso(start_y, start_m, 1),
        end_iso: format_utc_midnight_iso(end_y, end_m, 1),
    }
}

/// Previous-month fallback UTC window for offline cache misses right after a month boundary.
#[uniffi::export]
pub fn cc_comp_previous_month_events_window_utc(reference_epoch_secs: f64) -> CcCompUtcWindow {
    let days = (reference_epoch_secs.floor() as i64).div_euclid(86_400);
    let (year, month, _) = civil_from_days(days);
    let (prev_y, prev_m) = add_months(year, month, -1);
    let prev_ref_secs = (days_from_civil(prev_y, prev_m, 1) * 86_400) as f64;
    cc_comp_offline_events_window_utc(prev_ref_secs)
}

/// Filters events overlapping `[window_start_epoch, window_end_epoch)` and returns their
/// sorted indices (all-day first, then start time ascending, then title case-insensitively).
#[uniffi::export]
pub fn cc_comp_filter_events_overlapping(
    events: Vec<CcCompEventSliceInput>,
    window_start_epoch: f64,
    window_end_epoch: f64,
) -> Vec<i64> {
    let mut matched: Vec<(usize, &CcCompEventSliceInput, f64)> = events
        .iter()
        .enumerate()
        .filter_map(|(idx, ev)| {
            let ev_start = parse_rfc3339_epoch_secs(&ev.start_at)?;
            let ev_end = match parse_rfc3339_epoch_secs(&ev.end_at) {
                Some(e) if e > ev_start => e,
                _ => ev_start + 1.0,
            };
            if ev_start < window_end_epoch && ev_end > window_start_epoch {
                Some((idx, ev, ev_start))
            } else {
                None
            }
        })
        .collect();

    matched.sort_by(|(_, lhs, lt), (_, rhs, rt)| {
        if lhs.all_day != rhs.all_day {
            return rhs.all_day.cmp(&lhs.all_day);
        }
        if lt != rt {
            return lt.partial_cmp(rt).unwrap_or(std::cmp::Ordering::Equal);
        }
        cmp_case_insensitive(&lhs.title, &rhs.title)
    });

    matched.into_iter().map(|(idx, _, _)| idx as i64).collect()
}

/// Sorts event overlay indices by start time ascending, title case-insensitively, then id.
#[uniffi::export]
pub fn cc_comp_sort_event_overlay_indices(events: Vec<CcCompEventSliceInput>) -> Vec<i64> {
    let mut indexed: Vec<(usize, &CcCompEventSliceInput, f64)> = events
        .iter()
        .enumerate()
        .map(|(idx, ev)| (idx, ev, rfc3339_epoch_or_zero(Some(&ev.start_at))))
        .collect();

    indexed.sort_by(|(_, lhs, lt), (_, rhs, rt)| {
        if lt != rt {
            return lt.partial_cmp(rt).unwrap_or(std::cmp::Ordering::Equal);
        }
        let cmp = cmp_case_insensitive(&lhs.title, &rhs.title);
        if cmp != std::cmp::Ordering::Equal {
            return cmp;
        }
        lhs.id.cmp(&rhs.id)
    });

    indexed.into_iter().map(|(idx, _, _)| idx as i64).collect()
}

/// Resolves map coordinates for a calendar event, falling back offline to an exact saved-place match.
#[uniffi::export]
pub fn cc_comp_resolve_event_location(
    event_title: String,
    location: String,
    location_title: String,
    location_lat: Option<f64>,
    location_lng: Option<f64>,
    is_virtual: bool,
    places: Vec<CcCompSavedPlaceInput>,
) -> Option<CcCompResolvedLocation> {
    if let (Some(lat), Some(lng)) = (location_lat, location_lng) {
        let title = location_title.trim();
        let address = location.trim();
        let resolved_title = if !title.is_empty() {
            title.to_string()
        } else if !address.is_empty() {
            address.to_string()
        } else {
            event_title
        };
        return Some(CcCompResolvedLocation {
            lat,
            lng,
            title: resolved_title,
            address: address.to_string(),
            from_saved_place: false,
        });
    }

    let raw_location = location.trim();
    if raw_location.is_empty() || is_virtual {
        return None;
    }

    let matched = exact_saved_place_match(raw_location, &places)?;
    let title = matched.location_title.trim();
    Some(CcCompResolvedLocation {
        lat: matched.lat,
        lng: matched.lng,
        title: if title.is_empty() {
            matched.label.clone()
        } else {
            title.to_string()
        },
        address: if matched.address.is_empty() {
            matched.label.clone()
        } else {
            matched.address.clone()
        },
        from_saved_place: true,
    })
}

fn exact_saved_place_match<'a>(
    raw_query: &str,
    places: &'a [CcCompSavedPlaceInput],
) -> Option<&'a CcCompSavedPlaceInput> {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    if (lower == "home" || lower == "my home")
        && let Some(p) = places.iter().find(|p| p.kind.eq_ignore_ascii_case("home"))
    {
        return Some(p);
    }
    if (lower == "work" || lower == "my work" || lower == "office")
        && let Some(p) = places.iter().find(|p| p.kind.eq_ignore_ascii_case("work"))
    {
        return Some(p);
    }
    if let Some(p) = places
        .iter()
        .find(|p| p.label.trim().to_lowercase() == lower)
    {
        return Some(p);
    }
    if let Some(p) = places
        .iter()
        .find(|p| !p.location_title.is_empty() && p.location_title.trim().to_lowercase() == lower)
    {
        return Some(p);
    }
    if let Some(p) = places
        .iter()
        .find(|p| !p.address.is_empty() && p.address.trim().to_lowercase() == lower)
    {
        return Some(p);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_utc_window_is_stable_within_month() {
        let d1 = parse_rfc3339_epoch_secs("2026-12-05T10:00:00Z").unwrap();
        let d2 = parse_rfc3339_epoch_secs("2026-12-28T22:00:00Z").unwrap();
        let w1 = cc_comp_offline_events_window_utc(d1);
        let w2 = cc_comp_offline_events_window_utc(d2);
        assert_eq!(w1, w2);
        assert_eq!(w1.start_iso, "2026-11-01T00:00:00Z");
        assert_eq!(w1.end_iso, "2027-03-01T00:00:00Z");

        let prev = cc_comp_previous_month_events_window_utc(d1);
        assert_eq!(prev.start_iso, "2026-10-01T00:00:00Z");
        assert_eq!(prev.end_iso, "2027-02-01T00:00:00Z");
    }

    #[test]
    fn filter_events_overlapping_and_sorting() {
        let events = vec![
            CcCompEventSliceInput {
                id: "1".to_string(),
                title: "Today".to_string(),
                start_at: "2026-12-05T15:00:00Z".to_string(),
                end_at: "2026-12-05T16:00:00Z".to_string(),
                all_day: false,
            },
            CcCompEventSliceInput {
                id: "2".to_string(),
                title: "Next Week".to_string(),
                start_at: "2026-12-12T15:00:00Z".to_string(),
                end_at: "2026-12-12T16:00:00Z".to_string(),
                all_day: false,
            },
            CcCompEventSliceInput {
                id: "3".to_string(),
                title: "Next Month".to_string(),
                start_at: "2027-01-10T15:00:00Z".to_string(),
                end_at: "2027-01-10T16:00:00Z".to_string(),
                all_day: false,
            },
        ];

        let day_start = parse_rfc3339_epoch_secs("2026-12-05T00:00:00Z").unwrap();
        let day_end = parse_rfc3339_epoch_secs("2026-12-06T00:00:00Z").unwrap();
        assert_eq!(
            cc_comp_filter_events_overlapping(events.clone(), day_start, day_end),
            vec![0]
        );

        let upcoming_end = parse_rfc3339_epoch_secs("2026-12-19T00:00:00Z").unwrap();
        assert_eq!(
            cc_comp_filter_events_overlapping(events, day_start, upcoming_end),
            vec![0, 1]
        );
    }

    #[test]
    fn resolve_location_matches_direct_coords_or_saved_place() {
        let places = vec![CcCompSavedPlaceInput {
            label: "Home".to_string(),
            kind: "home".to_string(),
            location_title: String::new(),
            address: "100 Oak St".to_string(),
            lat: 45.52,
            lng: -122.68,
        }];
        let resolved = cc_comp_resolve_event_location(
            "Coffee Walk".to_string(),
            "Home".to_string(),
            String::new(),
            None,
            None,
            false,
            places.clone(),
        )
        .unwrap();
        assert_eq!(resolved.lat, 45.52);
        assert_eq!(resolved.lng, -122.68);
        assert!(resolved.from_saved_place);

        assert!(
            cc_comp_resolve_event_location(
                "Zoom".to_string(),
                "https://zoom.us/j/123".to_string(),
                String::new(),
                None,
                None,
                true,
                places
            )
            .is_none()
        );
    }
}
