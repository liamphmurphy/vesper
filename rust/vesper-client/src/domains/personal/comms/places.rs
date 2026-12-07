//! Portable saved-place matching, ranking, and display helpers (`SavedPlacesAPI.swift`).

use serde::{Deserialize, Serialize};

pub fn kind_priority(kind: &str) -> i64 {
    match kind.to_lowercase().as_str() {
        "home" => 0,
        "work" => 1,
        "stay" => 2,
        _ => 3,
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind.to_lowercase().as_str() {
        "home" => "Home",
        "work" => "Work",
        "stay" => "Trip Stay",
        _ => "Favorite",
    }
}

pub fn kind_symbol(kind: &str) -> &'static str {
    match kind.to_lowercase().as_str() {
        "home" => "house.fill",
        "work" => "briefcase.fill",
        "stay" => "bed.double.fill",
        _ => "star.fill",
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPlaceItem {
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub location_title: String,
    #[serde(default)]
    pub address: String,
}

pub fn sort_quick_pick(places: &[SavedPlaceItem]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..places.len()).collect();
    indices.sort_by(|&a, &b| match (places.get(a), places.get(b)) {
        (Some(lhs), Some(rhs)) => {
            let lp = kind_priority(&lhs.kind);
            let rp = kind_priority(&rhs.kind);
            if lp != rp {
                return lp.cmp(&rp);
            }
            lhs.label.to_lowercase().cmp(&rhs.label.to_lowercase())
        }
        _ => a.cmp(&b),
    });
    indices
}

pub fn exact_match(raw_query: &str, places: &[SavedPlaceItem]) -> Option<usize> {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    if (lower == "home" || lower == "my home")
        && let Some(idx) = places
            .iter()
            .position(|p| p.kind.eq_ignore_ascii_case("home"))
    {
        return Some(idx);
    }
    if (lower == "work" || lower == "my work" || lower == "office")
        && let Some(idx) = places
            .iter()
            .position(|p| p.kind.eq_ignore_ascii_case("work"))
    {
        return Some(idx);
    }
    if let Some(idx) = places
        .iter()
        .position(|p| p.label.trim().to_lowercase() == lower)
    {
        return Some(idx);
    }
    if let Some(idx) = places.iter().position(|p| {
        !p.location_title.is_empty() && p.location_title.trim().to_lowercase() == lower
    }) {
        return Some(idx);
    }
    if let Some(idx) = places
        .iter()
        .position(|p| !p.address.is_empty() && p.address.trim().to_lowercase() == lower)
    {
        return Some(idx);
    }
    None
}

pub fn matching(raw_query: &str, places: &[SavedPlaceItem], limit: i64) -> Vec<usize> {
    let cap = usize::try_from(limit.max(0)).unwrap_or(0);
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        let mut sorted = sort_quick_pick(places);
        sorted.truncate(cap);
        return sorted;
    }
    let lower = trimmed.to_lowercase();

    let mut scored: Vec<(usize, i64)> = Vec::new();
    for (idx, place) in places.iter().enumerate() {
        let label = place.label.trim().to_lowercase();
        let kind = place.kind.to_lowercase();
        let kind_display = kind_label(&kind).to_lowercase();
        let title = place.location_title.trim().to_lowercase();
        let addr = place.address.trim().to_lowercase();

        let mut aliases = vec![label, kind.clone(), kind_display];
        if kind == "home" {
            aliases.push("my home".to_string());
        } else if kind == "work" {
            aliases.push("my work".to_string());
            aliases.push("office".to_string());
        } else if kind == "stay" {
            aliases.push("hotel".to_string());
        }
        if !title.is_empty() {
            aliases.push(title);
        }

        let rank = if aliases.iter().any(|a| a == &lower) || (!addr.is_empty() && addr == lower) {
            Some(0)
        } else if aliases.iter().any(|a| a.starts_with(&lower)) {
            Some(1)
        } else if aliases.iter().any(|a| a.contains(&lower))
            || (!addr.is_empty() && addr.contains(&lower))
        {
            Some(2)
        } else {
            None
        };

        if let Some(score) = rank {
            scored.push((idx, score));
        }
    }

    scored.sort_by(|&(ai, ascore), &(bi, bscore)| {
        if ascore != bscore {
            return ascore.cmp(&bscore);
        }
        match (places.get(ai), places.get(bi)) {
            (Some(lhs), Some(rhs)) => {
                let lp = kind_priority(&lhs.kind);
                let rp = kind_priority(&rhs.kind);
                if lp != rp {
                    return lp.cmp(&rp);
                }
                lhs.label.to_lowercase().cmp(&rhs.label.to_lowercase())
            }
            _ => ai.cmp(&bi),
        }
    });

    scored.into_iter().take(cap).map(|(idx, _)| idx).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KindReq {
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlacesReq {
    places: Vec<SavedPlaceItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExactMatchReq {
    query: String,
    places: Vec<SavedPlaceItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatchingReq {
    query: String,
    places: Vec<SavedPlaceItem>,
    limit: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IntRes {
    value: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextRes {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndicesRes {
    indices: Vec<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexRes {
    index: Option<usize>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PePlaceItem {
    pub label: String,
    pub kind: String,
    pub location_title: String,
    pub address: String,
}

impl From<PePlaceItem> for SavedPlaceItem {
    fn from(p: PePlaceItem) -> Self {
        Self {
            label: p.label,
            kind: p.kind,
            location_title: p.location_title,
            address: p.address,
        }
    }
}

#[uniffi::export]
pub fn pe_place_kind_priority(kind: String) -> i64 {
    kind_priority(&kind)
}

#[uniffi::export]
pub fn pe_place_kind_label(kind: String) -> String {
    kind_label(&kind).to_string()
}

#[uniffi::export]
pub fn pe_place_kind_symbol(kind: String) -> String {
    kind_symbol(&kind).to_string()
}

#[uniffi::export]
pub fn pe_place_sort_quick_pick(places: Vec<PePlaceItem>) -> Vec<u32> {
    let items: Vec<SavedPlaceItem> = places.into_iter().map(Into::into).collect();
    sort_quick_pick(&items)
        .into_iter()
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

#[uniffi::export]
pub fn pe_place_exact_match(query: String, places: Vec<PePlaceItem>) -> Option<u32> {
    let items: Vec<SavedPlaceItem> = places.into_iter().map(Into::into).collect();
    exact_match(&query, &items).and_then(|i| u32::try_from(i).ok())
}

#[uniffi::export]
pub fn pe_place_matching(query: String, places: Vec<PePlaceItem>, limit: i64) -> Vec<u32> {
    let items: Vec<SavedPlaceItem> = places.into_iter().map(Into::into).collect();
    matching(&query, &items, limit)
        .into_iter()
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "places.kind_priority" => {
            let req: KindReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let value = kind_priority(&req.kind);
            serde_json::to_string(&IntRes { value }).map_err(|e| e.to_string())
        }
        "places.kind_label" => {
            let req: KindReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = kind_label(&req.kind).to_string();
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "places.kind_symbol" => {
            let req: KindReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = kind_symbol(&req.kind).to_string();
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "places.sort_quick_pick" => {
            let req: PlacesReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let indices = sort_quick_pick(&req.places);
            serde_json::to_string(&IndicesRes { indices }).map_err(|e| e.to_string())
        }
        "places.exact_match" => {
            let req: ExactMatchReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let index = exact_match(&req.query, &req.places);
            serde_json::to_string(&IndexRes { index }).map_err(|e| e.to_string())
        }
        "places.matching" => {
            let req: MatchingReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let indices = matching(&req.query, &req.places, req.limit);
            serde_json::to_string(&IndicesRes { indices }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown places op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_places() -> Vec<SavedPlaceItem> {
        vec![
            SavedPlaceItem {
                label: "Guardian Games".to_string(),
                kind: "saved".to_string(),
                location_title: "Guardian Games".to_string(),
                address: "345 SE Taylor St, Portland, OR".to_string(),
            },
            SavedPlaceItem {
                label: "Hotel Monaco".to_string(),
                kind: "stay".to_string(),
                location_title: "Kimpton Hotel Monaco".to_string(),
                address: "1101 4th Ave, Seattle, WA".to_string(),
            },
            SavedPlaceItem {
                label: "HQ".to_string(),
                kind: "work".to_string(),
                location_title: "Downtown Office".to_string(),
                address: "100 SW Main St, Portland, OR".to_string(),
            },
            SavedPlaceItem {
                label: "Home".to_string(),
                kind: "home".to_string(),
                location_title: "Pearl District".to_string(),
                address: "1100 NW Glisan St, Portland, OR".to_string(),
            },
            SavedPlaceItem {
                label: "Coffee Shop".to_string(),
                kind: "saved".to_string(),
                location_title: "Heart Coffee Roasters".to_string(),
                address: "537 SW 12th Ave, Portland, OR".to_string(),
            },
        ]
    }

    #[test]
    fn quick_pick_and_exact_match() {
        let places = sample_places();
        assert_eq!(sort_quick_pick(&places), vec![3, 2, 1, 4, 0]);
        assert_eq!(exact_match("home", &places), Some(3));
        assert_eq!(exact_match("My Home", &places), Some(3));
        assert_eq!(exact_match("office", &places), Some(2));
        assert_eq!(exact_match("guardian games", &places), Some(0));
        assert_eq!(exact_match("Heart Coffee Roasters", &places), Some(4));
        assert_eq!(exact_match("Unknown", &places), None);
    }

    #[test]
    fn prefix_and_substring_ranking() {
        let places = sample_places();
        assert_eq!(matching("ho", &places, 5).first().copied(), Some(3));
        assert_eq!(matching("heart", &places, 5), vec![4]);
        assert_eq!(matching("glisan", &places, 5), vec![3]);
        assert_eq!(matching("hotel", &places, 5), vec![1]);
        assert_eq!(kind_label("stay"), "Trip Stay");
        assert_eq!(kind_symbol("home"), "house.fill");
    }
}
