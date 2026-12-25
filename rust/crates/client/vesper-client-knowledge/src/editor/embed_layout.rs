//! Pure Rust port of `KnowledgeInlineEmbedLayout.swift` layout metrics & frame calculation math.

use serde::{Deserialize, Serialize};

pub const COLLAPSED_TOP_GAP: f64 = 4.0;
pub const STANDARD_TOP_GAP: f64 = 8.0;
pub const BOTTOM_GAP: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EmbedMetrics {
    pub width: f64,
    pub height: f64,
    pub top_gap: f64,
    pub bottom_gap: f64,
    pub reserved_spacing: f64,
}

pub fn compute_metrics(
    measured_width: f64,
    measured_height: f64,
    is_collapsed_standalone: bool,
) -> EmbedMetrics {
    let width = measured_width.ceil().max(1.0);
    let height = measured_height.ceil().max(1.0);
    let top_gap = if is_collapsed_standalone {
        COLLAPSED_TOP_GAP
    } else {
        STANDARD_TOP_GAP
    };
    let bottom_gap = BOTTOM_GAP;
    EmbedMetrics {
        width,
        height,
        top_gap,
        bottom_gap,
        reserved_spacing: top_gap + height + bottom_gap,
    }
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KeEmbedMetrics {
    pub width: f64,
    pub height: f64,
    pub top_gap: f64,
    pub bottom_gap: f64,
}

#[uniffi::export]
pub fn ke_embed_layout_metrics(
    measured_width: f64,
    measured_height: f64,
    is_collapsed_standalone: bool,
) -> KeEmbedMetrics {
    let m = compute_metrics(measured_width, measured_height, is_collapsed_standalone);
    KeEmbedMetrics {
        width: m.width,
        height: m.height,
        top_gap: m.top_gap,
        bottom_gap: m.bottom_gap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_round_up_and_reserve_spacing() {
        let m = compute_metrics(300.2, 180.1, true);
        assert_eq!(m.width, 301.0);
        assert_eq!(m.height, 181.0);
        assert_eq!(m.top_gap, 4.0);
        assert_eq!(m.reserved_spacing, 193.0);
    }
}
