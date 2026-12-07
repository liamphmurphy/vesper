//! Embedded Inter font advance metrics (exact parity with `web/lib/designs/measure.ts`).
//!
//! Embeds `macos/Sources/VesperCore/Resources/designs/inter-metrics.json` at compile time so text
//! measurement works identically on macOS, iOS, and Linux with zero bundle lookups.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const INTER_METRICS_JSON: &str =
    include_str!("../../../../../macos/Sources/VesperCore/Resources/designs/inter-metrics.json");

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct LineDecoMetrics {
    pub pos: f64,
    pub thick: f64,
}

#[derive(Debug, Clone)]
pub struct FaceMetrics {
    pub advances: HashMap<u32, f64>,
    pub missing: f64,
    pub asc: f64,
    pub desc: f64,
    pub underline: LineDecoMetrics,
    pub strike: LineDecoMetrics,
}

#[derive(Deserialize)]
struct RawFace {
    adv: HashMap<String, f64>,
    missing: f64,
    asc: f64,
    desc: f64,
    underline: LineDecoMetrics,
    strike: LineDecoMetrics,
}

fn fallback_face() -> &'static FaceMetrics {
    static FALLBACK: OnceLock<FaceMetrics> = OnceLock::new();
    FALLBACK.get_or_init(|| FaceMetrics {
        advances: HashMap::new(),
        missing: 0.6,
        asc: 0.9688,
        desc: 0.2412,
        underline: LineDecoMetrics {
            pos: 0.1699,
            thick: 0.0684,
        },
        strike: LineDecoMetrics {
            pos: 0.3276,
            thick: 0.0684,
        },
    })
}

fn faces() -> &'static HashMap<String, FaceMetrics> {
    static FACES: OnceLock<HashMap<String, FaceMetrics>> = OnceLock::new();
    FACES.get_or_init(|| {
        let Ok(raw) = serde_json::from_str::<HashMap<String, RawFace>>(INTER_METRICS_JSON) else {
            return HashMap::new();
        };
        let mut out = HashMap::with_capacity(raw.len());
        for (k, v) in raw {
            let mut map = HashMap::with_capacity(v.adv.len());
            for (cp_str, adv) in v.adv {
                if let Ok(cp) = cp_str.parse::<u32>() {
                    map.insert(cp, adv);
                }
            }
            out.insert(
                k,
                FaceMetrics {
                    advances: map,
                    missing: v.missing,
                    asc: v.asc,
                    desc: v.desc,
                    underline: v.underline,
                    strike: v.strike,
                },
            );
        }
        out
    })
}

/// Look up the Inter face metrics for `(weight, italic)`, falling back to `400` then built-in defaults.
pub fn face(weight: i32, italic: bool) -> &'static FaceMetrics {
    let key = if italic {
        format!("{weight}i")
    } else {
        weight.to_string()
    };
    let map = faces();
    map.get(&key)
        .or_else(|| map.get("400"))
        .unwrap_or_else(|| fallback_face())
}

/// Width in design px of `text` in Inter at a weight and size (matches `web/lib/designs/measure.ts`).
pub fn measure(text: &str, weight: i32, italic: bool, size: f64) -> f64 {
    let f = face(weight, italic);
    let mut w = 0.0;
    for ch in text.chars() {
        w += f.advances.get(&(ch as u32)).copied().unwrap_or(f.missing);
    }
    w * size
}
