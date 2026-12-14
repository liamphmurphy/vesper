//! Reference images attached to a chat.
//!
//! Reference images (the persona's and the person's likeness, chosen in the
//! Library) are delivered into a chat's workspace for the model that makes
//! images: the Codex chat itself, or the one-shot image step of a
//! generate_image request. They are the person's own photos and pictures, so
//! their bytes and names never go into run events or logs.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{OPTION_IMAGE_GENERATION, caps_of};
use vesper_harness::gocompat::go_quote;

use super::execution::{Ctx, db};
use super::runner_lifecycle::{AttachmentStore, RunCtx, Runner};
use crate::runs::attachments::MAX_CHAT_ATTACHMENT_BYTES;
use crate::runs::chat_images::{
    REFERENCE_PERSON, REFERENCE_PERSONA, chat_images_on, chat_references,
};
use crate::store::chat as qc;
use crate::store::models::{LibraryItem, Run};

/// Holds a chat workspace's reference images, one per role.
pub const REFERENCE_DIR: &str = ".vesper-run/references/";

/// The roles in the order they are delivered.
pub const REFERENCE_ROLES: [&str; 2] = [REFERENCE_PERSONA, REFERENCE_PERSON];

/// Names a reference file by its stored type.
pub fn reference_ext(content_type: &str) -> &'static str {
    match content_type {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        _ => "",
    }
}

/// Every extension [`reference_ext`] names.
const REFERENCE_EXTS: [&str; 4] = [".png", ".jpg", ".webp", ".gif"];

/// The reference images delivered for one process: the files to write and
/// the delivered path of each role.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatReferences {
    pub files: HashMap<String, Vec<u8>>,
    pub paths: HashMap<String, String>,
}

impl ChatReferences {
    /// The delivered files in role order, for Codex image inputs.
    pub fn images(&self) -> Vec<String> {
        REFERENCE_ROLES
            .iter()
            .filter_map(|role| self.paths.get(*role).cloned())
            .collect()
    }
}

/// Tells a Codex chat which reference images this turn delivered; "" when
/// there are none.
pub fn codex_chat_reference_prompt(refs: &ChatReferences) -> String {
    if refs.paths.is_empty() {
        return String::new();
    }
    format!(
        "\n\n(Vesper: reference images for pictures you make: {}. Whenever an image you make shows you or the person, view the matching file first and keep that likeness.)",
        describe_references(&refs.paths, "you", "the person")
    )
}

/// Tells a chat that asks an image engine for images with generate_image
/// which references it may request; "" when there are none.
pub fn via_engine_reference_prompt(refs: &HashMap<String, LibraryItem>) -> String {
    let have: Vec<String> = REFERENCE_ROLES
        .iter()
        .filter(|role| refs.contains_key(**role))
        .map(|role| go_quote(role))
        .collect();
    if have.is_empty() {
        return String::new();
    }
    format!(
        "\n\n(Vesper: reference images are set for generate_image references {}. Pass \"persona\" whenever an image shows you and \"person\" whenever it shows the person, so their likeness is kept.)",
        have.join(" and ")
    )
}

/// Tells the image step which attached image shows whom; "" when none were
/// delivered.
pub fn image_step_reference_prompt(refs: &ChatReferences) -> String {
    if refs.paths.is_empty() {
        return String::new();
    }
    format!(
        "The attached reference images show the people in it: {}. Keep each one's likeness (face, hair, build, distinguishing features) wherever the image shows them. ",
        describe_references(
            &refs.paths,
            "the chat's persona",
            "the person the chat is with"
        )
    )
}

/// Says which file shows whom, naming the persona and the person as the
/// reader knows them.
fn describe_references(paths: &HashMap<String, String>, persona: &str, person: &str) -> String {
    let mut parts = Vec::new();
    for role in REFERENCE_ROLES {
        let Some(p) = paths.get(role) else { continue };
        let who = if role == REFERENCE_PERSON {
            person
        } else {
            persona
        };
        parts.push(format!("{p} shows {who}"));
    }
    parts.join("; ")
}

/// Reads a chat attachment's bytes from `store`, at most one more than an
/// attachment may hold. A missing object is [`AppError::NotFound`].
pub async fn read_attachment_from(
    store: &dyn AttachmentStore,
    bucket: &str,
    key: &str,
) -> Result<Vec<u8>, AppError> {
    store
        .get(bucket, key, MAX_CHAT_ATTACHMENT_BYTES as u64 + 1)
        .await
}

/// Reads the reference images of `run_id`'s chat for `roles` (`None`: every
/// role that has one) from `store`, without a [`Runner`]: the control plane's
/// image worker shares it with [`Runner::load_chat_references`]. Every other
/// name a role's file could have is written empty, so a cleared or replaced
/// picture doesn't stay in a workspace. An image that can't be read is left
/// out.
pub async fn load_chat_references_from(
    pool: &PgPool,
    store: Option<&dyn AttachmentStore>,
    bucket: &str,
    run_id: Uuid,
    roles: Option<&[String]>,
) -> ChatReferences {
    let mut out = ChatReferences::default();
    for role in REFERENCE_ROLES {
        for ext in REFERENCE_EXTS {
            out.files
                .insert(format!("{REFERENCE_DIR}{role}{ext}"), Vec::new());
        }
    }
    let Some(store) = store else {
        return out;
    };
    let refs = match chat_reference_items(pool, run_id).await {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(run = %run_id, %err, "chat references");
            return out;
        }
    };
    for role in REFERENCE_ROLES {
        let Some(it) = refs.get(role) else { continue };
        let ext = reference_ext(&it.content_type);
        if ext.is_empty() || roles.is_some_and(|rs| !rs.iter().any(|r| r == role)) {
            continue;
        }
        let body = match read_attachment_from(store, bucket, &it.blob_key).await {
            Ok(b) if !b.is_empty() && b.len() as i64 <= MAX_CHAT_ATTACHMENT_BYTES => b,
            Ok(_) => {
                tracing::warn!(run = %run_id, role, "read reference image");
                continue;
            }
            Err(err) => {
                tracing::warn!(run = %run_id, role, %err, "read reference image");
                continue;
            }
        };
        let p = format!("{REFERENCE_DIR}{role}{ext}");
        out.files.insert(p.clone(), body);
        out.paths.insert(role.to_string(), p);
    }
    out
}

/// The chat's reference items by role.
async fn chat_reference_items(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<HashMap<String, LibraryItem>, AppError> {
    let mut conn = pool.acquire().await.map_err(db)?;
    let chat = qc::chat_session_for_run(&mut *conn, Some(run_id))
        .await
        .map_err(db)?
        .ok_or_else(|| db(sqlx::Error::RowNotFound))?;
    chat_references(&mut conn, &chat).await
}

/// Non-inline chats may name available roles but never receive the photographs.
pub(super) async fn engine_reference_hint(pool: &PgPool, run_id: Uuid) -> Option<String> {
    let r: Result<Option<String>, AppError> = async {
        let mut conn = pool.acquire().await.map_err(db)?;
        let chat = qc::chat_session_for_run(&mut *conn, Some(run_id))
            .await
            .map_err(db)?
            .ok_or_else(|| db(sqlx::Error::RowNotFound))?;
        if !chat_images_on(&mut conn, &chat).await.unwrap_or(false) {
            return Ok(None);
        }
        let refs = chat_references(&mut conn, &chat).await?;
        Ok(Some(via_engine_reference_prompt(&refs)))
    }
    .await;
    match r {
        Ok(Some(prompt)) => Some(prompt),
        Ok(None) => None,
        Err(err) => {
            tracing::warn!(run = %run_id, %err, "chat references");
            None
        }
    }
}

impl Runner {
    /// Reads a chat attachment's bytes, at most one more than an attachment may hold. A missing
    /// object is [`AppError::NotFound`].
    pub(crate) async fn read_attachment(&self, key: &str) -> Result<Vec<u8>, AppError> {
        let Some(store) = &self.attachments else {
            return Err(AppError::internal("runner: no attachment storage"));
        };
        read_attachment_from(&**store, &self.cfg.attachment_bucket, key).await
    }

    /// Reads the chat's reference images for `roles` (`None`: every role
    /// that has one); see [`load_chat_references_from`].
    pub(crate) async fn load_chat_references(
        &self,
        run: &Run,
        roles: Option<&[String]>,
    ) -> ChatReferences {
        load_chat_references_from(
            &self.pool,
            self.attachments.as_deref(),
            &self.cfg.attachment_bucket,
            run.id,
            roles,
        )
        .await
    }

    /// What a chat turn gets of the reference images when its persona can
    /// make images: a Codex chat has them delivered, with a note naming the
    /// files; any other chat is told which references generate_image can
    /// use. Failures only leave the references out (`None` is no files
    /// and an empty prompt).
    pub async fn chat_turn_references(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
    ) -> Option<(HashMap<String, Vec<u8>>, String)> {
        if caps_of(&c.spec.harness).chat_inline_image_gen {
            if c.spec.option(OPTION_IMAGE_GENERATION) != "true" {
                return None;
            }
            let refs = self.load_chat_references(&c.run, None).await;
            let prompt = codex_chat_reference_prompt(&refs);
            return Some((refs.files, prompt));
        }
        engine_reference_hint(&self.pool, c.run.id)
            .await
            .map(|hint| (HashMap::new(), hint))
    }
}

#[cfg(test)]
#[path = "chat_references_tests.rs"]
mod tests;
