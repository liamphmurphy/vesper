//! `map`: coordinate-based inline map cards (`parse_rb_map`) and flexible coordinate/query
//! MapKit canvas overlays (`parse_rb_map_canvas_overlay`).

use serde_json::Value;

use super::json;
use crate::rich_blocks::RbError;

const MAX_PINS: usize = 100;
const MAX_ROUTES: usize = 12;
const MAX_ROUTE_POINTS: usize = 500;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapPin {
    pub id: String,
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    pub detail: Option<String>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapCoord {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapRoute {
    pub id: String,
    pub label: String,
    pub points: Vec<RbMapCoord>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub pins: Vec<RbMapPin>,
    pub routes: Vec<RbMapRoute>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapCanvasOverlayPin {
    pub id: String,
    pub label: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub query: Option<String>,
    pub detail: Option<String>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapCanvasOverlayWaypoint {
    pub label: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapCanvasOverlayRoute {
    pub id: String,
    pub label: String,
    pub waypoints: Vec<RbMapCanvasOverlayWaypoint>,
    pub color: Option<String>,
    pub transport: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbMapCanvasOverlaySpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub transport: Option<String>,
    pub pins: Vec<RbMapCanvasOverlayPin>,
    pub routes: Vec<RbMapCanvasOverlayRoute>,
}

fn valid_lat_lon(lat: f64, lon: f64) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)
}

#[uniffi::export]
pub fn parse_rb_map(source: String) -> Result<RbMapSpec, RbError> {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&source) else {
        return Err(RbError::invalid("This map isn't valid JSON."));
    };

    let mut pins = Vec::new();
    if let Some(raw_pins) = obj.get("pins").and_then(|v| v.as_array()) {
        if raw_pins.len() > MAX_PINS {
            return Err(RbError::invalid(format!(
                "Map supports at most {MAX_PINS} pins."
            )));
        }
        for (idx, item) in raw_pins.iter().enumerate() {
            let Some(p) = item.as_object() else { continue };
            let Some(lat) = json::double(p.get("lat").or_else(|| p.get("latitude"))) else {
                continue;
            };
            let Some(lon) = json::double(
                p.get("lon")
                    .or_else(|| p.get("lng"))
                    .or_else(|| p.get("longitude")),
            ) else {
                continue;
            };
            if !valid_lat_lon(lat, lon) {
                continue;
            }
            let label = json::trimmed_string(
                p.get("label")
                    .or_else(|| p.get("name"))
                    .or_else(|| p.get("title")),
            )
            .unwrap_or_else(|| format!("Pin {}", idx + 1));
            let detail = json::trimmed_string(
                p.get("detail")
                    .or_else(|| p.get("note"))
                    .or_else(|| p.get("description")),
            );
            pins.push(RbMapPin {
                id: format!("pin-{idx}"),
                label,
                lat,
                lon,
                detail,
                color: json::trimmed_string(p.get("color")),
            });
        }
    }

    let mut routes = Vec::new();
    if let Some(raw_routes) = obj.get("routes").and_then(|v| v.as_array()) {
        if raw_routes.len() > MAX_ROUTES {
            return Err(RbError::invalid(format!(
                "Map supports at most {MAX_ROUTES} routes."
            )));
        }
        for (idx, item) in raw_routes.iter().enumerate() {
            let Some(r) = item.as_object() else { continue };
            let Some(raw_pts) = r.get("points").and_then(|v| v.as_array()) else {
                continue;
            };
            let mut pts = Vec::new();
            for raw_pt in raw_pts.iter().take(MAX_ROUTE_POINTS) {
                if let Some(pair) = raw_pt.as_array() {
                    if pair.len() >= 2
                        && let (Some(lat), Some(lon)) =
                            (json::double(Some(&pair[0])), json::double(Some(&pair[1])))
                        && valid_lat_lon(lat, lon)
                    {
                        pts.push(RbMapCoord { lat, lon });
                    }
                } else if let Some(po) = raw_pt.as_object()
                    && let Some(lat) = json::double(po.get("lat").or_else(|| po.get("latitude")))
                    && let Some(lon) = json::double(
                        po.get("lon")
                            .or_else(|| po.get("lng"))
                            .or_else(|| po.get("longitude")),
                    )
                    && valid_lat_lon(lat, lon)
                {
                    pts.push(RbMapCoord { lat, lon });
                }
            }
            if pts.len() >= 2 {
                let label = json::trimmed_string(r.get("label").or_else(|| r.get("name")))
                    .unwrap_or_else(|| format!("Route {}", idx + 1));
                routes.push(RbMapRoute {
                    id: format!("route-{idx}"),
                    label,
                    points: pts,
                    color: json::trimmed_string(r.get("color")),
                });
            }
        }
    }

    if pins.is_empty() && routes.is_empty() {
        return Err(RbError::invalid(
            "A map needs at least one valid pin (lat, lon) or route (2+ points).",
        ));
    }

    Ok(RbMapSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        pins,
        routes,
    })
}

#[uniffi::export]
pub fn parse_rb_map_canvas_overlay(source: String) -> Option<RbMapCanvasOverlaySpec> {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&source) else {
        return None;
    };

    let mut pins = Vec::new();
    if let Some(raw_pins) = obj.get("pins").and_then(|v| v.as_array()) {
        for (idx, item) in raw_pins.iter().take(MAX_PINS).enumerate() {
            if let Some(s) = item.as_str() {
                let trimmed = json::trim(s);
                if !trimmed.is_empty() {
                    pins.push(RbMapCanvasOverlayPin {
                        id: format!("pin-{idx}"),
                        label: trimmed.to_string(),
                        lat: None,
                        lon: None,
                        query: Some(trimmed.to_string()),
                        detail: None,
                        color: None,
                    });
                }
                continue;
            }
            let Some(p) = item.as_object() else { continue };
            let lat = json::double(p.get("lat").or_else(|| p.get("latitude")));
            let lon = json::double(
                p.get("lon")
                    .or_else(|| p.get("lng"))
                    .or_else(|| p.get("longitude")),
            );
            let has_coords = matches!((lat, lon), (Some(la), Some(lo)) if valid_lat_lon(la, lo));
            let query = json::trimmed_string(
                p.get("query")
                    .or_else(|| p.get("address"))
                    .or_else(|| p.get("location")),
            );
            let label = json::trimmed_string(
                p.get("label")
                    .or_else(|| p.get("name"))
                    .or_else(|| p.get("title")),
            )
            .or_else(|| query.clone())
            .unwrap_or_else(|| format!("Pin {}", idx + 1));
            let effective_query = if has_coords {
                query
            } else {
                query.or_else(|| Some(label.clone()))
            };
            if !has_coords && effective_query.as_deref().is_none_or(str::is_empty) {
                continue;
            }
            pins.push(RbMapCanvasOverlayPin {
                id: format!("pin-{idx}"),
                label,
                lat: if has_coords { lat } else { None },
                lon: if has_coords { lon } else { None },
                query: effective_query,
                detail: json::trimmed_string(
                    p.get("detail")
                        .or_else(|| p.get("note"))
                        .or_else(|| p.get("description")),
                ),
                color: json::trimmed_string(p.get("color")),
            });
        }
    }

    let mut routes = Vec::new();
    if let Some(raw_routes) = obj.get("routes").and_then(|v| v.as_array()) {
        for (idx, item) in raw_routes.iter().take(MAX_ROUTES).enumerate() {
            let Some(r) = item.as_object() else { continue };
            let Some(raw_pts) = r
                .get("points")
                .or_else(|| r.get("stops"))
                .or_else(|| r.get("waypoints"))
                .and_then(|v| v.as_array())
            else {
                continue;
            };
            let mut waypoints = Vec::new();
            for raw_pt in raw_pts.iter().take(MAX_ROUTE_POINTS) {
                if let Some(pair) = raw_pt.as_array() {
                    if pair.len() >= 2
                        && let (Some(lat), Some(lon)) =
                            (json::double(Some(&pair[0])), json::double(Some(&pair[1])))
                        && valid_lat_lon(lat, lon)
                    {
                        waypoints.push(RbMapCanvasOverlayWaypoint {
                            label: None,
                            lat: Some(lat),
                            lon: Some(lon),
                            query: None,
                        });
                    }
                } else if let Some(s) = raw_pt.as_str() {
                    let trimmed = json::trim(s);
                    if !trimmed.is_empty() {
                        waypoints.push(RbMapCanvasOverlayWaypoint {
                            label: Some(trimmed.to_string()),
                            lat: None,
                            lon: None,
                            query: Some(trimmed.to_string()),
                        });
                    }
                } else if let Some(po) = raw_pt.as_object() {
                    let lat = json::double(po.get("lat").or_else(|| po.get("latitude")));
                    let lon = json::double(
                        po.get("lon")
                            .or_else(|| po.get("lng"))
                            .or_else(|| po.get("longitude")),
                    );
                    let has_coords =
                        matches!((lat, lon), (Some(la), Some(lo)) if valid_lat_lon(la, lo));
                    let query = json::trimmed_string(
                        po.get("query")
                            .or_else(|| po.get("address"))
                            .or_else(|| po.get("location")),
                    );
                    let label = json::trimmed_string(
                        po.get("label")
                            .or_else(|| po.get("name"))
                            .or_else(|| po.get("title")),
                    );
                    let effective_query = if has_coords {
                        query.clone()
                    } else {
                        query.clone().or_else(|| label.clone())
                    };
                    if has_coords || effective_query.is_some() {
                        waypoints.push(RbMapCanvasOverlayWaypoint {
                            label: label.or(query),
                            lat: if has_coords { lat } else { None },
                            lon: if has_coords { lon } else { None },
                            query: effective_query,
                        });
                    }
                }
            }
            if waypoints.len() >= 2 {
                let label = json::trimmed_string(r.get("label").or_else(|| r.get("name")))
                    .unwrap_or_else(|| format!("Route {}", idx + 1));
                routes.push(RbMapCanvasOverlayRoute {
                    id: format!("route-{idx}"),
                    label,
                    waypoints,
                    color: json::trimmed_string(r.get("color")),
                    transport: json::trimmed_string(r.get("transport").or_else(|| r.get("mode"))),
                });
            }
        }
    }

    if pins.is_empty() && routes.is_empty() {
        return None;
    }

    Some(RbMapCanvasOverlaySpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        transport: json::trimmed_string(obj.get("transport").or_else(|| obj.get("mode"))),
        pins,
        routes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(code: &str) -> Result<RbMapSpec, String> {
        parse_rb_map(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_map_pins_and_routes() {
        let spec = map(
            r#"{"title":"PNW Trip","pins":[{"label":"Portland","lat":45.5231,"lon":-122.6765,"note":"Start"},{"latitude":47.6062,"lng":-122.3321},{"lat":999,"lon":0}],"routes":[{"label":"I-5","points":[[45.5231,-122.6765],{"latitude":47.6062,"longitude":-122.3321}]}]}"#,
        )
        .unwrap();
        assert_eq!(spec.title.as_deref(), Some("PNW Trip"));
        assert_eq!(spec.pins.len(), 2);
        assert_eq!(spec.pins[0].id, "pin-0");
        assert_eq!(spec.pins[0].detail.as_deref(), Some("Start"));
        assert_eq!(spec.pins[1].id, "pin-1");
        assert_eq!(spec.pins[1].label, "Pin 2");
        assert_eq!(spec.routes.len(), 1);
        assert_eq!(spec.routes[0].id, "route-0");
        assert_eq!(spec.routes[0].points.len(), 2);
    }

    #[test]
    fn rejects_invalid_maps() {
        assert_eq!(map("{bad").unwrap_err(), "This map isn't valid JSON.");
        assert_eq!(map("[]").unwrap_err(), "This map isn't valid JSON.");
        assert_eq!(
            map(r#"{"pins":[{"lat":91,"lon":0}]}"#).unwrap_err(),
            "A map needs at least one valid pin (lat, lon) or route (2+ points)."
        );
        let too_many_pins = format!(
            r#"{{"pins":[{}]}}"#,
            [r#"{"lat":0,"lon":0}"#; 101].join(",")
        );
        assert_eq!(
            map(&too_many_pins).unwrap_err(),
            "Map supports at most 100 pins."
        );
        let too_many_routes = format!(
            r#"{{"routes":[{}]}}"#,
            [r#"{"points":[[0,0],[1,1]]}"#; 13].join(",")
        );
        assert_eq!(
            map(&too_many_routes).unwrap_err(),
            "Map supports at most 12 routes."
        );
    }

    #[test]
    fn parses_canvas_overlay_with_coords_and_queries() {
        let spec = parse_rb_map_canvas_overlay(
            r#"{
              "title": "Today's Events Route",
              "mode": "driving",
              "pins": [
                {"label": "Home", "lat": 45.5267, "lon": -122.6821},
                {"label": "Heart Coffee", "query": "Heart Coffee Roasters, Portland OR", "detail": "10:00 AM"},
                "Powell's Books"
              ],
              "routes": [
                {
                  "label": "Today's Stops",
                  "stops": [
                    {"label": "Home", "lat": 45.5267, "lon": -122.6821},
                    {"label": "Heart Coffee", "query": "Heart Coffee Roasters, Portland OR"},
                    "Guardian Games, Portland OR",
                    [45.5, -122.6]
                  ]
                }
              ]
            }"#
            .into(),
        )
        .unwrap();
        assert_eq!(spec.title.as_deref(), Some("Today's Events Route"));
        assert_eq!(spec.transport.as_deref(), Some("driving"));
        assert_eq!(spec.pins.len(), 3);
        assert_eq!(spec.pins[0].lat, Some(45.5267));
        assert_eq!(spec.pins[0].query, None);
        assert_eq!(spec.pins[1].lat, None);
        assert_eq!(
            spec.pins[1].query.as_deref(),
            Some("Heart Coffee Roasters, Portland OR")
        );
        assert_eq!(spec.pins[2].label, "Powell's Books");
        assert_eq!(spec.pins[2].query.as_deref(), Some("Powell's Books"));
        assert_eq!(spec.routes.len(), 1);
        assert_eq!(spec.routes[0].waypoints.len(), 4);
        assert_eq!(
            spec.routes[0].waypoints[2].query.as_deref(),
            Some("Guardian Games, Portland OR")
        );
        assert_eq!(spec.routes[0].waypoints[3].lat, Some(45.5));

        assert!(parse_rb_map_canvas_overlay("{bad".into()).is_none());
        assert!(parse_rb_map_canvas_overlay("[]".into()).is_none());
        assert!(parse_rb_map_canvas_overlay(r#"{"title":"Empty"}"#.into()).is_none());
    }
}
