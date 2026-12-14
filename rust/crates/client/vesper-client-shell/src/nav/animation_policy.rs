//! Animation ticking and display-link frame-rate policy (`AnimationPolicy.swift`).

/// Target display-link frame rate range in FPS.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavFrameRateProfile {
    pub minimum: f32,
    pub maximum: f32,
    pub preferred: f32,
}

/// Clamps a frame-rate profile to `screen_max_fps` (minimum 30 Hz).
#[uniffi::export]
pub fn sh_nav_animation_clamp_fps(
    profile: ShNavFrameRateProfile,
    screen_max_fps: i64,
) -> ShNavFrameRateProfile {
    let cap = screen_max_fps.max(30) as f32;
    let clamped_max = profile.maximum.min(cap);
    let clamped_min = profile.minimum.min(clamped_max);
    let clamped_preferred = profile.preferred.clamp(clamped_min, clamped_max);
    ShNavFrameRateProfile {
        minimum: clamped_min,
        maximum: clamped_max,
        preferred: clamped_preferred,
    }
}

/// Target display-link frame-rate profile for continuous vector canvases.
#[uniffi::export(default(low_power_mode = false))]
pub fn sh_nav_animation_display_link_fps(
    working: bool,
    low_power_mode: bool,
) -> ShNavFrameRateProfile {
    if !working {
        return ShNavFrameRateProfile {
            minimum: 24.0,
            maximum: 30.0,
            preferred: 30.0,
        };
    }
    if low_power_mode {
        return ShNavFrameRateProfile {
            minimum: 30.0,
            maximum: 60.0,
            preferred: 30.0,
        };
    }
    ShNavFrameRateProfile {
        minimum: 80.0,
        maximum: 120.0,
        preferred: 120.0,
    }
}

/// Target display-link frame-rate profile for authored frame-based loops (WebP/GIF).
#[uniffi::export(default(low_power_mode = false))]
pub fn sh_nav_animation_target_fps(target_fps: f64, low_power_mode: bool) -> ShNavFrameRateProfile {
    let cap: f32 = if low_power_mode { 30.0 } else { 60.0 };
    let preferred = (target_fps.round() as f32).clamp(15.0, cap);
    let minimum = preferred.min(15.0);
    ShNavFrameRateProfile {
        minimum,
        maximum: cap,
        preferred,
    }
}

/// Whether an animation should tick given visibility, motion, and power state.
#[uniffi::export]
pub fn sh_nav_animation_should_animate(
    working: bool,
    reduce_motion: bool,
    window_visible: bool,
    app_active: bool,
    low_power_mode: bool,
) -> bool {
    if reduce_motion || !window_visible {
        return false;
    }
    if working {
        return true;
    }
    app_active && !low_power_mode
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_policy_rules() {
        let p = sh_nav_animation_display_link_fps(true, false);
        assert_eq!(p.preferred, 120.0);
        let c = sh_nav_animation_clamp_fps(p, 60);
        assert_eq!(c.minimum, 60.0);
        assert_eq!(c.maximum, 60.0);
        assert_eq!(c.preferred, 60.0);

        assert!(sh_nav_animation_should_animate(
            true, false, true, false, true
        ));
        assert!(!sh_nav_animation_should_animate(
            false, false, true, false, false
        ));
        assert!(!sh_nav_animation_should_animate(
            true, true, true, true, false
        ));
    }
}
