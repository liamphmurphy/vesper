//! Portable PR Guided Review logic: reading order, fold state, viewed counts, and stop navigation
//! (`PRGuideLogic.swift`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub const VIEW_UNVIEWED: &str = "unviewed";
pub const VIEW_VIEWED: &str = "viewed";
pub const VIEW_CHANGED: &str = "changed";
pub const CATEGORY_MECHANICAL: &str = "mechanical";

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrGuideFile {
    pub path: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub view: String,
}

pub type GuideFileLite = EnPrGuideFile;

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrGuideStop {
    pub id: String,
    pub path: String,
}

pub type GuideStopLite = EnPrGuideStop;

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrGuide {
    #[serde(default)]
    pub stops: Vec<EnPrGuideStop>,
    #[serde(default)]
    pub files: Vec<EnPrGuideFile>,
}

pub type GuideLite = EnPrGuide;

/// Returns the index of `path` in `guide.files`, if present.
pub fn find_file_index(path: &str, files: &[GuideFileLite]) -> Option<usize> {
    files.iter().position(|f| f.path == path)
}

/// Returns the indices of `filenames` sorted into guided reading order:
/// files with stops by their riskiest stop, then the rest needing reading, then mechanical files.
pub fn reading_order(filenames: &[String], guide: Option<&GuideLite>) -> Vec<usize> {
    let Some(guide) = guide else {
        return (0..filenames.len()).collect();
    };
    if guide.files.is_empty() {
        return (0..filenames.len()).collect();
    }

    let mut stop_rank: HashMap<&str, usize> = HashMap::new();
    for (index, stop) in guide.stops.iter().enumerate() {
        stop_rank.entry(stop.path.as_str()).or_insert(index);
    }
    let mechanical: HashSet<&str> = guide
        .files
        .iter()
        .filter(|f| f.category == CATEGORY_MECHANICAL)
        .map(|f| f.path.as_str())
        .collect();

    let bucket = |filename: &str| -> (u8, usize) {
        if mechanical.contains(filename) {
            (2, 0)
        } else if let Some(&rank) = stop_rank.get(filename) {
            (0, rank)
        } else {
            (1, 0)
        }
    };

    let mut indexed: Vec<(usize, (u8, usize))> = filenames
        .iter()
        .enumerate()
        .map(|(i, name)| (i, bucket(name.as_str())))
        .collect();
    indexed.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    indexed.into_iter().map(|(i, _)| i).collect()
}

/// Whether a file's diff starts folded: mechanical files or already-viewed files.
pub fn starts_folded(file: Option<&GuideFileLite>) -> bool {
    let Some(file) = file else {
        return false;
    };
    file.category == CATEGORY_MECHANICAL || file.view == VIEW_VIEWED
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingViewedResult {
    pub changed: bool,
    pub file_index: Option<usize>,
    pub new_view: String,
    pub new_viewed_at: String,
    pub viewed_count: usize,
    pub changed_since_viewed_count: usize,
}

/// Computes the updated file view state and summary counts when marking `path` viewed or unviewed.
pub fn setting_viewed(
    viewed: bool,
    path: &str,
    viewed_at: &str,
    files: &[GuideFileLite],
) -> SettingViewedResult {
    let Some(index) = files.iter().position(|f| f.path == path) else {
        let viewed_count = files.iter().filter(|f| f.view == VIEW_VIEWED).count();
        let changed_since_viewed_count = files.iter().filter(|f| f.view == VIEW_CHANGED).count();
        return SettingViewedResult {
            changed: false,
            file_index: None,
            new_view: String::new(),
            new_viewed_at: String::new(),
            viewed_count,
            changed_since_viewed_count,
        };
    };

    let new_view = if viewed { VIEW_VIEWED } else { VIEW_UNVIEWED };
    let new_viewed_at = if viewed { viewed_at } else { "" };

    let mut viewed_count = 0usize;
    let mut changed_since_viewed_count = 0usize;
    for (i, f) in files.iter().enumerate() {
        let v = if i == index {
            new_view
        } else {
            f.view.as_str()
        };
        if v == VIEW_VIEWED {
            viewed_count += 1;
        } else if v == VIEW_CHANGED {
            changed_since_viewed_count += 1;
        }
    }

    SettingViewedResult {
        changed: true,
        file_index: Some(index),
        new_view: new_view.to_string(),
        new_viewed_at: new_viewed_at.to_string(),
        viewed_count,
        changed_since_viewed_count,
    }
}

/// The stop ID `step` places from `current_id` in guide order (wrapping), optionally skipping viewed files.
pub fn next_stop(
    current_id: Option<&str>,
    step: i64,
    guide: &GuideLite,
    skipping_viewed: bool,
) -> Option<String> {
    let mut stops: Vec<&GuideStopLite> = guide.stops.iter().collect();
    if skipping_viewed {
        let viewed: HashSet<&str> = guide
            .files
            .iter()
            .filter(|f| f.view == VIEW_VIEWED)
            .map(|f| f.path.as_str())
            .collect();
        let unread: Vec<&GuideStopLite> = stops
            .iter()
            .copied()
            .filter(|s| !viewed.contains(s.path.as_str()) || Some(s.id.as_str()) == current_id)
            .collect();
        if unread.iter().any(|s| Some(s.id.as_str()) != current_id) {
            stops = unread;
        }
    }
    if stops.is_empty() {
        return None;
    }
    let Some(cur_id) = current_id else {
        return if step < 0 {
            stops.last().map(|s| s.id.clone())
        } else {
            stops.first().map(|s| s.id.clone())
        };
    };
    let Some(index) = stops.iter().position(|s| s.id == cur_id) else {
        return if step < 0 {
            stops.last().map(|s| s.id.clone())
        } else {
            stops.first().map(|s| s.id.clone())
        };
    };
    let count = stops.len() as i64;
    let next_idx = (index as i64 + step).rem_euclid(count) as usize;
    stops.get(next_idx).map(|s| s.id.clone())
}

/// 1-based position of a stop in the guide.
pub fn stop_position(stop_id: Option<&str>, stops: &[GuideStopLite]) -> Option<usize> {
    let id = stop_id?;
    stops.iter().position(|s| s.id == id).map(|idx| idx + 1)
}

/// Formats `"5 of 12 files viewed · 1 changed since · 3 need no reading"`.
pub fn progress_line(
    files: i64,
    viewed: i64,
    changed_since_viewed: i64,
    mechanical: i64,
) -> String {
    let mut parts = vec![format!(
        "{viewed} of {files} {} viewed",
        if files == 1 { "file" } else { "files" }
    )];
    if changed_since_viewed > 0 {
        parts.push(format!("{changed_since_viewed} changed since"));
    }
    if mechanical > 0 {
        parts.push(format!(
            "{mechanical} {} no reading",
            if mechanical == 1 { "needs" } else { "need" }
        ));
    }
    parts.join(" · ")
}

/// Share of non-mechanical files that have been viewed (1.0 when none need reading).
pub fn progress_fraction(files: &[GuideFileLite]) -> f64 {
    let to_read: Vec<&GuideFileLite> = files
        .iter()
        .filter(|f| f.category != CATEGORY_MECHANICAL)
        .collect();
    if to_read.is_empty() {
        return 1.0;
    }
    let viewed = to_read.iter().filter(|f| f.view == VIEW_VIEWED).count();
    viewed as f64 / to_read.len() as f64
}

pub fn level_tone(level: &str) -> &'static str {
    match level.to_lowercase().as_str() {
        "high" => "blocked",
        "medium" => "human",
        _ => "neutral",
    }
}

pub fn level_label(level: &str) -> &'static str {
    match level.to_lowercase().as_str() {
        "high" => "High risk",
        "medium" => "Medium",
        _ => "Low",
    }
}

pub fn evidence_tone(kind: &str) -> &'static str {
    match kind {
        "test" => "done",
        "no_test" | "thread" => "human",
        "finding" => "blocked",
        _ => "neutral",
    }
}

pub fn evidence_symbol(kind: &str) -> &'static str {
    match kind {
        "test" => "testtube.2",
        "no_test" => "exclamationmark.triangle",
        "finding" => "sparkles",
        "thread" => "bubble.left",
        _ => "info.circle",
    }
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrGuideSettingViewedResult {
    pub changed: bool,
    pub file_index: Option<i64>,
    pub new_view: String,
    pub new_viewed_at: String,
    pub viewed_count: i64,
    pub changed_since_viewed_count: i64,
}

#[uniffi::export]
pub fn en_pr_guide_find_file(path: String, files: Vec<EnPrGuideFile>) -> Option<i64> {
    find_file_index(&path, &files).map(|i| i as i64)
}

#[uniffi::export]
pub fn en_pr_guide_reading_order(filenames: Vec<String>, guide: Option<EnPrGuide>) -> Vec<i64> {
    reading_order(&filenames, guide.as_ref())
        .into_iter()
        .map(|i| i as i64)
        .collect()
}

#[uniffi::export]
pub fn en_pr_guide_starts_folded(file: Option<EnPrGuideFile>) -> bool {
    starts_folded(file.as_ref())
}

#[uniffi::export]
pub fn en_pr_guide_setting_viewed(
    viewed: bool,
    path: String,
    viewed_at: String,
    files: Vec<EnPrGuideFile>,
) -> EnPrGuideSettingViewedResult {
    let r = setting_viewed(viewed, &path, &viewed_at, &files);
    EnPrGuideSettingViewedResult {
        changed: r.changed,
        file_index: r.file_index.map(|i| i as i64),
        new_view: r.new_view,
        new_viewed_at: r.new_viewed_at,
        viewed_count: r.viewed_count as i64,
        changed_since_viewed_count: r.changed_since_viewed_count as i64,
    }
}

#[uniffi::export]
pub fn en_pr_guide_next_stop(
    current_id: Option<String>,
    step: i64,
    guide: EnPrGuide,
    skipping_viewed: bool,
) -> Option<String> {
    next_stop(current_id.as_deref(), step, &guide, skipping_viewed)
}

#[uniffi::export]
pub fn en_pr_guide_stop_position(
    stop_id: Option<String>,
    stops: Vec<EnPrGuideStop>,
) -> Option<i64> {
    stop_position(stop_id.as_deref(), &stops).map(|i| i as i64)
}

#[uniffi::export]
pub fn en_pr_guide_progress_line(
    files: i64,
    viewed: i64,
    changed_since_viewed: i64,
    mechanical: i64,
) -> String {
    progress_line(files, viewed, changed_since_viewed, mechanical)
}

#[uniffi::export]
pub fn en_pr_guide_progress_fraction(files: Vec<EnPrGuideFile>) -> f64 {
    progress_fraction(&files)
}

#[uniffi::export]
pub fn en_pr_guide_level_tone(level: String) -> String {
    level_tone(&level).to_string()
}

#[uniffi::export]
pub fn en_pr_guide_level_label(level: String) -> String {
    level_label(&level).to_string()
}

#[uniffi::export]
pub fn en_pr_guide_evidence_tone(kind: String) -> String {
    evidence_tone(&kind).to_string()
}

#[uniffi::export]
pub fn en_pr_guide_evidence_symbol(kind: String) -> String {
    evidence_symbol(&kind).to_string()
}

// --- Wire structs & dispatcher ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindFileReq {
    path: String,
    #[serde(default)]
    files: Vec<GuideFileLite>,
}

#[derive(Serialize)]
struct OptIndexResp {
    index: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingOrderReq {
    filenames: Vec<String>,
    #[serde(default)]
    guide: Option<GuideLite>,
}

#[derive(Serialize)]
struct IndicesResp {
    indices: Vec<usize>,
}

#[derive(Deserialize)]
struct StartsFoldedReq {
    #[serde(default)]
    file: Option<GuideFileLite>,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingViewedReq {
    viewed: bool,
    path: String,
    #[serde(default)]
    viewed_at: String,
    #[serde(default)]
    files: Vec<GuideFileLite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NextStopReq {
    #[serde(default)]
    current_id: Option<String>,
    step: i64,
    guide: GuideLite,
    #[serde(default = "default_true")]
    skipping_viewed: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OptStopIdResp {
    stop_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopPositionReq {
    #[serde(default)]
    stop_id: Option<String>,
    #[serde(default)]
    stops: Vec<GuideStopLite>,
}

#[derive(Serialize)]
struct OptPositionResp {
    position: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressLineReq {
    files: i64,
    viewed: i64,
    changed_since_viewed: i64,
    mechanical: i64,
}

#[derive(Deserialize)]
struct ProgressFractionReq {
    #[serde(default)]
    files: Vec<GuideFileLite>,
}

#[derive(Serialize)]
struct FloatResp {
    value: f64,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "guide.find_file" => {
            let req: FindFileReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIndexResp {
                index: find_file_index(&req.path, &req.files),
            })
            .map_err(|e| e.to_string())
        }
        "guide.reading_order" => {
            let req: ReadingOrderReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let indices = reading_order(&req.filenames, req.guide.as_ref());
            serde_json::to_string(&IndicesResp { indices }).map_err(|e| e.to_string())
        }
        "guide.starts_folded" => {
            let req: StartsFoldedReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: starts_folded(req.file.as_ref()),
            })
            .map_err(|e| e.to_string())
        }
        "guide.setting_viewed" => {
            let req: SettingViewedReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let result = setting_viewed(req.viewed, &req.path, &req.viewed_at, &req.files);
            serde_json::to_string(&result).map_err(|e| e.to_string())
        }
        "guide.next_stop" => {
            let req: NextStopReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let stop_id = next_stop(
                req.current_id.as_deref(),
                req.step,
                &req.guide,
                req.skipping_viewed,
            );
            serde_json::to_string(&OptStopIdResp { stop_id }).map_err(|e| e.to_string())
        }
        "guide.stop_position" => {
            let req: StopPositionReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let position = stop_position(req.stop_id.as_deref(), &req.stops);
            serde_json::to_string(&OptPositionResp { position }).map_err(|e| e.to_string())
        }
        "guide.progress_line" => {
            let req: ProgressLineReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = progress_line(
                req.files,
                req.viewed,
                req.changed_since_viewed,
                req.mechanical,
            );
            serde_json::to_string(&StringResp { value }).map_err(|e| e.to_string())
        }
        "guide.progress_fraction" => {
            let req: ProgressFractionReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&FloatResp {
                value: progress_fraction(&req.files),
            })
            .map_err(|e| e.to_string())
        }
        "guide.level_tone" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: level_tone(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "guide.level_label" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: level_label(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "guide.evidence_tone" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: evidence_tone(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "guide.evidence_symbol" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: evidence_symbol(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown guide op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_guide() -> GuideLite {
        GuideLite {
            stops: vec![
                GuideStopLite {
                    id: "server/auth/login.go#0".to_string(),
                    path: "server/auth/login.go".to_string(),
                },
                GuideStopLite {
                    id: "server/widgets/format.go#0".to_string(),
                    path: "server/widgets/format.go".to_string(),
                },
                GuideStopLite {
                    id: "server/auth/login.go#1".to_string(),
                    path: "server/auth/login.go".to_string(),
                },
                GuideStopLite {
                    id: "README.md#0".to_string(),
                    path: "README.md".to_string(),
                },
            ],
            files: vec![
                GuideFileLite {
                    path: "README.md".to_string(),
                    category: "docs".to_string(),
                    view: VIEW_UNVIEWED.to_string(),
                },
                GuideFileLite {
                    path: "go.sum".to_string(),
                    category: CATEGORY_MECHANICAL.to_string(),
                    view: VIEW_UNVIEWED.to_string(),
                },
                GuideFileLite {
                    path: "server/auth/login.go".to_string(),
                    category: "code".to_string(),
                    view: VIEW_UNVIEWED.to_string(),
                },
                GuideFileLite {
                    path: "server/widgets/format.go".to_string(),
                    category: "code".to_string(),
                    view: VIEW_UNVIEWED.to_string(),
                },
            ],
        }
    }

    #[test]
    fn reading_order_puts_risk_first_and_mechanical_last() {
        let names: Vec<String> = vec![
            "README.md".to_string(),
            "go.sum".to_string(),
            "server/auth/login.go".to_string(),
            "server/widgets/format.go".to_string(),
        ];
        let g = sample_guide();
        let ordered: Vec<&str> = reading_order(&names, Some(&g))
            .into_iter()
            .map(|i| names[i].as_str())
            .collect();
        assert_eq!(
            ordered,
            vec![
                "server/auth/login.go",
                "server/widgets/format.go",
                "README.md",
                "go.sum"
            ]
        );
        assert_eq!(reading_order(&names, None), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fold_state_and_viewed_counts() {
        let mut g = sample_guide();
        g.files[2].view = VIEW_VIEWED.to_string();
        g.files[3].view = VIEW_CHANGED.to_string();

        assert!(starts_folded(Some(&g.files[1])));
        assert!(starts_folded(Some(&g.files[2])));
        assert!(!starts_folded(Some(&g.files[3])));
        assert!(!starts_folded(Some(&g.files[0])));
        assert!(!starts_folded(None));

        let res = setting_viewed(
            true,
            "server/widgets/format.go",
            "2026-12-05T09:00:00Z",
            &g.files,
        );
        assert!(res.changed);
        assert_eq!(res.file_index, Some(3));
        assert_eq!(res.viewed_count, 2);
        assert_eq!(res.changed_since_viewed_count, 0);

        let unknown = setting_viewed(true, "nope.go", "", &g.files);
        assert!(!unknown.changed);
    }

    #[test]
    fn stop_navigation_wraps_and_skips_viewed() {
        let mut g = sample_guide();
        assert_eq!(
            next_stop(None, 1, &g, true).as_deref(),
            Some("server/auth/login.go#0")
        );
        assert_eq!(
            next_stop(Some("server/auth/login.go#0"), -1, &g, true).as_deref(),
            Some("README.md#0")
        );
        assert_eq!(
            next_stop(Some("README.md#0"), 1, &g, true).as_deref(),
            Some("server/auth/login.go#0")
        );

        g.files[2].view = VIEW_VIEWED.to_string();
        assert_eq!(
            next_stop(None, 1, &g, true).as_deref(),
            Some("server/widgets/format.go#0")
        );
        assert_eq!(
            next_stop(Some("server/widgets/format.go#0"), 1, &g, false).as_deref(),
            Some("server/auth/login.go#1")
        );
        assert_eq!(
            stop_position(Some("server/widgets/format.go#0"), &g.stops),
            Some(2)
        );
    }

    #[test]
    fn progress_line_and_fraction() {
        let mut g = sample_guide();
        assert_eq!(progress_fraction(&g.files), 0.0);
        g.files[0].view = VIEW_VIEWED.to_string();
        assert!((progress_fraction(&g.files) - (1.0 / 3.0)).abs() < 1e-6);
        assert_eq!(
            progress_line(4, 1, 2, 1),
            "1 of 4 files viewed · 2 changed since · 1 needs no reading"
        );
        assert_eq!(progress_fraction(&[]), 1.0);
    }
}
