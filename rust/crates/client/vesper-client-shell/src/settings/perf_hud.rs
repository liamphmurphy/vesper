//! Performance HUD frame-time classification and rolling snapshot statistics (`PerfHUDMetrics.swift`).

/// Aggregated rolling frame-time snapshot for the Performance HUD.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShSetPerfSnapshot {
    pub fps: f64,
    pub one_percent_low_fps: f64,
    pub avg_frame_time_ms: f64,
    pub worst_frame_time_ms: f64,
    pub hitch_count: i64,
    pub target_fps: i64,
    pub target_frame_time_ms: f64,
    pub health: String,
    pub recent_frame_times_ms: Vec<f64>,
}

fn classify_str(frame_time_ms: f64, target_fps: i64) -> &'static str {
    let fps = target_fps.max(30) as f64;
    let budget = 1000.0 / fps;
    if frame_time_ms <= budget * 1.15 {
        "smooth"
    } else if frame_time_ms <= (budget * 2.15).max(18.0) {
        "caution"
    } else {
        "hitch"
    }
}

/// Classifies a single frame duration in ms relative to `target_fps` (`"smooth"`, `"caution"`, `"hitch"`).
#[uniffi::export]
pub fn sh_set_perf_classify_frame(frame_time_ms: f64, target_fps: i64) -> String {
    classify_str(frame_time_ms, target_fps).to_string()
}

/// Computes FPS, 1% low FPS, average/worst frame times, hitch count, and overall health
/// from chronological frame durations in milliseconds.
#[uniffi::export]
pub fn sh_set_perf_snapshot(recent_frame_times_ms: Vec<f64>, target_fps: i64) -> ShSetPerfSnapshot {
    let safe_fps = target_fps.max(30);
    let target_ms = 1000.0 / (safe_fps as f64);
    if recent_frame_times_ms.is_empty() {
        return ShSetPerfSnapshot {
            fps: 0.0,
            one_percent_low_fps: 0.0,
            avg_frame_time_ms: 0.0,
            worst_frame_time_ms: 0.0,
            hitch_count: 0,
            target_fps: safe_fps,
            target_frame_time_ms: target_ms,
            health: "smooth".into(),
            recent_frame_times_ms: vec![],
        };
    }

    let mut sum_ms = 0.0;
    let mut worst_ms = 0.0;
    let mut hitches: i64 = 0;
    for &ms in &recent_frame_times_ms {
        sum_ms += ms;
        if ms > worst_ms {
            worst_ms = ms;
        }
        if classify_str(ms, safe_fps) == "hitch" {
            hitches += 1;
        }
    }

    let count = recent_frame_times_ms.len();
    let avg_ms = sum_ms / (count as f64);
    let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

    let mut sorted = recent_frame_times_ms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p99_index = (((count - 1) as f64 * 0.99 + 0.999) as usize).min(count - 1);
    let p99_ms = sorted[p99_index];
    let one_percent_low_fps = if p99_ms > 0.0 { 1000.0 / p99_ms } else { 0.0 };

    let health = if hitches > 0 {
        "hitch"
    } else {
        classify_str(avg_ms, safe_fps)
    }
    .to_string();

    ShSetPerfSnapshot {
        fps,
        one_percent_low_fps,
        avg_frame_time_ms: avg_ms,
        worst_frame_time_ms: worst_ms,
        hitch_count: hitches,
        target_fps: safe_fps,
        target_frame_time_ms: target_ms,
        health,
        recent_frame_times_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_120hz_and_single_hitch_and_60hz() {
        let steady = vec![1000.0 / 120.0; 60];
        let snap = sh_set_perf_snapshot(steady, 120);
        assert!((snap.fps - 120.0).abs() < 0.2);
        assert!((snap.one_percent_low_fps - 120.0).abs() < 0.2);
        assert_eq!(snap.hitch_count, 0);
        assert_eq!(snap.health, "smooth");

        let mut with_hitch = vec![1000.0 / 120.0; 59];
        with_hitch.push(1000.0 / 30.0);
        let hsnap = sh_set_perf_snapshot(with_hitch, 120);
        assert_eq!(hsnap.hitch_count, 1);
        assert_eq!(hsnap.health, "hitch");
        assert!((hsnap.one_percent_low_fps - 30.0).abs() < 0.5);

        assert_eq!(sh_set_perf_classify_frame(16.67, 60), "smooth");
        assert_eq!(sh_set_perf_classify_frame(25.0, 60), "caution");
        assert_eq!(sh_set_perf_classify_frame(40.0, 60), "hitch");
        assert_eq!(sh_set_perf_classify_frame(16.67, 120), "caution");
    }
}
