//! Port of `server/internal/semantic/living.go`: the Living Memory engine, a
//! local review-only analysis of the person's memories (contradictions, stale
//! entries, unlinked cross-note synthesis) and the resolution of its insights.
//!
//! Dates are formatted in UTC (Go formats in the server's local zone). The
//! per-page metadata comes from each page's lowest indexed chunk (Go takes
//! whichever chunk its map yields first).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{MemoryInsight, SemanticEmbedding};

use super::f16::{decode_vector, dot_slice, normalize};
use super::model_manager::is_neural_retrieval_model;
use super::recall::APPLE_NL_MODEL;
use super::rrf::{clip_snippet, cmp_f64};
use super::service::{KIND_MEMORY, KIND_PAGE, Service, page_visible};
use super::store::{self, LiveMemory, UpsertInsight};
use crate::memory::{self, Owner, Scope, TYPE_MOMENT};

pub const INSIGHT_CONTRADICTION: &str = "contradiction";
pub const INSIGHT_STALE: &str = "stale";
pub const INSIGHT_SYNTHESIS: &str = "synthesis";

/// How often the background Living Memory pass runs when on AC power.
/// Throttled (battery/Low Power Mode) defers runs.
pub const SLEEP_CONSOLIDATOR_INTERVAL: Duration = Duration::from_secs(30 * 60);

const CONTRADICTION_MIN_COSINE: f64 = 0.36;
const SYNTHESIS_PAGE_MIN_COSINE: f64 = 0.48;
const SYNTHESIS_MEM_MIN_COSINE: f64 = 0.50;

/// `(contradiction, synthesis page, synthesis memory)` cosine floors.
fn living_min_cosines(model: &str) -> (f64, f64, f64) {
    if is_neural_retrieval_model(model) || model == APPLE_NL_MODEL {
        return (0.62, 0.64, 0.64);
    }
    (
        CONTRADICTION_MIN_COSINE,
        SYNTHESIS_PAGE_MIN_COSINE,
        SYNTHESIS_MEM_MIN_COSINE,
    )
}

/// How fresh or stale one live memory is, from its type-aware decay curve,
/// last edit time, and Auto-RAG recall history.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryFreshness {
    /// 0.0 (stale) .. 1.0 (fresh).
    pub score: f64,
    /// `"fresh"`, `"aging"`, `"stale"`.
    pub label: String,
    pub stale: bool,
    pub days_since_active: i64,
    pub threshold_days: i64,
    pub recall_count: i32,
}

/// Points to one Memory or Knowledge page referenced by an insight.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InsightRef {
    /// `"memory"` or `"page"`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snippet: String,
    #[serde(default)]
    pub href: String,
    /// `"newer"`, `"older"`, `"target"`, `"source_a"`, `"source_b"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
}

/// The API representation of one reviewable Living Memory insight.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryInsightView {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub source_refs: Vec<InsightRef>,
    pub confidence: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Open insights by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct InsightCounts {
    pub contradiction: usize,
    pub stale: usize,
    pub synthesis: usize,
    pub total: usize,
}

/// What one Sleep Consolidator pass detected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SleepPassStats {
    pub contradictions: usize,
    pub stale: usize,
    pub synthesis: usize,
    pub upserted: usize,
}

/// The explainable decay score for a live memory. Moments never decay;
/// volatile types (project/work) decay faster than durable personal
/// traits/preferences; recent Auto-RAG recalls keep a memory fresh.
pub fn compute_memory_freshness(
    mem_type: &str,
    updated_at: DateTime<Utc>,
    last_recalled_at: Option<DateTime<Utc>>,
    recall_count: i32,
    now: DateTime<Utc>,
) -> MemoryFreshness {
    if mem_type == TYPE_MOMENT {
        return MemoryFreshness {
            score: 1.0,
            label: "fresh".to_owned(),
            stale: false,
            days_since_active: 0,
            threshold_days: 0,
            recall_count,
        };
    }

    let (half_life_days, threshold_days) = freshness_curve(mem_type);
    let mut last_active = updated_at;
    if let Some(r) = last_recalled_at
        && r > last_active
    {
        last_active = r;
    }
    let days = ((now - last_active).num_milliseconds() as f64 / 3_600_000.0 / 24.0).max(0.0);
    // Repeated recalls gently extend the effective half-life (up to 1.6x).
    let recall_factor = 1.0 + f64::min(0.6, f64::from(recall_count.max(0)) * 0.1);
    let eff_half_life = half_life_days * recall_factor;
    let score = (-std::f64::consts::LN_2 * days / eff_half_life).exp();
    let score = (score.clamp(0.0, 1.0) * 1000.0).round() / 1000.0;

    let mut stale = days >= threshold_days as f64;
    let label = if stale || score < 0.35 {
        stale = true;
        "stale"
    } else if score < 0.65 {
        "aging"
    } else {
        "fresh"
    };
    MemoryFreshness {
        score,
        label: label.to_owned(),
        stale,
        days_since_active: days.floor() as i64,
        threshold_days,
        recall_count,
    }
}

fn freshness_curve(mem_type: &str) -> (f64, i64) {
    match mem_type {
        "project" => (45.0, 60),
        "work" => (75.0, 90),
        "fact" | "other" => (120.0, 150),
        "preference" | "life" | "person" => (240.0, 300),
        _ => (120.0, 150),
    }
}

fn non_empty_str<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.trim().is_empty() { b } else { a }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn to_json<T: Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
}

fn memory_ref(m: &LiveMemory, role: &str, snippet_len: usize) -> InsightRef {
    InsightRef {
        kind: KIND_MEMORY.to_owned(),
        id: m.id.to_string(),
        title: m.title.clone(),
        subtitle: m.r#type.clone(),
        snippet: clip_snippet(non_empty_str(&m.summary, &m.body), snippet_len),
        href: format!("/settings/memory?focus={}", m.id),
        role: role.to_owned(),
    }
}

impl Service {
    /// Periodically runs the Living Memory sleep pass across all workspaces
    /// while on AC power, skipping runs while throttled. Runs until dropped.
    pub async fn run_sleep_consolidator(&self) {
        // Initial warmup delay so startup indexing completes first.
        tokio::time::sleep(Duration::from_secs(90)).await;

        let mut ticker = tokio::time::interval(SLEEP_CONSOLIDATOR_INTERVAL);
        loop {
            // The first tick is immediate, matching Go's initial `runOnce()`.
            ticker.tick().await;
            self.sleep_consolidator_once().await;
        }
    }

    async fn sleep_consolidator_once(&self) {
        if self.is_throttled() {
            return;
        }
        let Ok(ws_ids) = store::list_workspace_ids_for_semantic(&self.pool).await else {
            return;
        };
        for ws in ws_ids {
            if self.is_throttled() {
                return;
            }
            match self.run_sleep_pass(ws, Utc::now()).await {
                Err(err) => tracing::warn!(workspace = %ws, %err, "living memory sleep pass"),
                Ok(stats) if stats.upserted > 0 => tracing::info!(
                    workspace = %ws,
                    contradictions = stats.contradictions,
                    stale = stats.stale,
                    synthesis = stats.synthesis,
                    "living memory sleep pass"
                ),
                Ok(_) => {}
            }
        }
    }

    /// Executes one local, review-only Living Memory analysis pass for a
    /// workspace: contradiction detection, staleness review, and unlinked
    /// cross-note/memory synthesis. Never mutates or deletes any memory.
    pub async fn run_sleep_pass(
        &self,
        ws: Uuid,
        now: DateTime<Utc>,
    ) -> Result<SleepPassStats, AppError> {
        let mut stats = SleepPassStats::default();

        // Ensure vectors are reasonably current before comparing semantic
        // neighbors; a failed catch-up pass still leaves the loaded vectors.
        let _ = self.index_workspace(ws, 64).await;
        let entries = self.ensure_loaded(ws).await?;
        let mems = store::list_workspace_live_memories_for_living(&self.pool, ws).await?;

        let model = self.embedder.model();
        let (min_contra_sim, min_synth_page_sim, min_synth_mem_sim) = living_min_cosines(&model);
        let mut mem_vec: HashMap<Uuid, Vec<f32>> = HashMap::new();
        let mut page_vecs: HashMap<Uuid, Vec<Vec<f32>>> = HashMap::new();
        let mut page_meta: HashMap<Uuid, SemanticEmbedding> = HashMap::new();
        for e in &entries {
            if e.model != model || e.vector_f16.is_empty() {
                continue;
            }
            match e.source_kind.as_str() {
                KIND_MEMORY => {
                    if e.chunk_index == 0 {
                        mem_vec.insert(e.source_id, normalize(&decode_vector(&e.vector_f16)));
                    }
                }
                KIND_PAGE => {
                    if e.audience == "agent" {
                        continue;
                    }
                    page_vecs
                        .entry(e.source_id)
                        .or_default()
                        .push(decode_vector(&e.vector_f16));
                    let keep = page_meta
                        .get(&e.source_id)
                        .is_none_or(|cur| e.chunk_index < cur.chunk_index);
                    if keep {
                        page_meta.insert(e.source_id, (**e).clone());
                    }
                }
                _ => {}
            }
        }

        // Group memories per user + memory bucket (person/persona/space).
        let mut buckets: HashMap<(Uuid, Uuid, Uuid), Vec<&LiveMemory>> = HashMap::new();
        let mut user_ids: HashSet<Uuid> = HashSet::new();
        for m in &mems {
            user_ids.insert(m.user_id);
            buckets
                .entry((
                    m.user_id,
                    m.persona_id.unwrap_or(Uuid::nil()),
                    m.space_id.unwrap_or(Uuid::nil()),
                ))
                .or_default()
                .push(m);
        }

        // 1. Contradiction detection inside each scoped memory bucket.
        for group in buckets.values() {
            if group.len() < 2 {
                continue;
            }
            // `group` is ordered newest first (updated_at DESC).
            let mut found_for_group = 0;
            let mut i = 0;
            while i < group.len() && found_for_group < 12 {
                let a = group[i];
                i += 1;
                if a.r#type == TYPE_MOMENT {
                    continue;
                }
                let Some(va) = mem_vec.get(&a.id).filter(|v| !v.is_empty()) else {
                    continue;
                };
                let text_a = format!("{} {} {}", a.title, a.summary, clip_snippet(&a.body, 240))
                    .trim()
                    .to_owned();
                let mut j = i;
                while j < group.len() && found_for_group < 12 {
                    let b = group[j];
                    j += 1;
                    if b.r#type == TYPE_MOMENT {
                        continue;
                    }
                    let Some(vb) = mem_vec.get(&b.id).filter(|v| v.len() == va.len()) else {
                        continue;
                    };
                    let sim = f64::from(dot_slice(va, vb));
                    if sim < min_contra_sim {
                        continue;
                    }
                    let text_b =
                        format!("{} {} {}", b.title, b.summary, clip_snippet(&b.body, 240))
                            .trim()
                            .to_owned();
                    let Some((reason, conf)) = detect_contradiction_signal(&text_a, &text_b, sim)
                    else {
                        continue;
                    };
                    let (mut id1, mut id2) = (a.id.to_string(), b.id.to_string());
                    if id1 > id2 {
                        std::mem::swap(&mut id1, &mut id2);
                    }
                    let refs = vec![memory_ref(a, "newer", 180), memory_ref(b, "older", 180)];
                    let up = store::upsert_memory_insight(
                        &self.pool,
                        &UpsertInsight {
                            workspace_id: ws,
                            user_id: a.user_id,
                            persona_id: a.persona_id,
                            kind: INSIGHT_CONTRADICTION.to_owned(),
                            fingerprint: format!("contradiction:{id1}:{id2}"),
                            title: format!(
                                "Possible conflict: {} vs {}",
                                clip_snippet(&a.title, 48),
                                clip_snippet(&b.title, 48)
                            ),
                            summary: reason,
                            detail: format!(
                                "Newer ({}): {}\nOlder ({}): {}",
                                a.updated_at.format("%Y-%m-%d"),
                                non_empty_str(&a.summary, &a.title),
                                b.updated_at.format("%Y-%m-%d"),
                                non_empty_str(&b.summary, &b.title)
                            ),
                            source_refs: to_json(&refs),
                            confidence: conf,
                        },
                    )
                    .await;
                    if up.is_ok() {
                        stats.contradictions += 1;
                        stats.upserted += 1;
                        found_for_group += 1;
                    }
                }
            }
        }

        // 2. Stale memory review (top 15 stalest per user).
        let mut stale_by_user: HashMap<Uuid, Vec<(&LiveMemory, MemoryFreshness)>> = HashMap::new();
        for m in &mems {
            let f = compute_memory_freshness(
                &m.r#type,
                m.updated_at,
                m.last_recalled_at,
                m.recall_count,
                now,
            );
            if f.stale {
                stale_by_user.entry(m.user_id).or_default().push((m, f));
            }
        }
        for (uid, mut items) in stale_by_user {
            items.sort_by(|a, b| cmp_f64(a.1.score, b.1.score));
            items.truncate(15);
            for (m, fresh) in items {
                let refs = vec![memory_ref(m, "target", 180)];
                let summary = format!(
                    "Untouched for {} days ({} memory, recalled {}×).",
                    fresh.days_since_active, m.r#type, m.recall_count
                );
                let up = store::upsert_memory_insight(
                    &self.pool,
                    &UpsertInsight {
                        workspace_id: ws,
                        user_id: uid,
                        persona_id: m.persona_id,
                        kind: INSIGHT_STALE.to_owned(),
                        fingerprint: format!("stale:{}:{}-{:02}", m.id, now.year(), now.month()),
                        title: format!("Stale memory: {}", clip_snippet(&m.title, 64)),
                        summary,
                        detail: non_empty_str(&m.summary, &clip_snippet(&m.body, 240)).to_owned(),
                        source_refs: to_json(&refs),
                        confidence: round3(1.0 - fresh.score),
                    },
                )
                .await;
                if up.is_ok() {
                    stats.stale += 1;
                    stats.upserted += 1;
                }
            }
        }

        // 3. Cross-note & Page<->Memory synthesis detection.
        let mut linked_pairs: HashSet<(Uuid, Uuid)> = HashSet::new();
        if let Ok(links) = store::list_workspace_knowledge_link_pairs(&self.pool, ws).await {
            for (src, tgt) in links {
                linked_pairs.insert((src, tgt));
                linked_pairs.insert((tgt, src));
            }
        }

        // Compute averaged page vectors once.
        let mut page_avg: HashMap<Uuid, Vec<f32>> = HashMap::with_capacity(page_vecs.len());
        for (pid, vecs) in &page_vecs {
            let Some(first) = vecs.first() else {
                continue;
            };
            let mut avg = vec![0.0_f32; first.len()];
            for v in vecs {
                if v.len() != avg.len() {
                    continue;
                }
                for (a, x) in avg.iter_mut().zip(v) {
                    *a += x;
                }
            }
            page_avg.insert(*pid, normalize(&avg));
        }

        // Private page owners also appear in the user set even with 0 memories.
        for meta in page_meta.values() {
            if let Some(o) = meta.owner_user_id {
                user_ids.insert(o);
            }
        }

        struct SynthCand {
            fp: String,
            title: String,
            summary: String,
            detail: String,
            refs: Vec<InsightRef>,
            confidence: f64,
        }

        for uid in user_ids {
            let mut visible_pages: Vec<Uuid> = page_meta
                .iter()
                .filter(|(pid, meta)| {
                    page_visible(meta, Some(uid), false)
                        && page_avg.get(pid).is_some_and(|v| !v.is_empty())
                })
                .map(|(pid, _)| *pid)
                .collect();
            visible_pages.sort_by_key(Uuid::to_string);

            let mut cands: Vec<SynthCand> = Vec::new();

            // 3a. Unlinked Knowledge page pairs with high semantic overlap.
            for (i, &id_a) in visible_pages.iter().enumerate() {
                let (Some(v_a), Some(meta_a)) = (page_avg.get(&id_a), page_meta.get(&id_a)) else {
                    continue;
                };
                for &id_b in &visible_pages[i + 1..] {
                    if linked_pairs.contains(&(id_a, id_b)) {
                        continue;
                    }
                    let (Some(v_b), Some(meta_b)) = (page_avg.get(&id_b), page_meta.get(&id_b))
                    else {
                        continue;
                    };
                    if v_b.len() != v_a.len() {
                        continue;
                    }
                    let sim = f64::from(dot_slice(v_a, v_b));
                    if sim < min_synth_page_sim {
                        continue;
                    }
                    cands.push(SynthCand {
                        fp: format!("synthesis:page:{id_a}:page:{id_b}"),
                        title: format!(
                            "Unlinked related notes: {} ↔ {}",
                            clip_snippet(&meta_a.title, 36),
                            clip_snippet(&meta_b.title, 36)
                        ),
                        summary: format!(
                            "{:.0}% semantic overlap with no [[wikilink]] between them yet.",
                            sim * 100.0
                        ),
                        detail: format!(
                            "{}: {}\n{}: {}",
                            meta_a.title,
                            clip_snippet(&meta_a.snippet, 140),
                            meta_b.title,
                            clip_snippet(&meta_b.snippet, 140)
                        ),
                        refs: vec![
                            page_ref(id_a, meta_a, "source_a"),
                            page_ref(id_b, meta_b, "source_b"),
                        ],
                        confidence: round3(sim),
                    });
                }
            }

            // 3b. Strong Knowledge page <-> Memory bridges.
            for m in &mems {
                if m.user_id != uid || m.persona_id.is_some() || m.r#type == TYPE_MOMENT {
                    continue;
                }
                let Some(vm) = mem_vec.get(&m.id).filter(|v| !v.is_empty()) else {
                    continue;
                };
                for pid in &visible_pages {
                    let (Some(vp), Some(meta_p)) = (page_avg.get(pid), page_meta.get(pid)) else {
                        continue;
                    };
                    if vp.len() != vm.len() {
                        continue;
                    }
                    let sim = f64::from(dot_slice(vm, vp));
                    if sim < min_synth_mem_sim {
                        continue;
                    }
                    cands.push(SynthCand {
                        fp: format!("synthesis:memory:{}:page:{pid}", m.id),
                        title: format!(
                            "Memory aligns with note: {} ↔ {}",
                            clip_snippet(&m.title, 34),
                            clip_snippet(&meta_p.title, 34)
                        ),
                        summary: format!(
                            "{:.0}% semantic match between your memory and Knowledge page.",
                            sim * 100.0
                        ),
                        detail: format!(
                            "Memory: {}\nPage ({}): {}",
                            non_empty_str(&m.summary, &m.title),
                            meta_p.path,
                            clip_snippet(&meta_p.snippet, 140)
                        ),
                        refs: vec![
                            memory_ref(m, "source_a", 160),
                            page_ref(*pid, meta_p, "source_b"),
                        ],
                        confidence: round3(sim),
                    });
                }
            }

            cands.sort_by(|a, b| cmp_f64(b.confidence, a.confidence).then_with(|| a.fp.cmp(&b.fp)));
            cands.truncate(10);
            for cand in cands {
                let up = store::upsert_memory_insight(
                    &self.pool,
                    &UpsertInsight {
                        workspace_id: ws,
                        user_id: uid,
                        persona_id: None,
                        kind: INSIGHT_SYNTHESIS.to_owned(),
                        fingerprint: cand.fp,
                        title: cand.title,
                        summary: cand.summary,
                        detail: cand.detail,
                        source_refs: to_json(&cand.refs),
                        confidence: cand.confidence,
                    },
                )
                .await;
                if up.is_ok() {
                    stats.synthesis += 1;
                    stats.upserted += 1;
                }
            }
        }

        Ok(stats)
    }

    /// Living Memory insights, open counts, and the per-memory freshness map.
    pub async fn list_insights(
        &self,
        ws: Uuid,
        user: Uuid,
        status_filter: &str,
        kind_filter: &str,
        limit: i32,
    ) -> Result<
        (
            Vec<MemoryInsightView>,
            InsightCounts,
            HashMap<String, MemoryFreshness>,
        ),
        AppError,
    > {
        let limit = if limit <= 0 || limit > 200 { 50 } else { limit };
        let st = (!status_filter.is_empty()).then_some(status_filter);
        let kind = (!kind_filter.is_empty()).then_some(kind_filter);
        let rows = store::list_memory_insights(&self.pool, ws, user, st, kind, limit).await?;
        let mut out = Vec::with_capacity(rows.len());
        let mut counts = InsightCounts::default();
        for r in rows {
            if r.status == "open" {
                counts.total += 1;
                match r.kind.as_str() {
                    INSIGHT_CONTRADICTION => counts.contradiction += 1,
                    INSIGHT_STALE => counts.stale += 1,
                    INSIGHT_SYNTHESIS => counts.synthesis += 1,
                    _ => {}
                }
            }
            out.push(to_insight_view(r));
        }

        let now = Utc::now();
        let mut fresh_map = HashMap::new();
        // A failed read leaves the freshness map empty.
        if let Ok(mems) = store::list_user_live_memories_for_freshness(&self.pool, ws, user).await {
            for m in mems {
                fresh_map.insert(
                    m.id.to_string(),
                    compute_memory_freshness(
                        &m.r#type,
                        m.updated_at,
                        m.last_recalled_at,
                        m.recall_count,
                        now,
                    ),
                );
            }
        }
        Ok((out, counts, fresh_map))
    }

    /// Applies a user-confirmed resolution action to one Living Memory
    /// insight.
    pub async fn resolve_insight(
        &self,
        ws: Uuid,
        user: Uuid,
        insight_id: Uuid,
        action: &str,
    ) -> Result<MemoryInsightView, AppError> {
        let row = store::get_memory_insight(&self.pool, insight_id, ws, user)
            .await?
            .ok_or(AppError::NotFound)?;

        let view = to_insight_view(row);
        let mem_svc = memory::Service::new(self.pool.clone());
        let owner = Owner {
            workspace_id: ws,
            user_id: user,
            persona_id: None,
            scope: Scope::All,
            space_id: None,
        };

        let mut new_status = "accepted";
        match action {
            "dismiss" => new_status = "dismissed",
            "accept" => {}
            "keep_fresh" => {
                for r in &view.source_refs {
                    if r.kind == KIND_MEMORY
                        && let Ok(id) = Uuid::parse_str(&r.id)
                    {
                        // A memory that vanished since the insight needs no touch.
                        let _ = store::touch_memory_freshness(&self.pool, id, ws, user).await;
                    }
                }
            }
            "retire_older" => {
                let (mut newer, mut older) = (Uuid::nil(), Uuid::nil());
                for r in &view.source_refs {
                    if r.kind != KIND_MEMORY {
                        continue;
                    }
                    let Ok(id) = Uuid::parse_str(&r.id) else {
                        continue;
                    };
                    match r.role.as_str() {
                        "newer" => newer = id,
                        "older" => older = id,
                        _ => {}
                    }
                }
                if older.is_nil() || newer.is_nil() {
                    return Err(AppError::invalid(
                        "action",
                        "insight does not reference a newer/older memory pair",
                    ));
                }
                match mem_svc
                    .supersede(
                        &owner,
                        older,
                        Some(newer),
                        "Retired via Living Memory contradiction review",
                    )
                    .await
                {
                    Ok(_) | Err(AppError::NotFound) => {}
                    Err(e) => return Err(e),
                }
            }
            "forget_target" => {
                let target = view
                    .source_refs
                    .iter()
                    .filter(|r| r.kind == KIND_MEMORY)
                    .find_map(|r| Uuid::parse_str(&r.id).ok());
                let Some(target) = target else {
                    return Err(AppError::invalid("action", "insight has no target memory"));
                };
                match mem_svc.forget(&owner, target).await {
                    Ok(()) | Err(AppError::NotFound) => {}
                    Err(e) => return Err(e),
                }
            }
            _ => {
                return Err(AppError::invalid(
                    "action",
                    "must be dismiss, accept, keep_fresh, retire_older, or forget_target",
                ));
            }
        }

        let updated =
            store::resolve_memory_insight(&self.pool, insight_id, ws, user, new_status).await?;
        Ok(to_insight_view(updated))
    }
}

fn page_ref(id: Uuid, meta: &SemanticEmbedding, role: &str) -> InsightRef {
    InsightRef {
        kind: KIND_PAGE.to_owned(),
        id: id.to_string(),
        title: meta.title.clone(),
        subtitle: meta.path.clone(),
        snippet: clip_snippet(&meta.snippet, 160),
        href: format!("/knowledge/{id}"),
        role: role.to_owned(),
    }
}

fn to_insight_view(r: MemoryInsight) -> MemoryInsightView {
    let refs: Vec<InsightRef> = serde_json::from_value(r.source_refs).unwrap_or_default();
    MemoryInsightView {
        id: r.id,
        persona_id: r.persona_id,
        kind: r.kind,
        status: r.status,
        title: r.title,
        summary: r.summary,
        detail: r.detail,
        source_refs: refs,
        confidence: r.confidence,
        created_at: r.created_at,
        updated_at: r.updated_at,
        resolved_at: r.resolved_at,
    }
}

const NEGATION_MARKERS: &[&str] = &[
    " stopped ",
    " quit ",
    " no longer ",
    " don't ",
    " doesn't ",
    " do not ",
    " does not ",
    " never ",
    " avoid ",
    " avoids ",
    " broke up ",
    " left ",
    " dropped ",
    " discontinued ",
    " switched away ",
    " went off ",
    " got off ",
    " swore off ",
    " cut off ",
    " weaned off ",
    " not using ",
    " gave up ",
];

const REPLACEMENT_MARKERS: &[&str] = &[
    " switched to ",
    " moved to ",
    " migrated to ",
    " replaced ",
    " instead of ",
    " now uses ",
    " now prefers ",
    " changed to ",
];

/// Checks whether two semantically close memories on the same subject show a
/// polarity flip (e.g. stopped/avoids vs active) or an explicit replacement
/// shift (e.g. switched/moved to something new). Returns the explanation and
/// a confidence.
pub(crate) fn detect_contradiction_signal(
    newer_text: &str,
    older_text: &str,
    cosine: f64,
) -> Option<(String, f64)> {
    let ln = normalize_marker_text(newer_text);
    let lo = normalize_marker_text(older_text);
    let neg_n = contains_any_marker(&ln, NEGATION_MARKERS);
    let neg_o = contains_any_marker(&lo, NEGATION_MARKERS);
    let rep_n = contains_any_marker(&ln, REPLACEMENT_MARKERS);
    let rep_o = contains_any_marker(&lo, REPLACEMENT_MARKERS);

    if neg_n != neg_o {
        let conf = f64::min(0.95, round3(cosine * 0.7 + 0.30));
        return Some((
            format!(
                "Both memories cover the same topic ({:.0}% similar) with opposite stance or negation.",
                cosine * 100.0
            ),
            conf,
        ));
    }
    if rep_n && !rep_o {
        let conf = f64::min(0.92, round3(cosine * 0.65 + 0.28));
        return Some((
            format!(
                "Newer memory describes a switch or replacement on the same topic ({:.0}% similar).",
                cosine * 100.0
            ),
            conf,
        ));
    }
    None
}

/// Lowercases text, normalizes typographic apostrophes, and replaces
/// non-alphanumeric punctuation with single spaces flanked by spaces so
/// negation/replacement markers only match on whole word boundaries.
pub(crate) fn normalize_marker_text(text: &str) -> String {
    let mut b = String::with_capacity(text.len() + 2);
    b.push(' ');
    let mut prev_space = true;
    for r in text.to_lowercase().chars() {
        let r = if r == '\u{2019}' { '\'' } else { r };
        if r.is_alphabetic() || r.is_numeric() || r == '\'' {
            b.push(r);
            prev_space = false;
        } else if !prev_space {
            b.push(' ');
            prev_space = true;
        }
    }
    if !prev_space {
        b.push(' ');
    }
    b
}

fn contains_any_marker(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| text.contains(m))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    /// Port of `TestComputeMemoryFreshnessDecayAndRecallBoost`.
    #[test]
    fn compute_memory_freshness_decay_and_recall_boost() {
        let now = Utc
            .with_ymd_and_hms(2026, 11, 29, 0, 0, 0)
            .single()
            .expect("date");
        let day = chrono::Duration::days(1);

        // Moment never decays.
        let moment = compute_memory_freshness(TYPE_MOMENT, now - day * 400, None, 0, now);
        assert!(
            !moment.stale && moment.score == 1.0 && moment.label == "fresh",
            "{moment:?}"
        );

        // An unrecalled 90-day-old project memory is stale.
        let stale_proj = compute_memory_freshness("project", now - day * 90, None, 0, now);
        assert!(
            stale_proj.stale && stale_proj.label == "stale" && stale_proj.days_since_active >= 89,
            "{stale_proj:?}"
        );

        // The same old project memory recalled 2 days ago stays fresh.
        let recent_recall = now - chrono::Duration::hours(48);
        let recalled =
            compute_memory_freshness("project", now - day * 90, Some(recent_recall), 4, now);
        assert!(
            !recalled.stale && recalled.label == "fresh" && recalled.recall_count == 4,
            "{recalled:?}"
        );

        // An aging memory sits between fresh and stale.
        let aging = compute_memory_freshness("project", now - day * 30, None, 0, now);
        assert_eq!(aging.label, "aging", "{aging:?}");
    }

    #[test]
    fn contradiction_markers_are_word_bounded() {
        // "day off", "kickoff" and "off-the-shelf" are not cessation phrases.
        let a = "Hardware launch schedule Planning hardware launch";
        let b = "Hardware launch kickoff Taking a day off after hardware launch kickoff; uses off-the-shelf component procurement.";
        assert!(detect_contradiction_signal(a, b, 0.8).is_none());
        assert!(detect_contradiction_signal(b, a, 0.8).is_none());

        // A genuine cessation phrase flags a polarity flip either way.
        let espresso = "Morning espresso habit Drinks morning espresso every day.";
        let went_off = "Morning espresso change Went off morning espresso completely.";
        let (reason, conf) = detect_contradiction_signal(went_off, espresso, 0.5).expect("flip");
        assert!(reason.contains("opposite stance"), "{reason}");
        assert!((conf - 0.65).abs() < 1e-9, "{conf}");

        // A replacement in only the newer memory is flagged.
        let (reason, _) =
            detect_contradiction_signal("We switched to Postgres.", "We use MySQL.", 0.5)
                .expect("replace");
        assert!(reason.contains("switch or replacement"), "{reason}");
        assert_eq!(normalize_marker_text("Don’t stop!"), " don't stop ");
    }
}
