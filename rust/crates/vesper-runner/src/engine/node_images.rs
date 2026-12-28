//! Generated images a Node Link node staged for a chat turn. The node uploads
//! each outbox image to a lease-scoped slot beside the turn's transcript
//! (`vesper_node_proto::image_slot_key`); settlement promotes them to
//! chat attachments only after checking that each one really is an image and
//! that its owner's generated-image quota has room. The caller checks the
//! frozen run allows image generation before calling [`collect`].
use serde_json::json;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
use vesper_core::blob::{BlobError, Store};
use vesper_node_proto::{IMAGE_SLOTS, MAX_IMAGE_BYTES, MAX_IMAGE_SLOTS, image_slot_key};

use super::chat::GeneratedImage;
use super::outbox::OutboxLimits;
use crate::runs::attachments::{chat_attachment_key, chat_attachment_name, generated_image_type};
use crate::store::{chat as qc, runs as qs};

/// Where nodes upload the slots: the one bucket node callers may write
/// (`vesper_node`'s transcript bucket).
const SLOT_BUCKET: &str = "run-logs";

/// Moves the turn's staged images into `bucket` as the chat owner's
/// generated images using explicit server-clamped Space outbox limits and
/// optional Space-scoped media quota accounting, deleting every slot it reads.
#[allow(clippy::too_many_arguments)]
pub(super) async fn collect_with_limits(
    pool: &PgPool,
    blobs: &Store,
    bucket: &str,
    run: Uuid,
    turn: Uuid,
    owner: (Uuid, Uuid),
    space_id: Option<Uuid>,
    limits: OutboxLimits,
) -> Vec<GeneratedImage> {
    collect_report_with_limits(pool, blobs, bucket, run, turn, owner, space_id, limits)
        .await
        .images
}

/// What [`collect_report`] promoted, and whether the quota turned any away.
pub(super) struct Collected {
    pub images: Vec<GeneratedImage>,
    /// An image was dropped because the owner's storage was full.
    pub quota_hit: bool,
}

/// [`collect`], also saying whether the quota dropped an image: a workflow
/// step that ends with nothing stored tells the person to free space.
pub(super) async fn collect_report(
    pool: &PgPool,
    blobs: &Store,
    bucket: &str,
    run: Uuid,
    turn: Uuid,
    owner: (Uuid, Uuid),
) -> Collected {
    collect_report_with_limits(
        pool,
        blobs,
        bucket,
        run,
        turn,
        owner,
        None,
        OutboxLimits::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn collect_report_with_limits(
    pool: &PgPool,
    blobs: &Store,
    bucket: &str,
    run: Uuid,
    turn: Uuid,
    owner: (Uuid, Uuid),
    space_id: Option<Uuid>,
    limits: OutboxLimits,
) -> Collected {
    let (workspace, user) = owner;
    let limits = limits.clamped();
    let max_slots = limits.max_files.min(MAX_IMAGE_SLOTS);
    let max_bytes = limits.max_file_bytes.min(MAX_IMAGE_BYTES);
    let max_slot_bytes = (max_bytes + 256) as u64;
    let mut images = Vec::new();
    let mut skipped = Vec::new();
    let mut quota_hit = false;
    let mut budget: Option<qc::MediaQuotaBudget> = None;
    for index in 0..max_slots {
        let slot = image_slot_key(&run.to_string(), &turn.to_string(), index);
        // Nodes fill slots in order, so the first missing one ends the list.
        let Some(data) = read_slot(blobs, &slot, max_slot_bytes).await else {
            break;
        };
        if let Err(err) = blobs.delete(SLOT_BUCKET, &slot).await {
            tracing::warn!(%run, %turn, %err, "remove staged image");
        }
        let Some(raw) = data
            .iter()
            .position(|b| *b == 0)
            .filter(|n| *n <= 255)
            .and_then(|end| std::str::from_utf8(&data[..end]).ok())
        else {
            skipped.push(format!("image {}: unreadable", index + 1));
            continue;
        };
        let end = raw.len();
        let name = chat_attachment_name(raw);
        let bytes = &data[end + 1..];
        let Some(content_type) = generated_image_type(bytes)
            .filter(|_| !name.is_empty() && !bytes.is_empty() && bytes.len() <= max_bytes)
        else {
            skipped.push(format!("{raw}: not a png, jpeg, webp or gif image"));
            continue;
        };
        let size = bytes.len() as i64;
        let current_budget = match budget {
            Some(b) => b,
            None => {
                match qc::resolve_media_quota_budget(pool, workspace, user, space_id, None).await {
                    Ok(b) => b,
                    Err(err) => {
                        tracing::warn!(%run, %err, "generated image usage");
                        break;
                    }
                }
            }
        };
        if !current_budget.can_add(size) {
            skipped.push(format!("{raw}: quota"));
            quota_hit = true;
            budget = Some(current_budget);
            continue;
        }
        let key = chat_attachment_key(workspace, user);
        if let Err(err) = blobs
            .put(bucket, &key, bytes, size as u64, content_type)
            .await
        {
            tracing::warn!(%run, %err, "store generated image");
            skipped.push(format!("{raw}: couldn't be stored"));
            budget = Some(current_budget);
            continue;
        }
        let mut next_budget = current_budget;
        next_budget.record_added(size);
        budget = Some(next_budget);
        images.push(GeneratedImage {
            outbox: raw.to_owned(),
            name,
            content_type: content_type.into(),
            size,
            key,
        });
    }
    // Anything after an early stop must not linger in the run's quota.
    clear_slots_up_to(blobs, run, turn, max_slots).await;
    if !skipped.is_empty() {
        let event = json!({"state": "chat_images_skipped", "detail": skipped});
        if let Err(err) = qs::add_run_event(pool, run, "lifecycle", &event).await {
            tracing::warn!(%run, %err, "record skipped images");
        }
    }
    Collected { images, quota_hit }
}

/// Deletes the turn's staged slots without reading them: the turn failed or
/// isn't allowed to generate images.
pub(super) async fn clear_slots(blobs: &Store, run: Uuid, turn: Uuid) {
    clear_slots_up_to(blobs, run, turn, IMAGE_SLOTS).await;
}

pub(super) async fn clear_slots_up_to(blobs: &Store, run: Uuid, turn: Uuid, max_slots: usize) {
    let limit = max_slots.clamp(1, MAX_IMAGE_SLOTS);
    for index in 0..limit {
        let slot = image_slot_key(&run.to_string(), &turn.to_string(), index);
        match blobs.delete(SLOT_BUCKET, &slot).await {
            Ok(()) => {}
            Err(BlobError::NotFound) if index >= IMAGE_SLOTS => break,
            Err(BlobError::NotFound) => {}
            Err(err) => tracing::warn!(%run, %turn, %err, "remove staged image"),
        }
    }
}

/// Removes promoted images whose turn never committed a row for them.
pub(super) async fn discard(blobs: &Store, bucket: &str, images: &[GeneratedImage]) {
    for image in images {
        if let Err(err) = blobs.delete(bucket, &image.key).await {
            tracing::warn!(key = %image.key, %err, "remove unbound generated image");
        }
    }
}

/// The slot's bytes, or `None` when it is missing, unreadable or larger than
/// any slot a node may stage.
async fn read_slot(blobs: &Store, slot: &str, max_slot_bytes: u64) -> Option<Vec<u8>> {
    let mut object = match blobs.get(SLOT_BUCKET, slot).await {
        Ok(object) => object,
        Err(BlobError::NotFound) => return None,
        Err(err) => {
            tracing::warn!(%slot, %err, "read staged image");
            return None;
        }
    };
    // An empty body still counts as a slot, so the caller deletes it.
    if object.content_length > max_slot_bytes {
        return Some(Vec::new());
    }
    let mut data = Vec::with_capacity(object.content_length as usize);
    if let Err(err) = object.body.read_to_end(&mut data).await {
        tracing::warn!(%slot, %err, "read staged image");
        return Some(Vec::new());
    }
    Some(data)
}
