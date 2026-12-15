//! Generated images a turn left in its outbox, staged for settlement through
//! the lease-scoped blob transport the transcript uses. The control plane
//! decides whether they become chat attachments (it checks the run may
//! generate images); a node only stages what the compiled spec asked for.
use crate::{NodeCasBlobClient, turn_common::TRANSCRIPT_BUCKET};
use vesper_proto::runner_node::{IMAGE_BYTES, IMAGE_SLOTS, PreparedTurnSpec, image_slot_key};

/// The rules file `TurnCompiler` writes when the turn may generate images.
const OUTBOX_MARKER: &str = ".vesper-run/outbox/.keep";

/// Whether the compiled turn prepared an outbox for generated images.
pub fn enabled(spec: &PreparedTurnSpec) -> bool {
    spec.rules_files.iter().any(|f| f.path == OUTBOX_MARKER)
}

/// Uploads up to [`IMAGE_SLOTS`] outbox files, in order, to the turn's image
/// slots. Each object is the file's basename, a NUL, then its bytes. Names
/// that aren't plain basenames and empty or oversized files are skipped; the
/// first failed upload ends staging, so the slots stay contiguous.
pub async fn stage(
    blobs: &NodeCasBlobClient,
    spec: &PreparedTurnSpec,
    files: impl IntoIterator<Item = (String, Vec<u8>)>,
) {
    let mut slot = 0;
    for (name, bytes) in files {
        if slot >= IMAGE_SLOTS {
            break;
        }
        if bytes.is_empty()
            || bytes.len() > IMAGE_BYTES
            || name.len() > 255
            || name.starts_with('.')
            || name.contains(['/', '\\', '\0'])
        {
            continue;
        }
        let key = image_slot_key(&spec.run_id, &spec.turn_id, slot);
        let mut payload = Vec::with_capacity(name.len() + 1 + bytes.len());
        payload.extend(name.as_bytes());
        payload.push(0);
        payload.extend(bytes);
        if let Err(err) = blobs
            .upload_bytes(
                TRANSCRIPT_BUCKET,
                &key,
                payload.into(),
                "application/octet-stream",
            )
            .await
        {
            tracing::warn!(%err, "stage generated image");
            break;
        }
        slot += 1;
    }
}

/// Report the same warning from both executors without leaking host paths.
pub fn outbox_warning() -> vesper_proto::runner_node::RunnerTurnEvent {
    vesper_proto::runner_node::RunnerTurnEvent::RunEvent {
        event_type: "lifecycle".into(),
        payload: serde_json::json!({
            "state": "chat_images_failed",
            "detail": "Could not read the generated image outbox",
        }),
    }
}
