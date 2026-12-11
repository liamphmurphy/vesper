//! Floating hover tooltip delay and screen-coordinate placement math (`HoverTooltipLogic.swift`).

/// Screen-coordinate point.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavTooltipPoint {
    pub x: f64,
    pub y: f64,
}

/// Screen-coordinate size.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavTooltipSize {
    pub width: f64,
    pub height: f64,
}

/// Screen-coordinate rectangle (bottom-up macOS screen coordinates).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavTooltipRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Preferred side for tooltip placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavTooltipPlacement {
    Below,
    Leading,
}

const COLD_DELAY_MS: i64 = 240;
const WARM_DELAY_MS: i64 = 60;
const WARM_WINDOW_MS: i64 = 350;

/// Computes the hover delay in milliseconds based on current visibility and warm grace window.
#[uniffi::export]
pub fn sh_nav_tooltip_delay_ms(
    is_currently_visible: bool,
    elapsed_since_dismiss_ms: Option<i64>,
) -> i64 {
    if is_currently_visible {
        return WARM_DELAY_MS;
    }
    if let Some(elapsed) = elapsed_since_dismiss_ms
        && (0..=WARM_WINDOW_MS).contains(&elapsed)
    {
        return WARM_DELAY_MS;
    }
    COLD_DELAY_MS
}

/// Places a tooltip relative to `anchor` in bottom-up screen coordinates, clamping and flipping cleanly.
#[uniffi::export]
pub fn sh_nav_tooltip_origin(
    anchor: ShNavTooltipRect,
    tooltip_size: ShNavTooltipSize,
    visible_frame: ShNavTooltipRect,
    gap: f64,
    edge_padding: f64,
    placement: ShNavTooltipPlacement,
) -> ShNavTooltipPoint {
    let min_allowed_x = visible_frame.x + edge_padding;
    let max_allowed_x = visible_frame.x + visible_frame.width - edge_padding - tooltip_size.width;
    let min_allowed_y = visible_frame.y + edge_padding;
    let max_allowed_y = visible_frame.y + visible_frame.height - edge_padding - tooltip_size.height;

    match placement {
        ShNavTooltipPlacement::Below => {
            let centered_x = (anchor.x + anchor.width / 2.0) - tooltip_size.width / 2.0;
            let clamped_x = if max_allowed_x < min_allowed_x {
                min_allowed_x
            } else {
                centered_x.clamp(min_allowed_x, max_allowed_x)
            };

            let below_y = anchor.y - gap - tooltip_size.height;
            let chosen_y = if below_y >= min_allowed_y {
                below_y
            } else {
                let above_y = anchor.y + anchor.height + gap;
                if max_allowed_y < min_allowed_y {
                    min_allowed_y
                } else {
                    above_y.clamp(min_allowed_y, max_allowed_y)
                }
            };
            ShNavTooltipPoint {
                x: clamped_x.round(),
                y: chosen_y.round(),
            }
        }
        ShNavTooltipPlacement::Leading => {
            let leading_x = anchor.x - gap - tooltip_size.width;
            let chosen_x = if leading_x >= min_allowed_x {
                leading_x
            } else {
                let trailing_x = anchor.x + anchor.width + gap;
                if max_allowed_x < min_allowed_x {
                    min_allowed_x
                } else {
                    trailing_x.clamp(min_allowed_x, max_allowed_x)
                }
            };

            let centered_y = (anchor.y + anchor.height / 2.0) - tooltip_size.height / 2.0;
            let clamped_y = if max_allowed_y < min_allowed_y {
                min_allowed_y
            } else {
                centered_y.clamp(min_allowed_y, max_allowed_y)
            };
            ShNavTooltipPoint {
                x: chosen_x.round(),
                y: clamped_y.round(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_and_origin() {
        assert_eq!(sh_nav_tooltip_delay_ms(false, None), 240);
        assert_eq!(sh_nav_tooltip_delay_ms(true, None), 60);
        assert_eq!(sh_nav_tooltip_delay_ms(false, Some(200)), 60);
        assert_eq!(sh_nav_tooltip_delay_ms(false, Some(400)), 240);

        let frame = ShNavTooltipRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 800.0,
        };
        let anchor = ShNavTooltipRect {
            x: 500.0,
            y: 10.0,
            width: 40.0,
            height: 30.0,
        };
        let size = ShNavTooltipSize {
            width: 100.0,
            height: 24.0,
        };
        // Below overflows bottom -> flips above anchor.maxY + gap = 46
        let pt = sh_nav_tooltip_origin(anchor, size, frame, 6.0, 6.0, ShNavTooltipPlacement::Below);
        assert_eq!(pt, ShNavTooltipPoint { x: 470.0, y: 46.0 });
    }
}
