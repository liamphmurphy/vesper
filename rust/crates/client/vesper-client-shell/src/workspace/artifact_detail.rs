//! Pure geometry, routing, file-classification, and nav rules for `/artifacts/:id`
//! and `/artifacts/:id/review` (`ArtifactDetailLogic.swift`).

use regex::Regex;

pub const MIN_SCALE: f64 = 0.05;
pub const MAX_SCALE: f64 = 8.0;
pub const FIT_PAD: f64 = 32.0;
pub const DEFAULT_WIDTH: f64 = 1280.0;
pub const DEFAULT_HEIGHT: f64 = 800.0;
pub const NAV_ID: &str = "artifact-detail";
pub const BACK_TO_LIBRARY_ACTION: &str = "back-library";
pub const VERSION_PREFIX: &str = "ver:";
pub const LINK_PREFIX: &str = "link:";

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsMockupSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsMockupCamera {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsMockupFraction {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactVersionRef {
    pub id: String,
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavVersionInput {
    pub id: String,
    pub seq: i64,
    pub label: String,
    pub note: String,
    pub review_state: Option<String>,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavBacklinkInput {
    pub href: Option<String>,
    pub title: String,
    pub display_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    pub status_tone: Option<String>,
    pub trailing: Option<String>,
    pub href: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavSection {
    pub id: String,
    pub title: Option<String>,
    pub items: Vec<ShWsArtifactNavItem>,
    pub badge_text: Option<String>,
    pub empty_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsArtifactNavModel {
    pub id: String,
    pub title: String,
    pub sections: Vec<ShWsArtifactNavSection>,
    pub selected_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsArtifactNavAction {
    BackToLibrary,
    SelectVersion { version_id: String },
    OpenLink { href: String, new_tab: bool },
}

fn is_url_path_allowed(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
        )
}

fn percent_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if is_url_path_allowed(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn is_unreserved_segment(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

pub(crate) fn escape_api_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if is_unreserved_segment(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Wiki pages live at `/wiki/<path>`; `/artifacts/:id` still renders them when `?versions=1`.
#[uniffi::export]
pub fn sh_ws_artifact_wiki_redirect_path(
    artifact_type: String,
    path: Option<String>,
    show_versions: bool,
) -> Option<String> {
    if artifact_type != "note" || show_versions {
        return None;
    }
    let path = path?;
    if path.is_empty() {
        return None;
    }
    let encoded: Vec<String> = path
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(percent_encode_path_segment)
        .collect();
    Some(format!("/wiki/{}", encoded.join("/")))
}

#[uniffi::export(default(download = false))]
pub fn sh_ws_artifact_content_path(
    artifact_id: String,
    version_id: String,
    download: bool,
) -> String {
    let base = format!(
        "/api/v1/artifacts/{}/versions/{}/content",
        escape_api_path_segment(&artifact_id),
        escape_api_path_segment(&version_id)
    );
    if download {
        format!("{base}?download=1")
    } else {
        base
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_is_image(content_type: String) -> bool {
    content_type.to_ascii_lowercase().starts_with("image/")
}

#[uniffi::export]
pub fn sh_ws_artifact_is_inline_video(content_type: String) -> bool {
    content_type.eq_ignore_ascii_case("video/mp4")
}

#[uniffi::export(default(filename = None))]
pub fn sh_ws_artifact_is_pdf(content_type: String, filename: Option<String>) -> bool {
    let lower = content_type.to_ascii_lowercase();
    if lower == "application/pdf" || lower.starts_with("application/pdf;") {
        return true;
    }
    if let Some(name) = filename
        && name.to_ascii_lowercase().ends_with(".pdf")
    {
        return true;
    }
    false
}

/// Picks the default comparison version ID: chosen if valid, else the version just before `primary`,
/// else the first other version.
#[uniffi::export]
pub fn sh_ws_artifact_compare_version_id(
    primary_id: String,
    primary_seq: i64,
    versions: Vec<ShWsArtifactVersionRef>,
    chosen_id: Option<String>,
) -> Option<String> {
    let others: Vec<&ShWsArtifactVersionRef> =
        versions.iter().filter(|v| v.id != primary_id).collect();
    if others.is_empty() {
        return None;
    }
    if let Some(chosen) = chosen_id
        && let Some(found) = others.iter().find(|v| v.id == chosen)
    {
        return Some(found.id.clone());
    }
    if let Some(prev) = others.iter().find(|v| v.seq < primary_seq) {
        return Some(prev.id.clone());
    }
    others.first().map(|v| v.id.clone())
}

/// Extracts intrinsic dimensions from root `<svg>` width/height or `viewBox`, falling back to 1280x800.
#[uniffi::export]
pub fn sh_ws_artifact_svg_size(source: String) -> ShWsMockupSize {
    let default_size = ShWsMockupSize {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
    };
    let Ok(tag_re) = Regex::new(r"(?i)<svg\b[^>]*>") else {
        return default_size;
    };
    let Some(tag_match) = tag_re.find(&source) else {
        return default_size;
    };
    let tag = tag_match.as_str();

    let attr = |name: &str| -> Option<String> {
        let pattern = format!(r#"(?i)\s{}\s*=\s*(?:"([^"]*)"|'([^']*)')"#, name);
        let re = Regex::new(&pattern).ok()?;
        let caps = re.captures(tag)?;
        caps.get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str().to_string())
    };

    let len_re = Regex::new(r"(?i)^\d+(?:\.\d+)?(?:\s*px)?$").ok();
    let parse_length = |raw: Option<String>| -> Option<f64> {
        let raw = raw?;
        let trimmed = raw.trim();
        if !len_re.as_ref()?.is_match(trimmed) {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let num_str = lower.replace("px", "");
        let val: f64 = num_str.trim().parse().ok()?;
        if val > 0.0 && val.is_finite() {
            Some(val)
        } else {
            None
        }
    };

    let mut vb_size: Option<ShWsMockupSize> = None;
    if let Some(vb) = attr("viewBox") {
        let nums: Vec<f64> = vb
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        if nums.len() == 4 && nums.iter().all(|n| n.is_finite()) && nums[2] > 0.0 && nums[3] > 0.0 {
            vb_size = Some(ShWsMockupSize {
                width: nums[2],
                height: nums[3],
            });
        }
    }

    let w = parse_length(attr("width"));
    let h = parse_length(attr("height"));
    match (w, h) {
        (Some(width), Some(height)) => ShWsMockupSize { width, height },
        (Some(width), None) => {
            let height = vb_size
                .map(|vb| width * vb.height / vb.width)
                .unwrap_or(default_size.height);
            ShWsMockupSize { width, height }
        }
        (None, Some(height)) => {
            let width = vb_size
                .map(|vb| height * vb.width / vb.height)
                .unwrap_or(default_size.width);
            ShWsMockupSize { width, height }
        }
        (None, None) => vb_size.unwrap_or(default_size),
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_clamp_scale(scale: f64) -> f64 {
    scale.clamp(MIN_SCALE, MAX_SCALE)
}

#[uniffi::export]
pub fn sh_ws_artifact_fit_view(
    drawing: ShWsMockupSize,
    viewport: ShWsMockupSize,
    pad: f64,
) -> ShWsMockupCamera {
    if drawing.width <= 0.0
        || drawing.height <= 0.0
        || viewport.width <= 0.0
        || viewport.height <= 0.0
    {
        return ShWsMockupCamera {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
        };
    }
    let scale = sh_ws_artifact_clamp_scale(
        ((viewport.width - 2.0 * pad) / drawing.width)
            .min((viewport.height - 2.0 * pad) / drawing.height),
    );
    ShWsMockupCamera {
        x: (viewport.width - drawing.width * scale) / 2.0,
        y: (viewport.height - drawing.height * scale) / 2.0,
        scale,
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_actual_view(
    drawing: ShWsMockupSize,
    viewport: ShWsMockupSize,
    pad: f64,
) -> ShWsMockupCamera {
    let axis = |d: f64, v: f64| -> f64 {
        if d <= v - 2.0 * pad {
            (v - d) / 2.0
        } else {
            pad
        }
    };
    ShWsMockupCamera {
        x: axis(drawing.width, viewport.width),
        y: axis(drawing.height, viewport.height),
        scale: 1.0,
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_zoom_at(
    camera: ShWsMockupCamera,
    factor: f64,
    px: f64,
    py: f64,
) -> ShWsMockupCamera {
    let scale = sh_ws_artifact_clamp_scale(camera.scale * factor);
    let k = scale / camera.scale;
    ShWsMockupCamera {
        x: px - (px - camera.x) * k,
        y: py - (py - camera.y) * k,
        scale,
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_pan_by(camera: ShWsMockupCamera, dx: f64, dy: f64) -> ShWsMockupCamera {
    ShWsMockupCamera {
        x: camera.x + dx,
        y: camera.y + dy,
        scale: camera.scale,
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_to_fraction(
    camera: ShWsMockupCamera,
    drawing: ShWsMockupSize,
    px: f64,
    py: f64,
) -> Option<ShWsMockupFraction> {
    if drawing.width <= 0.0 || drawing.height <= 0.0 || camera.scale <= 0.0 {
        return None;
    }
    let x = (px - camera.x) / (drawing.width * camera.scale);
    let y = (py - camera.y) / (drawing.height * camera.scale);
    if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
        return None;
    }
    Some(ShWsMockupFraction { x, y })
}

#[uniffi::export]
pub fn sh_ws_artifact_from_fraction(
    camera: ShWsMockupCamera,
    drawing: ShWsMockupSize,
    fraction: ShWsMockupFraction,
) -> ShWsMockupFraction {
    ShWsMockupFraction {
        x: camera.x + fraction.x * drawing.width * camera.scale,
        y: camera.y + fraction.y * drawing.height * camera.scale,
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_round4(n: f64) -> f64 {
    (n * 10_000.0).round() / 10_000.0
}

#[uniffi::export]
pub fn sh_ws_artifact_build_nav_model(
    has_artifact: bool,
    title: String,
    current_version_id: Option<String>,
    selected_version_id: Option<String>,
    mut versions: Vec<ShWsArtifactNavVersionInput>,
    backlinks: Vec<ShWsArtifactNavBacklinkInput>,
) -> ShWsArtifactNavModel {
    let mut sections: Vec<ShWsArtifactNavSection> = Vec::new();
    if has_artifact {
        versions.sort_by_key(|a| std::cmp::Reverse(a.seq));
        let version_items: Vec<ShWsArtifactNavItem> = versions
            .into_iter()
            .map(|v| {
                let status_tone = v.review_state.as_deref().map(|st| match st {
                    "approved" => "done".to_string(),
                    "changes_requested" => "human".to_string(),
                    _ => "neutral".to_string(),
                });
                ShWsArtifactNavItem {
                    id: format!("{VERSION_PREFIX}{}", v.id),
                    title: if v.label.is_empty() {
                        format!("v{}", v.seq)
                    } else {
                        v.label
                    },
                    subtitle: if v.note.is_empty() {
                        None
                    } else {
                        Some(v.note)
                    },
                    icon: None,
                    status_tone,
                    trailing: if v.is_current {
                        Some("Current".to_string())
                    } else {
                        None
                    },
                    href: None,
                }
            })
            .collect();
        let v_badge = if version_items.is_empty() {
            None
        } else {
            Some(version_items.len().to_string())
        };
        sections.push(ShWsArtifactNavSection {
            id: "versions".to_string(),
            title: Some("Versions".to_string()),
            items: version_items,
            badge_text: v_badge,
            empty_text: Some("No versions.".to_string()),
        });

        let linked: Vec<ShWsArtifactNavItem> = backlinks
            .into_iter()
            .filter_map(|m| {
                let href = m.href?;
                if href.is_empty() {
                    return None;
                }
                Some(ShWsArtifactNavItem {
                    id: format!("{LINK_PREFIX}{href}"),
                    title: m.title,
                    subtitle: m.display_id,
                    icon: Some("link".to_string()),
                    status_tone: None,
                    trailing: None,
                    href: Some(href),
                })
            })
            .collect();
        if !linked.is_empty() {
            let count = linked.len().to_string();
            sections.push(ShWsArtifactNavSection {
                id: "backlinks".to_string(),
                title: Some("Referenced by".to_string()),
                items: linked,
                badge_text: Some(count),
                empty_text: None,
            });
        }
    } else {
        sections.push(ShWsArtifactNavSection {
            id: "loading".to_string(),
            title: None,
            items: vec![],
            badge_text: None,
            empty_text: Some("Loading\u{2026}".to_string()),
        });
    }

    let active_ver_id = selected_version_id.or(current_version_id);
    ShWsArtifactNavModel {
        id: NAV_ID.to_string(),
        title,
        sections,
        selected_id: active_ver_id.map(|id| format!("{VERSION_PREFIX}{id}")),
    }
}

#[uniffi::export]
pub fn sh_ws_artifact_nav_action(
    command_kind: String,
    navigator_id: String,
    item_or_action_id: String,
    new_tab: bool,
) -> Option<ShWsArtifactNavAction> {
    if navigator_id != NAV_ID {
        return None;
    }
    match command_kind.as_str() {
        "navAction" => {
            if item_or_action_id == BACK_TO_LIBRARY_ACTION {
                Some(ShWsArtifactNavAction::BackToLibrary)
            } else {
                None
            }
        }
        "navActivate" => {
            if let Some(ver) = item_or_action_id.strip_prefix(VERSION_PREFIX) {
                Some(ShWsArtifactNavAction::SelectVersion {
                    version_id: ver.to_string(),
                })
            } else {
                item_or_action_id.strip_prefix(LINK_PREFIX).map(|href| {
                    ShWsArtifactNavAction::OpenLink {
                        href: href.to_string(),
                        new_tab,
                    }
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_size_parsing() {
        assert_eq!(
            sh_ws_artifact_svg_size(
                r#"<svg width="640" height="480" viewBox="0 0 100 100"></svg>"#.into()
            ),
            ShWsMockupSize {
                width: 640.0,
                height: 480.0
            }
        );
        assert_eq!(
            sh_ws_artifact_svg_size(r#"<svg width="100%" viewBox="0 0 800 600"></svg>"#.into()),
            ShWsMockupSize {
                width: 800.0,
                height: 600.0
            }
        );
        assert_eq!(
            sh_ws_artifact_svg_size(r#"<svg width="400px" viewBox="0 0 200 100"></svg>"#.into()),
            ShWsMockupSize {
                width: 400.0,
                height: 200.0
            }
        );
        assert_eq!(
            sh_ws_artifact_svg_size("not an svg".into()),
            ShWsMockupSize {
                width: 1280.0,
                height: 800.0
            }
        );
    }

    #[test]
    fn camera_fit_zoom_and_fraction_round_trip() {
        let drawing = ShWsMockupSize {
            width: 1000.0,
            height: 500.0,
        };
        let viewport = ShWsMockupSize {
            width: 1064.0,
            height: 600.0,
        };
        let fit = sh_ws_artifact_fit_view(drawing, viewport, FIT_PAD);
        assert!((fit.scale - 1.0).abs() < 0.001);
        assert!((fit.x - 32.0).abs() < 0.001);
        assert!((fit.y - 50.0).abs() < 0.001);

        let frac = sh_ws_artifact_to_fraction(fit, drawing, 532.0, 300.0).unwrap();
        let zoomed = sh_ws_artifact_zoom_at(fit, 2.0, 532.0, 300.0);
        let back = sh_ws_artifact_from_fraction(zoomed, drawing, frac);
        assert!((back.x - 532.0).abs() < 0.001);
        assert!((back.y - 300.0).abs() < 0.001);

        assert!(sh_ws_artifact_to_fraction(fit, drawing, 5.0, 5.0).is_none());
    }

    #[test]
    fn wiki_redirect_and_classifiers() {
        assert_eq!(
            sh_ws_artifact_wiki_redirect_path(
                "note".into(),
                Some("guides/setup guide".into()),
                false
            ),
            Some("/wiki/guides/setup%20guide".into())
        );
        assert_eq!(
            sh_ws_artifact_wiki_redirect_path("note".into(), Some("guides/setup".into()), true),
            None
        );
        assert_eq!(
            sh_ws_artifact_wiki_redirect_path("spec".into(), Some("guides/setup".into()), false),
            None
        );
        assert!(sh_ws_artifact_is_pdf("application/pdf".into(), None));
        assert!(sh_ws_artifact_is_pdf(
            "application/octet-stream".into(),
            Some("Report.PDF".into())
        ));
        assert!(sh_ws_artifact_is_image("image/png".into()));
        assert!(sh_ws_artifact_is_inline_video("video/mp4".into()));
        assert!(!sh_ws_artifact_is_inline_video("video/webm".into()));
    }

    #[test]
    fn nav_model_and_actions() {
        let nav = sh_ws_artifact_build_nav_model(
            true,
            "Sidebar spec".into(),
            Some("v2".into()),
            Some("v1".into()),
            vec![
                ShWsArtifactNavVersionInput {
                    id: "v1".into(),
                    seq: 1,
                    label: "v1".into(),
                    note: "Initial".into(),
                    review_state: None,
                    is_current: false,
                },
                ShWsArtifactNavVersionInput {
                    id: "v2".into(),
                    seq: 2,
                    label: "v2".into(),
                    note: "Revised".into(),
                    review_state: Some("approved".into()),
                    is_current: true,
                },
            ],
            vec![ShWsArtifactNavBacklinkInput {
                href: Some("/tickets/PAY-7".into()),
                title: "Wire sidebar".into(),
                display_id: Some("PAY-7".into()),
            }],
        );
        assert_eq!(nav.selected_id.as_deref(), Some("ver:v1"));
        assert_eq!(nav.sections.len(), 2);
        assert_eq!(nav.sections[0].items[0].id, "ver:v2");
        assert_eq!(
            nav.sections[0].items[0].trailing.as_deref(),
            Some("Current")
        );
        assert_eq!(
            nav.sections[0].items[0].status_tone.as_deref(),
            Some("done")
        );

        assert_eq!(
            sh_ws_artifact_nav_action(
                "navAction".into(),
                NAV_ID.into(),
                BACK_TO_LIBRARY_ACTION.into(),
                false
            ),
            Some(ShWsArtifactNavAction::BackToLibrary)
        );
        assert_eq!(
            sh_ws_artifact_nav_action("navActivate".into(), NAV_ID.into(), "ver:v1".into(), false),
            Some(ShWsArtifactNavAction::SelectVersion {
                version_id: "v1".into()
            })
        );
        assert_eq!(
            sh_ws_artifact_nav_action(
                "navActivate".into(),
                NAV_ID.into(),
                "link:/tickets/PAY-7".into(),
                true
            ),
            Some(ShWsArtifactNavAction::OpenLink {
                href: "/tickets/PAY-7".into(),
                new_tab: true
            })
        );
    }
}
