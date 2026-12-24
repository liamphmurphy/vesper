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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedFrameInput {
    pub group_id: String,
    pub frag_min_y: f64,
    pub last_line_bottom: f64,
    pub top_gap: f64,
    pub metrics_width: f64,
    pub metrics_height: f64,
    pub bottom_gap: f64,
    pub fills_container_width: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbedFrame {
    pub group_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub bottom_gap: f64,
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

pub fn compute_frames(
    items: &[EmbedFrameInput],
    container_width: f64,
    origin_x: f64,
    origin_y: f64,
) -> Vec<EmbedFrame> {
    items
        .iter()
        .map(|item| {
            let y = origin_y + item.frag_min_y + item.last_line_bottom + item.top_gap;
            let width = if item.fills_container_width {
                container_width.max(1.0)
            } else {
                container_width.min(item.metrics_width).max(1.0)
            };
            EmbedFrame {
                group_id: item.group_id.clone(),
                x: origin_x,
                y,
                width,
                height: item.metrics_height,
                bottom_gap: item.bottom_gap,
            }
        })
        .collect()
}

pub fn total_fitting_height(
    usage_bounds_height: f64,
    embed_frames: &[EmbedFrame],
    vertical_inset: f64,
) -> f64 {
    let text_height = usage_bounds_height + vertical_inset * 2.0 + 4.0;
    let embed_height = embed_frames.iter().fold(0.0_f64, |acc, item| {
        acc.max(item.y + item.height + item.bottom_gap + vertical_inset)
    });
    text_height.max(embed_height).ceil()
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KeEmbedMetrics {
    pub width: f64,
    pub height: f64,
    pub top_gap: f64,
    pub bottom_gap: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeEmbedFrameInput {
    pub group_id: String,
    pub frag_min_y: f64,
    pub last_line_bottom: f64,
    pub top_gap: f64,
    pub metrics_width: f64,
    pub metrics_height: f64,
    pub bottom_gap: f64,
    pub fills_container_width: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeEmbedFrame {
    pub group_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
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
    fn metrics_frames_and_fitting_height() {
        let m = compute_metrics(300.2, 180.1, true);
        assert_eq!(m.width, 301.0);
        assert_eq!(m.height, 181.0);
        assert_eq!(m.top_gap, 4.0);
        assert_eq!(m.reserved_spacing, 193.0);

        let frames = compute_frames(
            &[EmbedFrameInput {
                group_id: "0:img".into(),
                frag_min_y: 20.0,
                last_line_bottom: 14.0,
                top_gap: m.top_gap,
                metrics_width: m.width,
                metrics_height: m.height,
                bottom_gap: m.bottom_gap,
                fills_container_width: false,
            }],
            600.0,
            0.0,
            4.0,
        );
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].y, 42.0);
        assert_eq!(frames[0].width, 301.0);

        let height = total_fitting_height(100.0, &frames, 4.0);
        // 42 + 181 + 8 + 4 = 235
        assert_eq!(height, 235.0);
    }
}
