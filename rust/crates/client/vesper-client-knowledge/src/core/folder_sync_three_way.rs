//! Pure-Rust 3-way Markdown + YAML frontmatter sync & merge engine for Plane 3
//! client-driven Live Folder Sync (`FolderSyncWatcher.swift`).
//!
//! Compares local disk Markdown files and remote Vesper Knowledge page snapshots
//! against base watermarks, performing automatic 3-way merges when YAML frontmatter
//! keys and Markdown body hunks do not overlap, and emitting conflict review
//! suggestions (`ProposeConflictSuggestion`) whenever edits collide or race with
//! a deletion so zero user prose is ever silently overwritten.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use vesper_client_foundation::em_sha256_hex;

/// Computes the lowercase hex SHA-256 digest of UTF-8 Markdown content.
#[uniffi::export]
pub fn kn_folder_sync_sha256(content: String) -> String {
    em_sha256_hex(content)
}

/// Seeded or cached base watermark for one synced relative Markdown path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct KnSyncWatermark {
    pub rel_path: String,
    pub page_id: Option<String>,
    pub last_disk_hash: String,
    pub last_vesper_hash: String,
    /// Optional common-ancestor Markdown snapshot enabling 3-way auto-merge when
    /// both local disk and remote Knowledge changed since the last sync pass.
    pub base_content: Option<String>,
}

/// Current state of one `.md` file scanned from the user's local synced folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct KnLocalSyncFile {
    pub rel_path: String,
    pub sha256: String,
    pub content: String,
}

/// Current snapshot of one Vesper Knowledge page under the binding's prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct KnRemoteSyncPage {
    pub page_id: String,
    pub rel_path: String,
    pub version_id: String,
    pub sha256: String,
    pub content: String,
}

/// Outcome of a pure 3-way Markdown + YAML frontmatter merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum KnMarkdownMergeOutcome {
    Clean {
        merged_content: String,
    },
    Conflict {
        local_content: String,
        remote_content: String,
    },
}

/// Action planned for a single relative Markdown path in a 3-way sync pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum KnThreeWayAction {
    /// Both sides match each other or their last synced watermarks.
    Noop,
    /// Local file was created or edited while remote remained at base.
    PushLocal {
        content: String,
        sha256: String,
        base_version_id: Option<String>,
    },
    /// Local file was deleted while remote remained at base.
    DeleteRemote {
        page_id: String,
        base_version_id: Option<String>,
    },
    /// Remote page was created or edited while local remained at base.
    WriteLocal {
        content: String,
        sha256: String,
        page_id: String,
        version_id: String,
    },
    /// Remote page was deleted while local remained at base.
    DeleteLocal,
    /// Both sides changed non-overlapping frontmatter/body regions and merged cleanly;
    /// client writes `merged_content` to disk and pushes it to the server.
    MergedBoth {
        merged_content: String,
        merged_sha256: String,
        page_id: String,
        base_version_id: String,
    },
    /// Overlapping hunks or edit-vs-delete collision; preserves existing content and
    /// submits a pending Knowledge review suggestion instead of clobbering either side.
    ProposeConflictSuggestion {
        local_content: String,
        remote_content: String,
        page_id: Option<String>,
        remote_version_id: Option<String>,
    },
}

/// One planned manifest entry pairing a relative path with its resolved 3-way action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct KnSyncManifestEntry {
    pub rel_path: String,
    pub page_id: Option<String>,
    pub remote_version_id: Option<String>,
    pub action: KnThreeWayAction,
}

/// Full deterministic 3-way sync execution plan across all unioned paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct KnThreeWayPlan {
    pub entries: Vec<KnSyncManifestEntry>,
    pub noop_count: u64,
    pub push_count: u64,
    pub delete_remote_count: u64,
    pub write_local_count: u64,
    pub delete_local_count: u64,
    pub merged_count: u64,
    pub conflict_count: u64,
}

/// Plans a complete 3-way folder sync pass from base watermarks, local disk files,
/// and remote Knowledge page snapshots.
#[uniffi::export]
pub fn kn_folder_sync_plan_three_way(
    watermarks: Vec<KnSyncWatermark>,
    local_files: Vec<KnLocalSyncFile>,
    remote_pages: Vec<KnRemoteSyncPage>,
) -> KnThreeWayPlan {
    let mut wm_by_path: HashMap<String, KnSyncWatermark> = HashMap::with_capacity(watermarks.len());
    for wm in watermarks {
        let key = normalize_rel_path(&wm.rel_path);
        if !key.is_empty() {
            wm_by_path.insert(key, wm);
        }
    }

    let mut local_by_path: HashMap<String, KnLocalSyncFile> =
        HashMap::with_capacity(local_files.len());
    for mut file in local_files {
        let key = normalize_rel_path(&file.rel_path);
        if !key.is_empty() {
            if file.sha256.is_empty() {
                file.sha256 = em_sha256_hex(file.content.clone());
            }
            file.rel_path = key.clone();
            local_by_path.insert(key, file);
        }
    }

    let mut remote_by_path: HashMap<String, KnRemoteSyncPage> =
        HashMap::with_capacity(remote_pages.len());
    for mut page in remote_pages {
        let key = normalize_rel_path(&page.rel_path);
        if !key.is_empty() {
            if page.sha256.is_empty() {
                page.sha256 = em_sha256_hex(page.content.clone());
            }
            page.rel_path = key.clone();
            remote_by_path.insert(key, page);
        }
    }

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.extend(local_by_path.keys().cloned());
    all_paths.extend(remote_by_path.keys().cloned());

    let mut entries = Vec::with_capacity(all_paths.len());
    let mut noop_count = 0_u64;
    let mut push_count = 0_u64;
    let mut delete_remote_count = 0_u64;
    let mut write_local_count = 0_u64;
    let mut delete_local_count = 0_u64;
    let mut merged_count = 0_u64;
    let mut conflict_count = 0_u64;

    for rel_path in all_paths {
        let wm = wm_by_path.get(&rel_path);
        let local = local_by_path.get(&rel_path);
        let remote = remote_by_path.get(&rel_path);

        let (page_id, remote_version_id, action) = match (local, remote) {
            (None, None) => (None, None, KnThreeWayAction::Noop),

            (Some(l), None) => match wm {
                None => {
                    // Brand-new local file, never synced before.
                    (
                        None,
                        None,
                        KnThreeWayAction::PushLocal {
                            content: l.content.clone(),
                            sha256: l.sha256.clone(),
                            base_version_id: None,
                        },
                    )
                }
                Some(w) => {
                    let local_matches_base = !w.last_disk_hash.is_empty()
                        && (l.sha256 == w.last_disk_hash
                            || w.base_content
                                .as_deref()
                                .is_some_and(|b| normalized_markdown_equal(&l.content, b)));
                    if local_matches_base {
                        // Remote page was deleted while local file stayed untouched at base.
                        (w.page_id.clone(), None, KnThreeWayAction::DeleteLocal)
                    } else if w.last_vesper_hash.is_empty() && w.page_id.is_none() {
                        // Unseeded watermark without remote counterpart -> push local creation.
                        (
                            None,
                            None,
                            KnThreeWayAction::PushLocal {
                                content: l.content.clone(),
                                sha256: l.sha256.clone(),
                                base_version_id: None,
                            },
                        )
                    } else {
                        // Deletion vs edit conflict: remote deleted the page while local edited it.
                        (
                            w.page_id.clone(),
                            None,
                            KnThreeWayAction::ProposeConflictSuggestion {
                                local_content: l.content.clone(),
                                remote_content: String::new(),
                                page_id: w.page_id.clone(),
                                remote_version_id: None,
                            },
                        )
                    }
                }
            },

            (None, Some(r)) => match wm {
                None => {
                    // Brand-new remote page, never synced to disk before.
                    (
                        Some(r.page_id.clone()),
                        Some(r.version_id.clone()),
                        KnThreeWayAction::WriteLocal {
                            content: r.content.clone(),
                            sha256: r.sha256.clone(),
                            page_id: r.page_id.clone(),
                            version_id: r.version_id.clone(),
                        },
                    )
                }
                Some(w) => {
                    let remote_matches_base = !w.last_vesper_hash.is_empty()
                        && (r.sha256 == w.last_vesper_hash
                            || w.base_content
                                .as_deref()
                                .is_some_and(|b| normalized_markdown_equal(&r.content, b)));
                    if remote_matches_base {
                        // Local file was deleted while remote page stayed untouched at base.
                        (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::DeleteRemote {
                                page_id: r.page_id.clone(),
                                base_version_id: Some(r.version_id.clone()),
                            },
                        )
                    } else if w.last_disk_hash.is_empty() {
                        (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::WriteLocal {
                                content: r.content.clone(),
                                sha256: r.sha256.clone(),
                                page_id: r.page_id.clone(),
                                version_id: r.version_id.clone(),
                            },
                        )
                    } else {
                        // Deletion vs edit conflict: local deleted the file while remote edited it.
                        (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::ProposeConflictSuggestion {
                                local_content: String::new(),
                                remote_content: r.content.clone(),
                                page_id: Some(r.page_id.clone()),
                                remote_version_id: Some(r.version_id.clone()),
                            },
                        )
                    }
                }
            },

            (Some(l), Some(r)) => {
                if l.sha256 == r.sha256 || normalized_markdown_equal(&l.content, &r.content) {
                    (
                        Some(r.page_id.clone()),
                        Some(r.version_id.clone()),
                        KnThreeWayAction::Noop,
                    )
                } else {
                    let local_changed = match wm {
                        Some(w) if !w.last_disk_hash.is_empty() => {
                            l.sha256 != w.last_disk_hash
                                && !w
                                    .base_content
                                    .as_deref()
                                    .is_some_and(|b| normalized_markdown_equal(&l.content, b))
                        }
                        _ => true,
                    };
                    let remote_changed = match wm {
                        Some(w) if !w.last_vesper_hash.is_empty() => {
                            r.sha256 != w.last_vesper_hash
                                && !w
                                    .base_content
                                    .as_deref()
                                    .is_some_and(|b| normalized_markdown_equal(&r.content, b))
                        }
                        _ => true,
                    };

                    match (local_changed, remote_changed) {
                        (false, false) => (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::Noop,
                        ),
                        (true, false) => (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::PushLocal {
                                content: l.content.clone(),
                                sha256: l.sha256.clone(),
                                base_version_id: Some(r.version_id.clone()),
                            },
                        ),
                        (false, true) => (
                            Some(r.page_id.clone()),
                            Some(r.version_id.clone()),
                            KnThreeWayAction::WriteLocal {
                                content: r.content.clone(),
                                sha256: r.sha256.clone(),
                                page_id: r.page_id.clone(),
                                version_id: r.version_id.clone(),
                            },
                        ),
                        (true, true) => {
                            let base_opt = wm.and_then(|w| w.base_content.clone());
                            match kn_folder_sync_merge_markdown_three_way(
                                base_opt,
                                l.content.clone(),
                                r.content.clone(),
                            ) {
                                KnMarkdownMergeOutcome::Clean { merged_content } => {
                                    let merged_sha256 = em_sha256_hex(merged_content.clone());
                                    if merged_sha256 == l.sha256 && merged_sha256 == r.sha256 {
                                        (
                                            Some(r.page_id.clone()),
                                            Some(r.version_id.clone()),
                                            KnThreeWayAction::Noop,
                                        )
                                    } else {
                                        (
                                            Some(r.page_id.clone()),
                                            Some(r.version_id.clone()),
                                            KnThreeWayAction::MergedBoth {
                                                merged_content,
                                                merged_sha256,
                                                page_id: r.page_id.clone(),
                                                base_version_id: r.version_id.clone(),
                                            },
                                        )
                                    }
                                }
                                KnMarkdownMergeOutcome::Conflict {
                                    local_content,
                                    remote_content,
                                } => (
                                    Some(r.page_id.clone()),
                                    Some(r.version_id.clone()),
                                    KnThreeWayAction::ProposeConflictSuggestion {
                                        local_content,
                                        remote_content,
                                        page_id: Some(r.page_id.clone()),
                                        remote_version_id: Some(r.version_id.clone()),
                                    },
                                ),
                            }
                        }
                    }
                }
            }
        };

        match &action {
            KnThreeWayAction::Noop => noop_count += 1,
            KnThreeWayAction::PushLocal { .. } => push_count += 1,
            KnThreeWayAction::DeleteRemote { .. } => delete_remote_count += 1,
            KnThreeWayAction::WriteLocal { .. } => write_local_count += 1,
            KnThreeWayAction::DeleteLocal => delete_local_count += 1,
            KnThreeWayAction::MergedBoth { .. } => merged_count += 1,
            KnThreeWayAction::ProposeConflictSuggestion { .. } => conflict_count += 1,
        }

        entries.push(KnSyncManifestEntry {
            rel_path,
            page_id,
            remote_version_id,
            action,
        });
    }

    KnThreeWayPlan {
        entries,
        noop_count,
        push_count,
        delete_remote_count,
        write_local_count,
        delete_local_count,
        merged_count,
        conflict_count,
    }
}

/// Performs a line-level 3-way Markdown merge with YAML frontmatter awareness.
///
/// - Preserves non-overlapping YAML frontmatter key additions, edits, and deletions.
/// - Merges non-overlapping Markdown body hunks cleanly (`Clean { merged_content }`).
/// - Returns `Conflict` when both sides modify the same frontmatter key differently,
///   touch overlapping body hunks differently, or diverge without a common `base_content`.
#[uniffi::export]
pub fn kn_folder_sync_merge_markdown_three_way(
    base_content: Option<String>,
    local_content: String,
    remote_content: String,
) -> KnMarkdownMergeOutcome {
    let local_norm = normalize_newlines(&local_content);
    let remote_norm = normalize_newlines(&remote_content);
    let base_norm = base_content.as_deref().map(normalize_newlines);

    if local_norm == remote_norm || normalized_markdown_equal(&local_norm, &remote_norm) {
        return KnMarkdownMergeOutcome::Clean {
            merged_content: ensure_trailing_newline(&local_norm),
        };
    }

    let Some(base_str) = base_norm else {
        return KnMarkdownMergeOutcome::Conflict {
            local_content,
            remote_content,
        };
    };

    if local_norm == base_str {
        return KnMarkdownMergeOutcome::Clean {
            merged_content: ensure_trailing_newline(&remote_norm),
        };
    }
    if remote_norm == base_str {
        return KnMarkdownMergeOutcome::Clean {
            merged_content: ensure_trailing_newline(&local_norm),
        };
    }

    match (
        split_yaml_frontmatter(&base_str),
        split_yaml_frontmatter(&local_norm),
        split_yaml_frontmatter(&remote_norm),
    ) {
        (Ok(base_doc), Ok(local_doc), Ok(remote_doc)) => {
            let Some(merged_fm) =
                merge_frontmatter_maps(&base_doc.fm, &local_doc.fm, &remote_doc.fm)
            else {
                return KnMarkdownMergeOutcome::Conflict {
                    local_content,
                    remote_content,
                };
            };

            let Some(merged_body) =
                merge_lines_three_way(base_doc.body, local_doc.body, remote_doc.body)
            else {
                return KnMarkdownMergeOutcome::Conflict {
                    local_content,
                    remote_content,
                };
            };

            let rendered = render_merged_document(&merged_fm, &merged_body);
            KnMarkdownMergeOutcome::Clean {
                merged_content: rendered,
            }
        }
        _ => {
            // Malformed frontmatter on at least one side: fall back to whole-file line-level 3-way merge.
            match merge_lines_three_way(&base_str, &local_norm, &remote_norm) {
                Some(merged) => KnMarkdownMergeOutcome::Clean {
                    merged_content: ensure_trailing_newline(&merged),
                },
                None => KnMarkdownMergeOutcome::Conflict {
                    local_content,
                    remote_content,
                },
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Path & Markdown normalization helpers
// ---------------------------------------------------------------------------

fn normalize_rel_path(raw: &str) -> String {
    raw.replace('\\', "/").trim().trim_matches('/').to_string()
}

fn normalize_newlines(raw: &str) -> String {
    raw.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

fn ensure_trailing_newline(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if s.ends_with('\n') {
        s.to_string()
    } else {
        format!("{s}\n")
    }
}

fn normalized_markdown_equal(a: &str, b: &str) -> bool {
    let an = normalize_newlines(a);
    let bn = normalize_newlines(b);
    if an.trim_end_matches('\n') == bn.trim_end_matches('\n') {
        return true;
    }
    match (split_yaml_frontmatter(&an), split_yaml_frontmatter(&bn)) {
        (Ok(da), Ok(db)) => da.fm.entries == db.fm.entries && da.body.trim() == db.body.trim(),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Order-preserving YAML Frontmatter Splitter & 3-Way Key Merger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FrontmatterMap {
    /// Ordered list of top-level keys as seen in the document.
    order: Vec<String>,
    /// Map from top-level key -> raw YAML lines for that key (trimmed of trailing newline).
    entries: BTreeMap<String, String>,
}

impl FrontmatterMap {
    fn insert(&mut self, key: String, raw_block: String) {
        if !self.entries.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.entries.insert(key, raw_block);
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

struct SplitDoc<'a> {
    fm: FrontmatterMap,
    body: &'a str,
}

/// Splits optional `---\n...\n---\n` YAML frontmatter into top-level key blocks
/// and the Markdown body (stripping at most one blank separator line after `---`).
fn split_yaml_frontmatter(doc: &str) -> Result<SplitDoc<'_>, ()> {
    let Some(after_open) = doc
        .strip_prefix("---\n")
        .or_else(|| (doc == "---").then_some(""))
    else {
        return Ok(SplitDoc {
            fm: FrontmatterMap::default(),
            body: doc,
        });
    };

    // Locate the closing `---` fence on its own line.
    let mut offset = 0_usize;
    let mut close_range: Option<(usize, usize)> = None;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        if trimmed == "---" || trimmed == "..." {
            close_range = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }

    let Some((fm_end, body_start)) = close_range else {
        // Unclosed frontmatter fence -> malformed.
        return Err(());
    };

    let fm_raw = &after_open[..fm_end];
    let mut body = &after_open[body_start..];
    // Strip the single conventional blank line separating `---\n\n` from body prose.
    if let Some(stripped) = body.strip_prefix('\n') {
        body = stripped;
    }

    let fm = parse_yaml_top_level_entries(fm_raw)?;
    Ok(SplitDoc { fm, body })
}

fn parse_yaml_top_level_entries(fm_raw: &str) -> Result<FrontmatterMap, ()> {
    let mut map = FrontmatterMap::default();
    let mut current_key: Option<String> = None;
    let mut current_block = String::new();

    for raw_line in fm_raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            if current_key.is_some() {
                current_block.push('\n');
                current_block.push_str(raw_line);
            }
            continue;
        }

        let is_indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if is_indented {
            if current_key.is_none() {
                return Err(());
            }
            current_block.push('\n');
            current_block.push_str(raw_line);
            continue;
        }

        // Must be a top-level `key: ...` line.
        let Some(colon_idx) = raw_line.find(':') else {
            return Err(());
        };
        let key_part = raw_line[..colon_idx].trim();
        if key_part.is_empty() {
            return Err(());
        }
        let after_colon = &raw_line[colon_idx + 1..];
        if !after_colon.is_empty()
            && !after_colon.starts_with(' ')
            && !after_colon.starts_with('\t')
        {
            // e.g. `https://...` at column 0 is not a valid YAML key.
            return Err(());
        }

        if let Some(prev_key) = current_key.take() {
            map.insert(prev_key, current_block.trim_end().to_string());
            current_block.clear();
        }

        current_key = Some(key_part.to_string());
        current_block.push_str(raw_line.trim_end());
    }

    if let Some(prev_key) = current_key {
        map.insert(prev_key, current_block.trim_end().to_string());
    }

    Ok(map)
}

fn merge_frontmatter_maps(
    base: &FrontmatterMap,
    local: &FrontmatterMap,
    remote: &FrontmatterMap,
) -> Option<FrontmatterMap> {
    let mut candidate_order: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for k in base
        .order
        .iter()
        .chain(local.order.iter())
        .chain(remote.order.iter())
    {
        if seen.insert(k.clone()) {
            candidate_order.push(k.clone());
        }
    }

    let mut out = FrontmatterMap::default();
    for key in candidate_order {
        let b = base.entries.get(&key);
        let l = local.entries.get(&key);
        let r = remote.entries.get(&key);

        let resolved: Option<&String> = if l == r {
            l
        } else if l == b {
            r
        } else if r == b {
            l
        } else {
            // Both sides changed (or added/deleted) the same YAML frontmatter key differently.
            return None;
        };

        if let Some(val_block) = resolved {
            out.insert(key, val_block.clone());
        }
    }
    Some(out)
}

fn render_merged_document(fm: &FrontmatterMap, body: &str) -> String {
    let mut out = String::new();
    if !fm.is_empty() {
        out.push_str("---\n");
        for key in &fm.order {
            if let Some(block) = fm.entries.get(key) {
                out.push_str(block);
                out.push('\n');
            }
        }
        out.push_str("---\n");
        if !body.is_empty() {
            out.push('\n');
        }
    }
    out.push_str(body);
    ensure_trailing_newline(&out)
}

// ---------------------------------------------------------------------------
// Line-Level 3-Way Diff & Merge (Patience Anchors + Exact LCS + Diff3)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct LineEdit<'a> {
    base_start: usize,
    base_end: usize,
    replacement: Vec<&'a str>,
}

fn split_lines(text: &str) -> Vec<&str> {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('\n').collect()
    }
}

fn merge_lines_three_way(base: &str, local: &str, remote: &str) -> Option<String> {
    if local == remote {
        return Some(local.to_string());
    }
    if local == base {
        return Some(remote.to_string());
    }
    if remote == base {
        return Some(local.to_string());
    }

    let base_lines = split_lines(base);
    let local_lines = split_lines(local);
    let remote_lines = split_lines(remote);

    let local_edits = diff_line_edits(&base_lines, &local_lines);
    let remote_edits = diff_line_edits(&base_lines, &remote_lines);

    let mut merged: Vec<&str> = Vec::with_capacity(
        base_lines
            .len()
            .max(local_lines.len())
            .max(remote_lines.len()),
    );
    let mut base_pos = 0_usize;
    let mut li = 0_usize;
    let mut ri = 0_usize;

    while li < local_edits.len() || ri < remote_edits.len() {
        match (local_edits.get(li), remote_edits.get(ri)) {
            (Some(le), None) => {
                if base_pos < le.base_start {
                    merged.extend_from_slice(&base_lines[base_pos..le.base_start]);
                }
                merged.extend_from_slice(&le.replacement);
                base_pos = le.base_end;
                li += 1;
            }
            (None, Some(re)) => {
                if base_pos < re.base_start {
                    merged.extend_from_slice(&base_lines[base_pos..re.base_start]);
                }
                merged.extend_from_slice(&re.replacement);
                base_pos = re.base_end;
                ri += 1;
            }
            (Some(le), Some(re)) => {
                if edits_conflict(le, re) {
                    if le.base_start == re.base_start
                        && le.base_end == re.base_end
                        && le.replacement == re.replacement
                    {
                        // False conflict: both sides made the exact same change to the same span.
                        if base_pos < le.base_start {
                            merged.extend_from_slice(&base_lines[base_pos..le.base_start]);
                        }
                        merged.extend_from_slice(&le.replacement);
                        base_pos = le.base_end;
                        li += 1;
                        ri += 1;
                    } else {
                        return None;
                    }
                } else if (le.base_start, le.base_end) <= (re.base_start, re.base_end) {
                    if base_pos < le.base_start {
                        merged.extend_from_slice(&base_lines[base_pos..le.base_start]);
                    }
                    merged.extend_from_slice(&le.replacement);
                    base_pos = le.base_end;
                    li += 1;
                } else {
                    if base_pos < re.base_start {
                        merged.extend_from_slice(&base_lines[base_pos..re.base_start]);
                    }
                    merged.extend_from_slice(&re.replacement);
                    base_pos = re.base_end;
                    ri += 1;
                }
            }
            (None, None) => break,
        }
    }

    if base_pos < base_lines.len() {
        merged.extend_from_slice(&base_lines[base_pos..]);
    }

    if merged.is_empty() {
        Some(String::new())
    } else {
        let mut out = merged.join("\n");
        out.push('\n');
        Some(out)
    }
}

fn edits_conflict(a: &LineEdit<'_>, b: &LineEdit<'_>) -> bool {
    let a_empty = a.base_start == a.base_end;
    let b_empty = b.base_start == b.base_end;
    match (a_empty, b_empty) {
        // Two pure insertions collide iff they insert at the exact same base index.
        (true, true) => a.base_start == b.base_start,
        // Pure insertion collides with a modified/deleted span iff it lands strictly inside it.
        (true, false) => b.base_start < a.base_start && a.base_start < b.base_end,
        (false, true) => a.base_start < b.base_start && b.base_start < a.base_end,
        // Two non-empty spans collide iff their half-open intervals [start, end) intersect.
        (false, false) => a.base_start < b.base_end && b.base_start < a.base_end,
    }
}

/// Computes minimal edit hunks transforming `base` into `target` using unique-line
/// Patience anchors + exact DP LCS on bounded sub-slices.
fn diff_line_edits<'a>(base: &[&'a str], target: &[&'a str]) -> Vec<LineEdit<'a>> {
    let matches = matched_line_pairs(base, target);
    let mut edits = Vec::new();
    let mut bi = 0_usize;
    let mut ti = 0_usize;

    for (mb, mt) in matches {
        if bi < mb || ti < mt {
            edits.push(LineEdit {
                base_start: bi,
                base_end: mb,
                replacement: target[ti..mt].to_vec(),
            });
        }
        bi = mb + 1;
        ti = mt + 1;
    }

    if bi < base.len() || ti < target.len() {
        edits.push(LineEdit {
            base_start: bi,
            base_end: base.len(),
            replacement: target[ti..].to_vec(),
        });
    }

    edits
}

fn matched_line_pairs(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    collect_matches(a, 0, b, 0, &mut out);
    out
}

fn collect_matches(
    a: &[&str],
    a_off: usize,
    b: &[&str],
    b_off: usize,
    out: &mut Vec<(usize, usize)>,
) {
    // 1. Common prefix.
    let mut prefix = 0_usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        out.push((a_off + prefix, b_off + prefix));
        prefix += 1;
    }

    // 2. Common suffix.
    let mut suffix = 0_usize;
    while suffix < (a.len() - prefix)
        && suffix < (b.len() - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let a_mid_off = a_off + prefix;
    let b_mid_off = b_off + prefix;

    if !a_mid.is_empty() && !b_mid.is_empty() {
        let anchors = patience_unique_anchors(a_mid, b_mid);
        if !anchors.is_empty() {
            let mut prev_a = 0_usize;
            let mut prev_b = 0_usize;
            for (ia, ib) in anchors {
                if prev_a < ia && prev_b < ib {
                    collect_matches(
                        &a_mid[prev_a..ia],
                        a_mid_off + prev_a,
                        &b_mid[prev_b..ib],
                        b_mid_off + prev_b,
                        out,
                    );
                }
                out.push((a_mid_off + ia, b_mid_off + ib));
                prev_a = ia + 1;
                prev_b = ib + 1;
            }
            if prev_a < a_mid.len() && prev_b < b_mid.len() {
                collect_matches(
                    &a_mid[prev_a..],
                    a_mid_off + prev_a,
                    &b_mid[prev_b..],
                    b_mid_off + prev_b,
                    out,
                );
            }
        } else {
            lcs_matches(a_mid, a_mid_off, b_mid, b_mid_off, out);
        }
    }

    for k in (0..suffix).rev() {
        out.push((a_off + a.len() - 1 - k, b_off + b.len() - 1 - k));
    }
}

/// Finds the longest increasing subsequence of lines that appear exactly once in `a` and `b`.
fn patience_unique_anchors(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let mut count_a: HashMap<&str, (usize, usize)> = HashMap::with_capacity(a.len());
    for (idx, &line) in a.iter().enumerate() {
        if !line.trim().is_empty() {
            count_a
                .entry(line)
                .and_modify(|e| e.1 += 1)
                .or_insert((idx, 1));
        }
    }

    let mut count_b: HashMap<&str, (usize, usize)> = HashMap::with_capacity(b.len());
    for (idx, &line) in b.iter().enumerate() {
        if !line.trim().is_empty() {
            count_b
                .entry(line)
                .and_modify(|e| e.1 += 1)
                .or_insert((idx, 1));
        }
    }

    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (idx_a, &line) in a.iter().enumerate() {
        if let (Some(&(_, 1)), Some(&(idx_b, 1))) = (count_a.get(line), count_b.get(line)) {
            pairs.push((idx_a, idx_b));
        }
    }
    if pairs.is_empty() {
        return Vec::new();
    }

    // Longest Increasing Subsequence over `idx_b` (since `pairs` is already sorted by `idx_a`).
    let mut tails_idx: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];

    for i in 0..pairs.len() {
        let target_b = pairs[i].1;
        let pos = tails_idx.partition_point(|&ti| pairs[ti].1 < target_b);
        if pos > 0 {
            prev[i] = Some(tails_idx[pos - 1]);
        }
        if pos == tails_idx.len() {
            tails_idx.push(i);
        } else {
            tails_idx[pos] = i;
        }
    }

    let mut lis = Vec::with_capacity(tails_idx.len());
    let mut cur = tails_idx.last().copied();
    while let Some(idx) = cur {
        lis.push(pairs[idx]);
        cur = prev[idx];
    }
    lis.reverse();
    lis
}

fn lcs_matches(a: &[&str], a_off: usize, b: &[&str], b_off: usize, out: &mut Vec<(usize, usize)>) {
    let n = a.len();
    let m = b.len();
    if n == 0 || m == 0 {
        return;
    }
    // Bound DP table size on adversarial non-unique files.
    if n.saturating_mul(m) > 250_000 {
        let mut jb = 0_usize;
        for (ia, &la) in a.iter().enumerate() {
            if let Some(rel) = b[jb..].iter().position(|&lb| lb == la) {
                out.push((a_off + ia, b_off + jb + rel));
                jb += rel + 1;
                if jb >= m {
                    break;
                }
            }
        }
        return;
    }

    let cols = m + 1;
    let mut dp = vec![0_u32; (n + 1) * cols];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * cols + j] = if a[i] == b[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let mut i = 0_usize;
    let mut j = 0_usize;
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((a_off + i, b_off + j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_local(rel_path: &str, content: &str) -> KnLocalSyncFile {
        KnLocalSyncFile {
            rel_path: rel_path.to_string(),
            sha256: kn_folder_sync_sha256(content.to_string()),
            content: content.to_string(),
        }
    }

    fn mk_remote(
        page_id: &str,
        rel_path: &str,
        version_id: &str,
        content: &str,
    ) -> KnRemoteSyncPage {
        KnRemoteSyncPage {
            page_id: page_id.to_string(),
            rel_path: rel_path.to_string(),
            version_id: version_id.to_string(),
            sha256: kn_folder_sync_sha256(content.to_string()),
            content: content.to_string(),
        }
    }

    fn mk_wm(
        rel_path: &str,
        page_id: Option<&str>,
        disk_content: &str,
        vesper_content: &str,
        base_content: Option<&str>,
    ) -> KnSyncWatermark {
        KnSyncWatermark {
            rel_path: rel_path.to_string(),
            page_id: page_id.map(str::to_string),
            last_disk_hash: if disk_content.is_empty() {
                String::new()
            } else {
                kn_folder_sync_sha256(disk_content.to_string())
            },
            last_vesper_hash: if vesper_content.is_empty() {
                String::new()
            } else {
                kn_folder_sync_sha256(vesper_content.to_string())
            },
            base_content: base_content.map(str::to_string),
        }
    }

    #[test]
    fn clean_fast_forwards_noop_push_write_and_deletes() {
        let same = "# Daily\n\nAll synced.\n";
        let base_edit = "# Plan\n\nInitial.\n";
        let local_edited = "# Plan\n\nEdited locally in Obsidian.\n";
        let remote_edited = "# Plan\n\nEdited remotely in Vesper.\n";

        let plan = kn_folder_sync_plan_three_way(
            vec![
                mk_wm("same.md", Some("p-same"), same, same, Some(same)),
                mk_wm(
                    "local-edit.md",
                    Some("p-le"),
                    base_edit,
                    base_edit,
                    Some(base_edit),
                ),
                mk_wm(
                    "remote-edit.md",
                    Some("p-re"),
                    base_edit,
                    base_edit,
                    Some(base_edit),
                ),
                mk_wm(
                    "deleted-locally.md",
                    Some("p-dl"),
                    base_edit,
                    base_edit,
                    Some(base_edit),
                ),
                mk_wm(
                    "deleted-remotely.md",
                    Some("p-dr"),
                    base_edit,
                    base_edit,
                    Some(base_edit),
                ),
            ],
            vec![
                mk_local("same.md", same),
                mk_local("local-edit.md", local_edited),
                mk_local("remote-edit.md", base_edit),
                mk_local("deleted-remotely.md", base_edit),
                mk_local("new-local.md", "# Brand New Local\n"),
            ],
            vec![
                mk_remote("p-same", "same.md", "v1", same),
                mk_remote("p-le", "local-edit.md", "v1", base_edit),
                mk_remote("p-re", "remote-edit.md", "v2", remote_edited),
                mk_remote("p-dl", "deleted-locally.md", "v1", base_edit),
                mk_remote("p-nr", "new-remote.md", "v1", "# Brand New Remote\n"),
            ],
        );

        assert_eq!(plan.noop_count, 1);
        assert_eq!(plan.push_count, 2); // local-edit.md + new-local.md
        assert_eq!(plan.write_local_count, 2); // remote-edit.md + new-remote.md
        assert_eq!(plan.delete_remote_count, 1); // deleted-locally.md
        assert_eq!(plan.delete_local_count, 1); // deleted-remotely.md
        assert_eq!(plan.merged_count, 0);
        assert_eq!(plan.conflict_count, 0);

        let by_path: HashMap<&str, &KnThreeWayAction> = plan
            .entries
            .iter()
            .map(|e| (e.rel_path.as_str(), &e.action))
            .collect();

        assert_eq!(by_path["same.md"], &KnThreeWayAction::Noop);
        assert!(matches!(
            by_path["local-edit.md"],
            KnThreeWayAction::PushLocal {
                base_version_id: Some(v),
                ..
            } if v == "v1"
        ));
        assert!(matches!(
            by_path["new-local.md"],
            KnThreeWayAction::PushLocal {
                base_version_id: None,
                ..
            }
        ));
        assert!(matches!(
            by_path["remote-edit.md"],
            KnThreeWayAction::WriteLocal {
                page_id,
                version_id,
                ..
            } if page_id == "p-re" && version_id == "v2"
        ));
        assert!(matches!(
            by_path["deleted-locally.md"],
            KnThreeWayAction::DeleteRemote {
                page_id,
                base_version_id: Some(v),
            } if page_id == "p-dl" && v == "v1"
        ));
        assert_eq!(
            by_path["deleted-remotely.md"],
            &KnThreeWayAction::DeleteLocal
        );
    }

    #[test]
    fn disjoint_body_hunks_auto_merge_cleanly() {
        let base = "\
# Architecture

## Storage
Postgres 17 on NVMe.

## Networking
HTTP/1.1 local loopback.
";
        let local = "\
# Architecture

## Storage
Postgres 17 on NVMe with WAL archiving.

## Networking
HTTP/1.1 local loopback.
";
        let remote = "\
# Architecture

## Storage
Postgres 17 on NVMe.

## Networking
HTTPS + Tailscale MagicDNS failover.
";

        let plan = kn_folder_sync_plan_three_way(
            vec![mk_wm("arch.md", Some("p1"), base, base, Some(base))],
            vec![mk_local("arch.md", local)],
            vec![mk_remote("p1", "arch.md", "v7", remote)],
        );

        assert_eq!(plan.merged_count, 1);
        assert_eq!(plan.conflict_count, 0);
        match &plan.entries[0].action {
            KnThreeWayAction::MergedBoth {
                merged_content,
                page_id,
                base_version_id,
                ..
            } => {
                assert_eq!(page_id, "p1");
                assert_eq!(base_version_id, "v7");
                assert!(merged_content.contains("Postgres 17 on NVMe with WAL archiving."));
                assert!(merged_content.contains("HTTPS + Tailscale MagicDNS failover."));
            }
            other => panic!("expected MergedBoth, got {other:?}"),
        }
    }

    #[test]
    fn yaml_frontmatter_keys_merge_cleanly_and_conflict_on_same_key_collision() {
        let base = "\
---
title: Roadmap
status: draft
owner: liam
---

## Q1
Ship Plane 1.
";
        let local = "\
---
title: Roadmap
status: in_review
owner: liam
local_tag: obsidian
---

## Q1
Ship Plane 1 and Plane 2.
";
        let remote = "\
---
title: Roadmap 2026
status: draft
remote_priority: p0
---

## Q1
Ship Plane 1.

## Q2
Ship Plane 3.
";

        let outcome = kn_folder_sync_merge_markdown_three_way(
            Some(base.to_string()),
            local.to_string(),
            remote.to_string(),
        );
        match outcome {
            KnMarkdownMergeOutcome::Clean { merged_content } => {
                assert!(merged_content.contains("title: Roadmap 2026\n"));
                assert!(merged_content.contains("status: in_review\n"));
                assert!(!merged_content.contains("owner: liam")); // deleted remotely while untouched locally
                assert!(merged_content.contains("local_tag: obsidian\n"));
                assert!(merged_content.contains("remote_priority: p0\n"));
                assert!(merged_content.contains("Ship Plane 1 and Plane 2."));
                assert!(merged_content.contains("Ship Plane 3."));
            }
            other => panic!("expected clean frontmatter+body merge, got {other:?}"),
        }

        // Conflicting edits to the SAME frontmatter key `status` must emit Conflict.
        let remote_conflicting_fm = "\
---
title: Roadmap
status: published
owner: liam
---

## Q1
Ship Plane 1.
";
        let conflict = kn_folder_sync_merge_markdown_three_way(
            Some(base.to_string()),
            local.to_string(),
            remote_conflicting_fm.to_string(),
        );
        assert!(matches!(conflict, KnMarkdownMergeOutcome::Conflict { .. }));
    }

    #[test]
    fn deletion_vs_edit_emits_conflict_suggestion_instead_of_data_loss() {
        let base = "# Runbook\n\nStep 1: check health.\n";
        let edited_local = "# Runbook\n\nStep 1: check health.\nStep 2: inspect logs.\n";
        let edited_remote = "# Runbook\n\nStep 1: verify Tailscale link.\n";

        let plan = kn_folder_sync_plan_three_way(
            vec![
                mk_wm(
                    "local-edited-remote-deleted.md",
                    Some("p-a"),
                    base,
                    base,
                    Some(base),
                ),
                mk_wm(
                    "local-deleted-remote-edited.md",
                    Some("p-b"),
                    base,
                    base,
                    Some(base),
                ),
            ],
            vec![mk_local("local-edited-remote-deleted.md", edited_local)],
            vec![mk_remote(
                "p-b",
                "local-deleted-remote-edited.md",
                "v9",
                edited_remote,
            )],
        );

        assert_eq!(plan.conflict_count, 2);
        assert_eq!(plan.delete_local_count, 0);
        assert_eq!(plan.delete_remote_count, 0);

        let by_path: HashMap<&str, &KnThreeWayAction> = plan
            .entries
            .iter()
            .map(|e| (e.rel_path.as_str(), &e.action))
            .collect();

        assert_eq!(
            by_path["local-edited-remote-deleted.md"],
            &KnThreeWayAction::ProposeConflictSuggestion {
                local_content: edited_local.to_string(),
                remote_content: String::new(),
                page_id: Some("p-a".to_string()),
                remote_version_id: None,
            }
        );
        assert_eq!(
            by_path["local-deleted-remote-edited.md"],
            &KnThreeWayAction::ProposeConflictSuggestion {
                local_content: String::new(),
                remote_content: edited_remote.to_string(),
                page_id: Some("p-b".to_string()),
                remote_version_id: Some("v9".to_string()),
            }
        );
    }

    #[test]
    fn overlapping_body_hunks_emit_propose_conflict_suggestion() {
        let base = "# Design\n\nDecision: TBD\n";
        let local = "# Design\n\nDecision: Use SQLite WAL on client\n";
        let remote = "# Design\n\nDecision: Use Postgres logical replication\n";

        let plan = kn_folder_sync_plan_three_way(
            vec![mk_wm("design.md", Some("p-des"), base, base, Some(base))],
            vec![mk_local("design.md", local)],
            vec![mk_remote("p-des", "design.md", "v42", remote)],
        );

        assert_eq!(plan.conflict_count, 1);
        assert_eq!(
            plan.entries[0].action,
            KnThreeWayAction::ProposeConflictSuggestion {
                local_content: local.to_string(),
                remote_content: remote.to_string(),
                page_id: Some("p-des".to_string()),
                remote_version_id: Some("v42".to_string()),
            }
        );
    }
}
