//! Shared model and fullscreen lightbox for workflow run artifacts (images and
//! step documents). Used from both the Chat workflow card and the Workflow Run
//! page so clicking any artifact gives the same zoom, compare, filmstrip,
//! copy, Library, and download experience.
use super::*;
use crate::live::Client;
use crate::shell::style as hig;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::{Cursor, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    rc::Rc,
    sync::Arc,
};

const FILMSTRIP_HEIGHT: f32 = 96.;

pub(in crate::shell) type PreviewCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub(in crate::shell) type LibraryCallback = Rc<dyn Fn(&mut Window, &mut App)>;
pub(in crate::shell) type StatusCallback = Rc<dyn Fn(Option<String>, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum RunArtifactKind {
    Image {
        image_id: String,
        content_type: String,
        preview_path: String,
    },
    Document {
        text: String,
        excerpt: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct RunArtifact {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub step_title: String,
    pub step_index: usize,
    pub attempt: i64,
    pub max_attempt: i64,
    pub filename: String,
    pub size_bytes: i64,
    pub approved: bool,
    pub superseded: bool,
    pub saved_to_library: bool,
    pub approval_note: Option<String>,
    pub kind: RunArtifactKind,
}

impl RunArtifact {
    pub fn is_image(&self) -> bool {
        matches!(self.kind, RunArtifactKind::Image { .. })
    }

    pub fn preview_path(&self) -> Option<&str> {
        match &self.kind {
            RunArtifactKind::Image { preview_path, .. } => Some(preview_path.as_str()),
            RunArtifactKind::Document { .. } => None,
        }
    }

    pub fn attempt_badge(&self) -> (String, u32) {
        if self.superseded {
            (
                format!("Attempt {} · Superseded", self.attempt),
                hig::ORANGE,
            )
        } else if self.approved && self.max_attempt > 1 {
            (format!("Attempt {} · Approved", self.attempt), hig::GREEN)
        } else if self.approved {
            ("Approved".into(), hig::GREEN)
        } else if self.max_attempt > 1 {
            (format!("Attempt {} · Final", self.attempt), hig::BLUE)
        } else if self.attempt > 1 {
            (format!("Attempt {}", self.attempt), hig::BLUE)
        } else {
            (self.step_title.clone(), hig::BLUE)
        }
    }

    pub fn format_short(&self) -> &'static str {
        match &self.kind {
            RunArtifactKind::Image { content_type, .. } => {
                if content_type.contains("jpeg") || content_type.contains("jpg") {
                    "JPEG"
                } else if content_type.contains("webp") {
                    "WEBP"
                } else if content_type.contains("gif") {
                    "GIF"
                } else {
                    "PNG"
                }
            }
            RunArtifactKind::Document { .. } => "MD",
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(in crate::shell) fn has_saved_library_step(run: &Value) -> bool {
    let library_nodes: HashSet<&str> = run["graph"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["type"] == "library")
        .filter_map(|n| n["id"].as_str())
        .collect();
    if library_nodes.is_empty() {
        return false;
    }
    run["steps"].as_array().into_iter().flatten().any(|step| {
        step["state"] == "done"
            && step["node_id"]
                .as_str()
                .is_some_and(|id| library_nodes.contains(id))
    })
}

pub(in crate::shell) fn approval_summary(run: &Value) -> Option<(String, String)> {
    let nodes = run["graph"]["nodes"].as_array()?;
    let gate_titles: HashMap<&str, String> = nodes
        .iter()
        .filter(|n| n["type"] == "gate")
        .filter_map(|n| {
            let id = n["id"].as_str()?;
            let title = n["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_owned();
            Some((id, title))
        })
        .collect();
    run["steps"].as_array()?.iter().rev().find_map(|step| {
        let node_id = step["node_id"].as_str()?;
        let title = gate_titles.get(node_id)?;
        let note = step["note"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((title.clone(), note.to_owned()))
    })
}

pub(in crate::shell) fn format_bytes(size: i64) -> String {
    let size = size.max(0) as f64;
    if size >= 1024. * 1024. {
        format!("{:.1} MB", size / (1024. * 1024.))
    } else if size >= 1024. {
        format!("{:.1} KB", size / 1024.)
    } else {
        format!("{} B", size as i64)
    }
}

pub(in crate::shell) fn format_duration(created_at: &str, finished_at: &str) -> Option<String> {
    let start: jiff::Timestamp = created_at.parse().ok()?;
    let end: jiff::Timestamp = finished_at.parse().ok()?;
    let secs = end.as_second().saturating_sub(start.as_second());
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            Some(format!("{mins}m"))
        } else {
            Some(format!("{mins}m {rem}s"))
        }
    } else {
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        Some(format!("{hrs}h {mins}m"))
    }
}

pub(in crate::shell) fn image_dimensions(image: &Image) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(image.bytes()))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|&(w, h)| w > 0 && h > 0)
}

fn excerpt_lines(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .join("\n")
}

fn slug_filename(title: &str, ext: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        format!("artifact.{ext}")
    } else {
        format!("{slug}.{ext}")
    }
}

/// Collect all image and document artifacts from a workflow run JSON payload,
/// ordered with the latest / approved images first, followed by superseded
/// attempts and rich step text outputs.
pub(in crate::shell) fn collect_run_artifacts(run: &Value) -> Vec<RunArtifact> {
    let Some(run_id) = run["id"].as_str().filter(|id| valid_id(id)) else {
        return Vec::new();
    };
    let nodes = run["graph"]["nodes"].as_array();
    let mut node_meta: HashMap<&str, (usize, String, &str)> = HashMap::new();
    if let Some(nodes) = nodes {
        for (idx, node) in nodes.iter().filter(|n| n["type"] != "trigger").enumerate() {
            if let Some(id) = node["id"].as_str() {
                let title = node["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_owned();
                let kind = node["type"].as_str().unwrap_or("");
                node_meta.insert(id, (idx + 1, title, kind));
            }
        }
    }
    let saved_to_library = has_saved_library_step(run);
    let gate_approved = run["state"] == "done"
        || run["steps"].as_array().into_iter().flatten().any(|step| {
            step["decision"] == "approve"
                || (step["state"] == "done"
                    && step["node_id"]
                        .as_str()
                        .and_then(|id| node_meta.get(id))
                        .is_some_and(|(_, _, kind)| *kind == "gate"))
        });
    let approval_note = approval_summary(run).map(|(_, note)| note);

    // Gather all images from run["images"] and fallback to steps[].images.
    let mut seen_images: HashSet<String> = HashSet::new();
    let mut raw_images: Vec<(&Value, Option<&str>, Option<i64>)> = Vec::new();
    for img in run["images"].as_array().into_iter().flatten() {
        if let Some(id) = img["id"].as_str().filter(|id| valid_id(id))
            && seen_images.insert(id.to_owned())
        {
            raw_images.push((img, None, None));
        }
    }
    for step in run["steps"].as_array().into_iter().flatten() {
        let step_node = step["node_id"].as_str();
        let step_attempt = step["attempt"].as_i64();
        for img in step["images"].as_array().into_iter().flatten() {
            if let Some(id) = img["id"].as_str().filter(|id| valid_id(id))
                && seen_images.insert(id.to_owned())
            {
                raw_images.push((img, step_node, step_attempt));
            }
        }
    }

    let mut max_attempt_by_node: HashMap<&str, i64> = HashMap::new();
    for (img, fallback_node, fallback_attempt) in &raw_images {
        let node_id = img["node_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(*fallback_node)
            .unwrap_or("");
        let attempt = img["attempt"]
            .as_i64()
            .or(*fallback_attempt)
            .unwrap_or(1)
            .max(1);
        let entry = max_attempt_by_node.entry(node_id).or_insert(attempt);
        if attempt > *entry {
            *entry = attempt;
        }
    }

    let mut images: Vec<RunArtifact> = raw_images
        .into_iter()
        .filter_map(|(img, fallback_node, fallback_attempt)| {
            let image_id = img["id"].as_str().filter(|id| valid_id(id))?.to_owned();
            let node_id = img["node_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(fallback_node)
                .unwrap_or("")
                .to_owned();
            let attempt = img["attempt"]
                .as_i64()
                .or(fallback_attempt)
                .unwrap_or(1)
                .max(1);
            let max_attempt = *max_attempt_by_node
                .get(node_id.as_str())
                .unwrap_or(&attempt);
            let (step_index, step_title) = node_meta
                .get(node_id.as_str())
                .map(|(i, t, _)| (*i, t.clone()))
                .unwrap_or_else(|| {
                    (
                        0,
                        if node_id.is_empty() {
                            "Workflow image".into()
                        } else {
                            node_id.clone()
                        },
                    )
                });
            let filename = img["filename"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("artifact.png")
                .to_owned();
            let content_type = img["content_type"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("image/png")
                .to_owned();
            let size_bytes = img["size_bytes"].as_i64().unwrap_or(0);
            let superseded = attempt < max_attempt;
            let approved = !superseded && gate_approved;
            let preview_path = format!("/api/v1/workflow-runs/{run_id}/images/{image_id}/content");
            Some(RunArtifact {
                id: format!("img:{image_id}"),
                run_id: run_id.to_owned(),
                node_id,
                step_title,
                step_index,
                attempt,
                max_attempt,
                filename,
                size_bytes,
                approved,
                superseded,
                saved_to_library: saved_to_library && !superseded,
                approval_note: (!superseded).then(|| approval_note.clone()).flatten(),
                kind: RunArtifactKind::Image {
                    image_id,
                    content_type,
                    preview_path,
                },
            })
        })
        .collect();

    // Latest attempts first (non-superseded before superseded, then highest attempt first).
    images.sort_by(|a, b| {
        a.superseded
            .cmp(&b.superseded)
            .then_with(|| b.attempt.cmp(&a.attempt))
            .then_with(|| a.step_index.cmp(&b.step_index))
    });

    // Collect meaningful text / Markdown outputs from completed agent/enrich/wiki steps.
    let mut latest_text_by_node: HashMap<&str, &Value> = HashMap::new();
    for step in run["steps"].as_array().into_iter().flatten() {
        let Some(node_id) = step["node_id"].as_str() else {
            continue;
        };
        let node_type = node_meta.get(node_id).map(|(_, _, k)| *k).unwrap_or("");
        if matches!(node_type, "trigger" | "gate" | "library" | "chat") {
            continue;
        }
        let output = step["output"].as_str().map(str::trim).unwrap_or("");
        if output.len() < 24 {
            continue;
        }
        let attempt = step["attempt"].as_i64().unwrap_or(1);
        let replace = latest_text_by_node
            .get(node_id)
            .is_none_or(|prev| attempt >= prev["attempt"].as_i64().unwrap_or(0));
        if replace {
            latest_text_by_node.insert(node_id, step);
        }
    }

    let mut docs: Vec<RunArtifact> = latest_text_by_node
        .into_iter()
        .map(|(node_id, step)| {
            let (step_index, step_title) = node_meta
                .get(node_id)
                .map(|(i, t, _)| (*i, t.clone()))
                .unwrap_or_else(|| (0, node_id.to_owned()));
            let attempt = step["attempt"].as_i64().unwrap_or(1).max(1);
            let text = step["output"].as_str().unwrap_or("").trim().to_owned();
            let size_bytes = text.len() as i64;
            let excerpt = excerpt_lines(&text);
            let filename = slug_filename(&step_title, "md");
            RunArtifact {
                id: format!("doc:{node_id}:{attempt}"),
                run_id: run_id.to_owned(),
                node_id: node_id.to_owned(),
                step_title,
                step_index,
                attempt,
                max_attempt: attempt,
                filename,
                size_bytes,
                approved: false,
                superseded: false,
                saved_to_library: false,
                approval_note: None,
                kind: RunArtifactKind::Document { text, excerpt },
            }
        })
        .collect();
    docs.sort_by_key(|d| d.step_index);

    images.extend(docs);
    images
}

/// Sanitize a filename and save bytes via native save dialog.
pub(in crate::shell) fn download_artifact(
    artifact: &RunArtifact,
    client: Option<Client>,
    cached: Option<Arc<Image>>,
    _w: &mut Window,
    cx: &mut App,
    on_status: StatusCallback,
) {
    let suggested = clean_filename(&artifact.filename);
    let dir = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
    let pick = cx.prompt_for_new_path(&dir, Some(&suggested));
    let artifact = artifact.clone();
    cx.spawn(async move |cx| {
        let Some(path) = pick.await.ok().and_then(Result::ok).flatten() else {
            return;
        };
        let bytes: Result<Vec<u8>, &'static str> = match &artifact.kind {
            RunArtifactKind::Document { text, .. } => Ok(text.as_bytes().to_vec()),
            RunArtifactKind::Image { image_id, .. } => {
                if let Some(client) = client {
                    let rx = client.workflow_image_bytes(artifact.run_id.clone(), image_id.clone());
                    match rx.recv().await {
                        Ok(Ok(data)) if !data.is_empty() => Ok(data),
                        _ => cached
                            .map(|im| im.bytes().to_vec())
                            .ok_or("Could not fetch image"),
                    }
                } else {
                    cached
                        .map(|im| im.bytes().to_vec())
                        .ok_or("Image not loaded yet")
                }
            }
        };
        let message = match bytes.and_then(|data| write_file_safe(&path, &data)) {
            Ok(()) => Some("Saved".to_owned()),
            Err(err) => Some(err.to_owned()),
        };
        cx.update(|cx| on_status(message, cx));
    })
    .detach();
}

pub(in crate::shell) fn copy_artifact(
    artifact: &RunArtifact,
    cached: Option<Arc<Image>>,
    cx: &mut App,
) -> bool {
    match &artifact.kind {
        RunArtifactKind::Document { text, .. } => {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            true
        }
        RunArtifactKind::Image { .. } => {
            if let Some(im) = cached {
                cx.write_to_clipboard(ClipboardItem::new_image(&im));
                true
            } else {
                false
            }
        }
    }
}

fn clean_filename(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\', ':']).next().unwrap_or_default();
    let cleaned: String = leaf
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    if trimmed.is_empty() || trimmed.len() > 240 {
        "artifact".into()
    } else {
        trimmed.into()
    }
}

fn write_file_safe(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() {
        return Err("Empty artifact");
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "Choose a new name to keep the existing file."
            } else {
                "Couldn’t create the file."
            }
        })?;
    if file.write_all(bytes).is_err() {
        let _ = std::fs::remove_file(path);
        return Err("Couldn’t save the entire file.");
    }
    Ok(())
}

#[derive(Clone)]
pub(in crate::shell) struct LightboxLauncher {
    viewer: Viewer,
    state: Entity<LightboxState>,
    artifacts: Rc<Vec<RunArtifact>>,
    client: Option<Client>,
}

impl LightboxLauncher {
    pub fn open(
        &self,
        index: usize,
        compare: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let viewer = self.viewer.clone();
        let state = self.state.clone();
        let artifacts = self.artifacts.clone();
        let client = self.client.clone();
        move |_, w, cx| {
            cx.stop_propagation();
            let count = artifacts.len();
            if count == 0 {
                return;
            }
            let idx = index.min(count - 1);
            state.update(cx, |s, cx| {
                s.select(idx, compare, &artifacts, client.as_ref(), w, cx);
            });
            if !viewer.full {
                viewer.toggle(w, cx);
            }
        }
    }
}

#[derive(Default)]
struct LightboxState {
    index: usize,
    compare: bool,
    zoom: f32,
    notice: Option<String>,
    full_res: HashMap<String, Arc<Image>>,
    loading: HashSet<String>,
    requested_previews: HashSet<String>,
    tasks: Vec<Task<()>>,
}

impl LightboxState {
    fn reset(&mut self) {
        self.tasks.clear();
        self.loading.clear();
        self.notice = None;
        self.zoom = 0.;
        self.compare = false;
    }

    fn select(
        &mut self,
        index: usize,
        compare: bool,
        artifacts: &[RunArtifact],
        client: Option<&Client>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = artifacts.len();
        if count == 0 {
            return;
        }
        self.index = index.min(count - 1);
        self.zoom = 0.;
        self.notice = None;
        let image_indices: Vec<usize> = artifacts
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_image())
            .map(|(i, _)| i)
            .collect();
        self.compare = compare && image_indices.len() >= 2;
        if let Some(client) = client {
            self.ensure_full_res(&artifacts[self.index], client, w, cx);
            if self.compare {
                for &i in image_indices.iter().take(2) {
                    self.ensure_full_res(&artifacts[i], client, w, cx);
                }
            }
        }
        cx.notify();
        w.refresh();
    }

    fn ensure_full_res(
        &mut self,
        artifact: &RunArtifact,
        client: &Client,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RunArtifactKind::Image { image_id, .. } = &artifact.kind else {
            return;
        };
        if self.full_res.contains_key(&artifact.id) || !self.loading.insert(artifact.id.clone()) {
            return;
        }
        let key = artifact.id.clone();
        let rx = client.workflow_image_bytes(artifact.run_id.clone(), image_id.clone());
        let task = cx.spawn_in(w, async move |this, cx| {
            let decoded = async {
                let bytes = rx.recv().await.map_err(|_| "Cancelled")??;
                cx.background_spawn(async move {
                    let format = image::guess_format(&bytes).ok();
                    let gpui_fmt = match format {
                        Some(image::ImageFormat::Png) => Some(ImageFormat::Png),
                        Some(image::ImageFormat::Jpeg) => Some(ImageFormat::Jpeg),
                        Some(image::ImageFormat::WebP) => Some(ImageFormat::Webp),
                        Some(image::ImageFormat::Gif) => Some(ImageFormat::Gif),
                        _ => None,
                    };
                    if let Some(fmt) = gpui_fmt {
                        Ok::<Arc<Image>, &'static str>(Arc::new(Image::from_bytes(fmt, bytes)))
                    } else {
                        let dyn_img =
                            image::load_from_memory(&bytes).map_err(|_| "Unreadable image")?;
                        let mut out = Cursor::new(Vec::new());
                        dyn_img
                            .write_to(&mut out, image::ImageFormat::Png)
                            .map_err(|_| "Could not decode image")?;
                        Ok(Arc::new(Image::from_bytes(
                            ImageFormat::Png,
                            out.into_inner(),
                        )))
                    }
                })
                .await
            }
            .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.loading.remove(&key);
                if let Ok(image) = decoded {
                    s.full_res.insert(key, image);
                }
                cx.notify();
                w.refresh();
            });
        });
        self.tasks.push(task);
    }
}

#[derive(IntoElement)]
pub(in crate::shell) struct ArtifactLightbox {
    pub run_name: String,
    pub artifacts: Vec<RunArtifact>,
    pub client: Option<Client>,
    pub cached_images: HashMap<String, Arc<Image>>,
    pub on_request_preview: Option<PreviewCallback>,
    pub on_open_library: Option<LibraryCallback>,
    pub body: Box<dyn FnOnce(LightboxLauncher) -> Div>,
}

impl RenderOnce for ArtifactLightbox {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let viewer = Viewer::new(w, cx);
        let state = w.use_keyed_state("workflow-artifact-lightbox", cx, |_, _| {
            LightboxState::default()
        });
        if !viewer.full && (!state.read(cx).tasks.is_empty() || state.read(cx).compare) {
            state.update(cx, |s, _| s.reset());
        }
        // Auto-load missing inline preview thumbnails once per path.
        if let Some(request_preview) = self.on_request_preview.clone() {
            let missing: Vec<String> = self
                .artifacts
                .iter()
                .filter_map(|a| a.preview_path().map(str::to_owned))
                .filter(|path| {
                    !self.cached_images.contains_key(path)
                        && !state.read(cx).requested_previews.contains(path)
                })
                .take(6)
                .collect();
            if !missing.is_empty() {
                let st = state.clone();
                w.defer(cx, move |w, cx| {
                    for path in missing {
                        let should_request =
                            st.update(cx, |s, _| s.requested_previews.insert(path.clone()));
                        if should_request {
                            request_preview(path, w, cx);
                        }
                    }
                });
            }
        }
        let artifacts = Rc::new(self.artifacts);
        let launcher = LightboxLauncher {
            viewer: viewer.clone(),
            state: state.clone(),
            artifacts: artifacts.clone(),
            client: self.client.clone(),
        };
        if !viewer.full {
            return viewer.wrap((self.body)(launcher), cx);
        }
        let count = artifacts.len();
        if count == 0 {
            return viewer.wrap(div(), cx);
        }

        let snap = state.read(cx);
        let index = snap.index.min(count - 1);
        let current = &artifacts[index];
        let image_indices: Vec<usize> = artifacts
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_image())
            .map(|(i, _)| i)
            .collect();
        let can_compare = image_indices.len() >= 2;
        let compare = snap.compare && can_compare;
        let zoom = snap.zoom;
        let notice = snap.notice.clone();

        let resolve_image = |art: &RunArtifact| -> Option<Arc<Image>> {
            snap.full_res.get(&art.id).cloned().or_else(|| {
                art.preview_path()
                    .and_then(|p| self.cached_images.get(p).cloned())
            })
        };
        let current_image = resolve_image(current);

        let compact = f32::from(viewer.size.width) < 880. * f32::from(w.rem_size()) / 16.;
        let width = f32::from(viewer.size.width).max(1.);
        let filmstrip_h = if count > 1 { FILMSTRIP_HEIGHT } else { 0. };
        let stage_h = (f32::from(viewer.size.height) - TOOLBAR_HEIGHT - filmstrip_h).max(120.);

        // Subtitle with workflow name, producing step, and attempt badge.
        let mut sub_parts = Vec::with_capacity(3);
        if !self.run_name.is_empty() {
            sub_parts.push(self.run_name.clone());
        }
        sub_parts.push(current.step_title.clone());
        if current.max_attempt > 1 {
            let status = if current.approved {
                "Approved"
            } else if current.superseded {
                "Superseded"
            } else {
                "Final"
            };
            sub_parts.push(format!(
                "Attempt {} of {} ({status})",
                current.attempt, current.max_attempt
            ));
        } else if current.approved {
            sub_parts.push("Approved".into());
        }
        let subtitle = sub_parts.join("  ·  ");

        let title_block = div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT))
                    .child(current.filename.clone()),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(subtitle),
            );

        let mut controls = div().flex().items_center().gap_1().flex_none();

        // Build stage + compute fit ratio for zoom controls.
        let stage = if compare {
            let left_idx = if current.is_image() {
                index
            } else {
                image_indices[0]
            };
            let right_idx = image_indices
                .iter()
                .copied()
                .find(|&i| i != left_idx)
                .unwrap_or(image_indices[0]);
            let left_art = &artifacts[left_idx];
            let right_art = &artifacts[right_idx];
            let left_im = resolve_image(left_art);
            let right_im = resolve_image(right_art);

            let pane_w = ((width - 48.) / 2.).max(160.);
            let pane_h = (stage_h - 64.).max(120.);
            let render_pane = |art: &RunArtifact, im: Option<Arc<Image>>, pane_id: &'static str| {
                let (badge_text, badge_color) = art.attempt_badge();
                let mut pane = div()
                    .debug_selector(move || pane_id.into())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .bg(rgb(hig::SUNKEN))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(art.filename.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(rgb(badge_color).opacity(0.15))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(badge_color))
                                    .child(badge_text),
                            ),
                    );
                pane = pane.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .map(|box_div| {
                            if let Some(im) = im {
                                let (iw, ih) = image_dimensions(&im).unwrap_or((800, 800));
                                let fit = (pane_w / iw as f32).min(pane_h / ih as f32).max(0.05);
                                let ratio = if zoom == 0. { fit } else { zoom };
                                box_div.child(
                                    img(im)
                                        .w(px(iw as f32 * ratio))
                                        .h(px(ih as f32 * ratio))
                                        .object_fit(ObjectFit::Contain),
                                )
                            } else {
                                box_div.child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(rgb(MUTED))
                                        .child("Loading full-resolution image…"),
                                )
                            }
                        }),
                );
                pane
            };

            let target = state.clone();
            controls = controls.child(zoom_menu(zoom, 1., compact, move |z, w, cx| {
                target.update(cx, |s, _| s.zoom = z);
                w.refresh();
            }));

            div()
                .id("artifact-compare-stage")
                .debug_selector(|| "artifact-compare-stage".into())
                .w_full()
                .h(px(stage_h))
                .p_4()
                .bg(rgb(BG))
                .flex()
                .gap_4()
                .child(render_pane(left_art, left_im, "compare-pane-left"))
                .child(render_pane(right_art, right_im, "compare-pane-right"))
        } else {
            match &current.kind {
                RunArtifactKind::Image { .. } => {
                    if let Some(im) = current_image.clone() {
                        let (ix, iy) = image_dimensions(&im).unwrap_or((1024, 1024));
                        let fit = ((width - 112.) / ix as f32)
                            .min((stage_h - 32.) / iy as f32)
                            .max(f32::EPSILON);
                        let ratio = if zoom == 0. { fit } else { zoom };
                        let (draw_w, draw_h) = (ix as f32 * ratio, iy as f32 * ratio);
                        let target = state.clone();
                        controls =
                            controls.child(zoom_menu(zoom, fit, compact, move |z, w, cx| {
                                target.update(cx, |s, _| s.zoom = z);
                                w.refresh();
                            }));
                        div()
                            .id("artifact-stage-scroll")
                            .w_full()
                            .h(px(stage_h))
                            .bg(rgb(BG))
                            .overflow_scroll()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_none()
                                    .w(px(width.max(draw_w)))
                                    .h(px(stage_h.max(draw_h)))
                                    .child(
                                        img(im)
                                            .flex_none()
                                            .debug_selector(|| "artifact-lightbox-picture".into())
                                            .w(px(draw_w))
                                            .h(px(draw_h))
                                            .rounded(px(6.))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                    } else {
                        div()
                            .id("artifact-stage-loading")
                            .w_full()
                            .h(px(stage_h))
                            .bg(rgb(BG))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(rgb(MUTED))
                                    .child("Loading full-resolution image…"),
                            )
                    }
                }
                RunArtifactKind::Document { text, .. } => div()
                    .id("artifact-doc-scroll")
                    .debug_selector(|| "artifact-lightbox-document".into())
                    .w_full()
                    .h(px(stage_h))
                    .bg(rgb(BG))
                    .overflow_y_scroll()
                    .p_6()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(780.))
                            .p_5()
                            .rounded(px(12.))
                            .bg(rgb(SURFACE))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .pb_2()
                                    .border_b_1()
                                    .border_color(rgb(hig::LINE))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(TEXT))
                                            .child(current.step_title.clone()),
                                    )
                                    .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(
                                        format!(
                                            "Step {}  ·  {}",
                                            current.step_index,
                                            format_bytes(current.size_bytes)
                                        ),
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(13.5))
                                    .text_color(rgb(TEXT))
                                    .child(text.clone()),
                            ),
                    ),
            }
        };

        // Compare toggle button (when >= 2 images exist).
        if can_compare {
            let st = state.clone();
            let arts = artifacts.clone();
            let cl = self.client.clone();
            controls = controls.child(
                Button::new("artifact-compare-toggle")
                    .debug_selector(|| "artifact-compare-toggle".into())
                    .small()
                    .when(compare, |b| b.primary())
                    .when(!compare, |b| b.outline())
                    .icon(Glyph::Columns2)
                    .label("Compare")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        st.update(cx, |s, cx| {
                            s.select(index, !compare, &arts, cl.as_ref(), w, cx);
                        });
                    }),
            );
        }

        // Open in Library button when saved.
        if current.saved_to_library
            && let Some(open_lib) = self.on_open_library.clone()
        {
            let v = viewer.clone();
            controls = controls.child(
                Button::new("artifact-open-library")
                    .small()
                    .outline()
                    .icon(Glyph::ArrowUpRight)
                    .label("In Library")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        if v.full {
                            v.toggle(w, cx);
                        }
                        open_lib(w, cx);
                    }),
            );
        }

        // Download button.
        {
            let art = current.clone();
            let cl = self.client.clone();
            let im = current_image.clone();
            let st = state.clone();
            controls = controls.child(
                Button::new("artifact-download")
                    .debug_selector(|| "artifact-download".into())
                    .small()
                    .outline()
                    .icon(Glyph::Download)
                    .label("Download")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let st = st.clone();
                        download_artifact(
                            &art,
                            cl.clone(),
                            im.clone(),
                            w,
                            cx,
                            Rc::new(move |msg, cx| {
                                st.update(cx, |s, cx| {
                                    s.notice = msg;
                                    cx.notify();
                                });
                            }),
                        );
                    }),
            );
        }

        // Overflow menu (Copy filename, Copy artifact).
        let menu = {
            let fname = current.filename.clone();
            let art = current.clone();
            let im = current_image.clone();
            let st = state.clone();
            more().dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let fname = fname.clone();
                let art = art.clone();
                let im = im.clone();
                let st = st.clone();
                menu.item(
                    PopupMenuItem::new(if art.is_image() {
                        "Copy image"
                    } else {
                        "Copy text"
                    })
                    .on_click(move |_, _, cx| {
                        if copy_artifact(&art, im.clone(), cx) {
                            st.update(cx, |s, cx| {
                                s.notice = Some("Copied".into());
                                cx.notify();
                            });
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new("Copy filename").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(fname.clone()));
                    }),
                )
            })
        };

        let mut bar = toolbar().child(title_block);
        if let Some(note) = &notice {
            bar = bar.child(
                div()
                    .flex_none()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(rgb(hig::GREEN).opacity(0.15))
                    .text_size(px(12.))
                    .text_color(rgb(hig::GREEN))
                    .child(note.clone()),
            );
        }
        bar = bar.child(controls).child(exit_controls(&viewer, menu));

        // Wrap stage with left/right floating chevrons when multiple artifacts exist.
        let prev = (index + count - 1) % count;
        let next = (index + 1) % count;
        let mut center = div().relative().w_full().h(px(stage_h)).child(stage);
        if count > 1 && !compare {
            let st_prev = state.clone();
            let arts_prev = artifacts.clone();
            let cl_prev = self.client.clone();
            let st_next = state.clone();
            let arts_next = artifacts.clone();
            let cl_next = self.client.clone();
            center = center
                .child(
                    div()
                        .absolute()
                        .left_3()
                        .top(px((stage_h / 2. - 20.).max(8.)))
                        .child(
                            Button::new("artifact-prev")
                                .debug_selector(|| "artifact-prev".into())
                                .outline()
                                .size(px(40.))
                                .rounded_full()
                                .bg(rgb(hig::CHROME))
                                .icon(Glyph::ChevronLeft)
                                .accessibility_label("Previous artifact")
                                .tooltip("Previous artifact (←)")
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    st_prev.update(cx, |s, cx| {
                                        s.select(prev, false, &arts_prev, cl_prev.as_ref(), w, cx);
                                    });
                                }),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .right_3()
                        .top(px((stage_h / 2. - 20.).max(8.)))
                        .child(
                            Button::new("artifact-next")
                                .debug_selector(|| "artifact-next".into())
                                .outline()
                                .size(px(40.))
                                .rounded_full()
                                .bg(rgb(hig::CHROME))
                                .icon(Glyph::ChevronRight)
                                .accessibility_label("Next artifact")
                                .tooltip("Next artifact (→)")
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    st_next.update(cx, |s, cx| {
                                        s.select(next, false, &arts_next, cl_next.as_ref(), w, cx);
                                    });
                                }),
                        ),
                );
        }

        // Bottom filmstrip when there are multiple artifacts.
        let mut content = div().w_full().flex().flex_col().child(center);
        if count > 1 {
            let mut strip_items = div()
                .id("artifact-filmstrip-items")
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .overflow_x_scroll();
            for (i, art) in artifacts.iter().enumerate() {
                let selected = i == index;
                let st = state.clone();
                let arts = artifacts.clone();
                let cl = self.client.clone();
                let thumb = if let Some(im) = resolve_image(art) {
                    div()
                        .w(px(38.))
                        .h(px(52.))
                        .flex_none()
                        .rounded(px(5.))
                        .overflow_hidden()
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(img(im).size_full().object_fit(ObjectFit::Contain))
                } else {
                    div()
                        .w(px(38.))
                        .h(px(52.))
                        .flex_none()
                        .rounded(px(5.))
                        .bg(rgb(hig::BLUE).opacity(0.14))
                        .border_1()
                        .border_color(rgb(hig::BLUE).opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(hig::BLUE))
                        .child(art.format_short())
                };
                let (badge_label, badge_color) = if art.is_image() {
                    if art.approved {
                        (format!("Approved · {}", art.format_short()), hig::GREEN)
                    } else if art.superseded {
                        (format!("Superseded · {}", art.format_short()), hig::ORANGE)
                    } else {
                        (
                            format!("Attempt {} · {}", art.attempt, art.format_short()),
                            MUTED,
                        )
                    }
                } else {
                    (
                        format!("Step {} · {}", art.step_index, format_bytes(art.size_bytes)),
                        MUTED,
                    )
                };
                let short_title = if art.is_image() && art.max_attempt > 1 {
                    if art.superseded {
                        format!("Attempt {}", art.attempt)
                    } else {
                        format!("Attempt {} · Final", art.attempt)
                    }
                } else {
                    art.step_title.clone()
                };
                strip_items = strip_items.child(
                    div()
                        .id(("filmstrip-item", i))
                        .debug_selector(move || format!("filmstrip-item-{i}"))
                        .flex_none()
                        .w(px(184.))
                        .h(px(68.))
                        .px_2()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(rgb(if selected { hig::RAISED } else { SURFACE }))
                        .border_1()
                        .border_color(rgb(if selected { hig::BLUE } else { BORDER }))
                        .flex()
                        .items_center()
                        .gap_2()
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            st.update(cx, |s, cx| {
                                s.select(i, false, &arts, cl.as_ref(), w, cx);
                            });
                        })
                        .child(thumb)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(short_title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(rgb(badge_color))
                                        .child(badge_label),
                                ),
                        ),
                );
            }
            let copy_art = current.clone();
            let copy_im = current_image.clone();
            let copy_st = state.clone();
            let copy_label = if current.is_image() {
                "Copy image"
            } else {
                "Copy text"
            };
            let filmstrip = div()
                .debug_selector(|| "artifact-filmstrip".into())
                .w_full()
                .h(px(FILMSTRIP_HEIGHT))
                .flex_none()
                .px_5()
                .bg(rgb(hig::CHROME))
                .border_t_1()
                .border_color(rgb(hig::LINE))
                .flex()
                .items_center()
                .gap_4()
                .when(!compact, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .w(px(156.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(MUTED))
                                    .child(format!("RUN ARTIFACTS ({count})")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(hig::SOFT))
                                    .child("← / → to switch"),
                            ),
                    )
                })
                .child(strip_items)
                .child(
                    Button::new("artifact-copy")
                        .debug_selector(|| "artifact-copy".into())
                        .small()
                        .outline()
                        .icon(Glyph::Copy)
                        .label(copy_label)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if copy_artifact(&copy_art, copy_im.clone(), cx) {
                                copy_st.update(cx, |s, cx| {
                                    s.notice = Some("Copied".into());
                                    cx.notify();
                                });
                            }
                        }),
                );
            content = content.child(filmstrip);
        }

        let key_state = state.clone();
        let key_arts = artifacts.clone();
        let key_client = self.client.clone();
        viewer.wrap_toolbar_keys(bar, content, cx, move |key, w, cx| {
            if count > 1 && matches!(key, "left" | "right") {
                let target = if key == "left" { prev } else { next };
                key_state.update(cx, |s, cx| {
                    s.select(target, false, &key_arts, key_client.as_ref(), w, cx);
                });
                cx.stop_propagation();
            } else if can_compare && key == "c" {
                key_state.update(cx, |s, cx| {
                    s.select(index, !compare, &key_arts, key_client.as_ref(), w, cx);
                });
                cx.stop_propagation();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collect_run_artifacts_orders_final_image_first_and_marks_superseded_attempts() {
        let run = json!({
            "id": "run-14",
            "name": "Battlemap Generator",
            "state": "done",
            "graph": {
                "nodes": [
                    {"id": "trigger", "type": "trigger", "title": "Start"},
                    {"id": "blueprint", "type": "agent", "title": "Design Battlemap Blueprint"},
                    {"id": "gen", "type": "agent", "title": "Generate 16x24 Battlemap"},
                    {"id": "gate", "type": "gate", "title": "Approve or Rerun Battlemap"},
                    {"id": "lib", "type": "library", "title": "Save to Library"}
                ]
            },
            "steps": [
                {"node_id": "blueprint", "attempt": 1, "state": "done", "output": "## Composition\n- Center astrolabe dais with four shattered buttresses."},
                {"node_id": "gen", "attempt": 2, "state": "done", "output": "Generated map"},
                {"node_id": "gate", "attempt": 2, "state": "done", "decision": "approve", "note": "Grid alignment looks spot on now."},
                {"node_id": "lib", "attempt": 1, "state": "done", "output": "Saved"}
            ],
            "images": [
                {"id": "img-1", "node_id": "gen", "attempt": 1, "filename": "blackstaff-v1.png", "content_type": "image/png", "size_bytes": 3_200_000},
                {"id": "img-2", "node_id": "gen", "attempt": 2, "filename": "blackstaff-final.png", "content_type": "image/png", "size_bytes": 4_400_000}
            ]
        });

        let artifacts = collect_run_artifacts(&run);
        assert_eq!(artifacts.len(), 3);

        // Final approved attempt first.
        assert_eq!(artifacts[0].filename, "blackstaff-final.png");
        assert!(artifacts[0].approved);
        assert!(!artifacts[0].superseded);
        assert!(artifacts[0].saved_to_library);
        assert_eq!(
            artifacts[0].approval_note.as_deref(),
            Some("Grid alignment looks spot on now.")
        );

        // Superseded attempt second.
        assert_eq!(artifacts[1].filename, "blackstaff-v1.png");
        assert!(!artifacts[1].approved);
        assert!(artifacts[1].superseded);
        assert!(!artifacts[1].saved_to_library);

        // Blueprint document third.
        assert_eq!(artifacts[2].step_title, "Design Battlemap Blueprint");
        assert!(!artifacts[2].is_image());
        assert_eq!(artifacts[2].filename, "design-battlemap-blueprint.md");
    }

    #[test]
    fn format_helpers_produce_human_readable_sizes_and_durations() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1434), "1.4 KB");
        assert_eq!(format_bytes(4_404_019), "4.2 MB");
        assert_eq!(
            format_duration("2026-12-20T10:00:00Z", "2026-12-20T10:00:42Z").as_deref(),
            Some("42s")
        );
        assert_eq!(
            format_duration("2026-12-20T10:00:00Z", "2026-12-20T10:02:15Z").as_deref(),
            Some("2m 15s")
        );
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn lightbox_opens_switches_artifacts_and_toggles_compare_mode(cx: &mut TestAppContext) {
        struct Fixture {
            artifacts: Vec<RunArtifact>,
            cached: HashMap<String, Arc<Image>>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("lb-root").size_full().child(ArtifactLightbox {
                    run_name: "Battlemap Generator".into(),
                    artifacts: self.artifacts.clone(),
                    client: None,
                    cached_images: self.cached.clone(),
                    on_request_preview: None,
                    on_open_library: None,
                    body: Box::new(|launch| {
                        div().child(
                            Button::new("open-hero")
                                .debug_selector(|| "open-hero".into())
                                .label("Open artifact")
                                .on_click(launch.open(0, false)),
                        )
                    }),
                })
            }
        }
        let make_png = |w, h| {
            let mut buf = Cursor::new(Vec::new());
            image::RgbaImage::new(w, h)
                .write_to(&mut buf, image::ImageFormat::Png)
                .unwrap();
            Arc::new(Image::from_bytes(ImageFormat::Png, buf.into_inner()))
        };
        let path1 = "/api/v1/workflow-runs/run-1/images/img-2/content".to_owned();
        let path2 = "/api/v1/workflow-runs/run-1/images/img-1/content".to_owned();
        let mut cached = HashMap::new();
        cached.insert(path1.clone(), make_png(300, 450));
        cached.insert(path2.clone(), make_png(300, 450));
        let artifacts = vec![
            RunArtifact {
                id: "img:img-2".into(),
                run_id: "run-1".into(),
                node_id: "gen".into(),
                step_title: "Generate Map".into(),
                step_index: 2,
                attempt: 2,
                max_attempt: 2,
                filename: "final.png".into(),
                size_bytes: 4_000_000,
                approved: true,
                superseded: false,
                saved_to_library: true,
                approval_note: None,
                kind: RunArtifactKind::Image {
                    image_id: "img-2".into(),
                    content_type: "image/png".into(),
                    preview_path: path1,
                },
            },
            RunArtifact {
                id: "img:img-1".into(),
                run_id: "run-1".into(),
                node_id: "gen".into(),
                step_title: "Generate Map".into(),
                step_index: 2,
                attempt: 1,
                max_attempt: 2,
                filename: "v1.png".into(),
                size_bytes: 3_000_000,
                approved: false,
                superseded: true,
                saved_to_library: false,
                approval_note: None,
                kind: RunArtifactKind::Image {
                    image_id: "img-1".into(),
                    content_type: "image/png".into(),
                    preview_path: path2,
                },
            },
            RunArtifact {
                id: "doc:bp:1".into(),
                run_id: "run-1".into(),
                node_id: "bp".into(),
                step_title: "Blueprint".into(),
                step_index: 1,
                attempt: 1,
                max_attempt: 1,
                filename: "blueprint.md".into(),
                size_bytes: 120,
                approved: false,
                superseded: false,
                saved_to_library: false,
                approval_note: None,
                kind: RunArtifactKind::Document {
                    text: "## Blueprint\nNorth at top.".into(),
                    excerpt: "## Blueprint".into(),
                },
            },
        ];

        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(1100.), px(760.)), |w, cx| {
            let view = cx.new(|_| Fixture { artifacts, cached });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        // Click trigger to open lightbox.
        let trigger = ui.debug_bounds("open-hero").unwrap();
        ui.simulate_click(trigger.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("artifact-lightbox-picture").is_some());
        assert!(ui.debug_bounds("artifact-filmstrip").is_some());

        // Switch to compare mode.
        let cmp = ui.debug_bounds("artifact-compare-toggle").unwrap();
        ui.simulate_click(cmp.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("compare-pane-left").is_some());
        assert!(ui.debug_bounds("compare-pane-right").is_some());

        // Select document item in filmstrip.
        let doc_thumb = ui.debug_bounds("filmstrip-item-2").unwrap();
        ui.simulate_click(doc_thumb.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("artifact-lightbox-document").is_some());

        // Escape closes lightbox cleanly.
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(ui.debug_bounds("card-overlay").is_none());
    }
}
