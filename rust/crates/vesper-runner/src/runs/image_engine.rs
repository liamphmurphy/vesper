//! Port of `server/internal/runs/image_engine.go`: image engines, the backend
//! that makes an image. A workspace chooses one ([`ENGINE_AUTO`] uses the first
//! connected: Codex, Antigravity, then Gemini API); a persona or a workflow
//! step may override it.
//!
//! Go's `Service.GeminiImageStatus` callback is
//! [`Service::gemini_image_status`](super::Service): without one the Gemini
//! API reads as "isn't configured".

use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CODEX};

use super::Service;
use super::chat_personas::chat_speaker_id;
use crate::chatmodels::Harness;
use crate::personas::store::get_persona;
use crate::store::models::ChatSession;
use crate::store::runner::{set_workspace_image_engine, workspace_image_engine};

pub const ENGINE_AUTO: &str = "auto";
pub const ENGINE_CODEX: &str = HARNESS_CODEX;
pub const ENGINE_ANTIGRAVITY: &str = HARNESS_ANTIGRAVITY;
pub const ENGINE_GEMINI: &str = "gemini";

/// Every selectable image engine in Auto preference order.
pub const IMAGE_ENGINES: [&str; 3] = [ENGINE_CODEX, ENGINE_ANTIGRAVITY, ENGINE_GEMINI];

/// Reports a workspace's Gemini API image provider readiness: its model, whether
/// it can make images, and why not (Go `Service.GeminiImageStatus`).
pub type GeminiImageStatusFn =
    Arc<dyn Fn(Uuid) -> BoxFuture<'static, (String, bool, String)> + Send + Sync>;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The Gemini API image provider's readiness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GeminiImageInfo {
    pub available: bool,
    pub model: String,
    pub reason: String,
}

/// Whether `s` names an engine (or auto).
pub fn valid_image_engine(s: &str) -> bool {
    s == ENGINE_AUTO || IMAGE_ENGINES.contains(&s)
}

/// How an engine reads to the person.
pub fn image_engine_label(engine: &str) -> &'static str {
    match engine {
        ENGINE_ANTIGRAVITY => "Antigravity",
        ENGINE_CODEX => "Codex",
        ENGINE_GEMINI => "Gemini API",
        _ => "an image engine",
    }
}

/// Chooses the engine and model that make an image without Gemini API status
/// (equivalent to [`pick_image_engine_with`] with an unconfigured Gemini
/// provider). `Err` is the reason none can, worded for the person.
pub fn pick_image_engine(
    catalog: &[Harness],
    preference: &str,
) -> Result<(String, String), String> {
    pick_image_engine_with(catalog, &GeminiImageInfo::default(), preference)
}

/// Chooses the engine and model that make an image. `preference` is an engine,
/// [`ENGINE_AUTO`] or "" (auto). The `Err` is why none can, worded for the
/// person; it names the engine they asked for, or each candidate when auto.
pub fn pick_image_engine_with(
    catalog: &[Harness],
    gemini: &GeminiImageInfo,
    preference: &str,
) -> Result<(String, String), String> {
    let candidates: Vec<&str> = if !preference.is_empty() && preference != ENGINE_AUTO {
        vec![preference]
    } else {
        IMAGE_ENGINES.to_vec()
    };
    let mut why: Vec<(&str, String)> = Vec::new();
    for name in &candidates {
        let name = *name;
        let reason = if name == ENGINE_GEMINI {
            if gemini.available {
                return Ok((ENGINE_GEMINI.to_owned(), gemini.model.clone()));
            }
            let r = gemini.reason.trim();
            if r.is_empty() {
                "isn't configured".to_owned()
            } else {
                r.to_owned()
            }
        } else {
            // The last match wins, as in Go's loop.
            match catalog.iter().rfind(|h| h.harness == name) {
                None => "isn't available".to_owned(),
                Some(h) if !h.available => format!("isn't available: {}", h.unavailable_reason),
                Some(h) => {
                    let mut picked = "";
                    for m in &h.models {
                        if picked.is_empty() || m.default {
                            picked = &m.id;
                        }
                    }
                    if !picked.is_empty() {
                        return Ok((name.to_owned(), picked.to_owned()));
                    }
                    "has no models available".to_owned()
                }
            }
        };
        why.push((name, reason));
    }
    let reason_of = |name: &str| {
        why.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, r)| r.as_str())
            .unwrap_or("")
    };
    if candidates.len() == 1 {
        return Err(format!(
            "{} {}",
            image_engine_label(candidates[0]),
            reason_of(candidates[0])
        ));
    }
    let parts: Vec<String> = candidates
        .iter()
        .map(|n| format!("{} {}", image_engine_label(n), reason_of(n)))
        .collect();
    Err(format!(
        "no image engine is connected ({})",
        parts.join("; ")
    ))
}

/// The engine a request should use: the persona's own choice when it has one,
/// else the workspace's.
pub async fn image_engine_preference(
    conn: &mut PgConnection,
    ws: Uuid,
    persona_engine: &str,
) -> Result<String, AppError> {
    if !persona_engine.is_empty() && persona_engine != ENGINE_AUTO {
        return Ok(persona_engine.to_owned());
    }
    let Some(engine) = workspace_image_engine(&mut *conn, ws).await.map_err(db)? else {
        return Ok(ENGINE_AUTO.to_owned());
    };
    if persona_engine == ENGINE_AUTO {
        return Ok(ENGINE_AUTO.to_owned());
    }
    Ok(engine)
}

/// The image engine the persona answering a chat has chosen ("" inherits the
/// workspace's).
pub(super) async fn chat_persona_image_engine(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<String, AppError> {
    let Some(id) = chat_speaker_id(chat) else {
        return Ok(String::new());
    };
    let p = get_persona(&mut *conn, id, chat.workspace_id, chat.created_by)
        .await
        .map_err(db)?;
    Ok(p.map(|p| p.image_engine).unwrap_or_default())
}

/// One engine and whether it can make images now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageEngineOption {
    pub engine: String,
    pub label: String,
    pub available: bool,
    pub reason: String,
    pub model: String,
}

impl Service {
    /// The Gemini API image provider's readiness for a workspace.
    pub(super) async fn gemini_image_info(&self, ws: Uuid) -> GeminiImageInfo {
        match &self.gemini_image_status {
            None => GeminiImageInfo {
                reason: "isn't configured".to_owned(),
                ..GeminiImageInfo::default()
            },
            Some(status) => {
                let (model, available, reason) = status(ws).await;
                GeminiImageInfo {
                    available,
                    model,
                    reason,
                }
            }
        }
    }

    /// Saves the workspace's choice.
    pub async fn set_workspace_image_engine(&self, ws: Uuid, engine: &str) -> Result<(), AppError> {
        if !valid_image_engine(engine) {
            return Err(AppError::invalid(
                "engine",
                "must be auto, codex, antigravity or gemini",
            ));
        }
        set_workspace_image_engine(&self.pool, ws, engine)
            .await
            .map_err(db)
    }

    /// Reads the workspace's choice.
    pub async fn workspace_image_engine(&self, ws: Uuid) -> Result<String, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        image_engine_preference(&mut conn, ws, "").await
    }

    /// Lists what the person can choose from and whether each is connected
    /// right now, for the Settings and persona pickers.
    pub async fn image_engine_options(&self, ws: Uuid) -> Result<Vec<ImageEngineOption>, AppError> {
        let catalog = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            self.chat_catalog().list(Some(&mut *conn), ws).await?
        };
        let gemini = self.gemini_image_info(ws).await;
        let mut out = Vec::new();
        for name in IMAGE_ENGINES {
            let picked = pick_image_engine_with(&catalog, &gemini, name);
            let label = image_engine_label(name);
            let mut opt = ImageEngineOption {
                engine: name.to_owned(),
                label: label.to_owned(),
                available: picked.is_ok(),
                ..ImageEngineOption::default()
            };
            match picked {
                Ok((_, model)) => opt.model = model,
                Err(reason) => {
                    let prefix = format!("{label} ");
                    opt.reason = reason.strip_prefix(&prefix).unwrap_or(&reason).to_owned();
                }
            }
            if name == ENGINE_GEMINI && opt.model.is_empty() {
                opt.model = gemini.model.clone();
            }
            out.push(opt);
        }
        Ok(out)
    }
}

#[cfg(test)]
#[path = "image_engine_tests.rs"]
mod tests;
