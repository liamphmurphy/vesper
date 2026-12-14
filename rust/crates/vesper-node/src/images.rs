//! Send generated images through the existing lease-scoped blob transport.
use vesper_proto::runner_node::{IMAGE_BYTES, IMAGE_SLOTS, PreparedTurnSpec, image_slot_key};
use crate::{NodeCasBlobClient,turn_common::TRANSCRIPT_BUCKET};

pub fn enabled(spec:&PreparedTurnSpec)->bool {
    spec.rules_files.iter().any(|f| f.path==".vesper-run/outbox/.keep")
}

pub async fn stage(
    blobs:&NodeCasBlobClient, spec:&PreparedTurnSpec, files:impl IntoIterator<Item=(String,Vec<u8>)>
)->Vec<String> {
    let mut sent=Vec::new();
    for (name,bytes) in files.into_iter().take(IMAGE_SLOTS) {
        if bytes.is_empty() || bytes.len()>IMAGE_BYTES || name.len()>255 || name.starts_with('.') || name.contains(['/', '\\','\0']) {continue}
        let key=image_slot_key(&spec.run_id,&spec.turn_id,sent.len());
        let mut payload=Vec::with_capacity(name.len()+1+bytes.len());
        payload.extend(name.as_bytes());
        payload.push(0);
        payload.extend(bytes);
        if let Err(err)=blobs.upload_bytes(TRANSCRIPT_BUCKET,&key,payload.into(),"application/octet-stream").await {
            tracing::warn!(%err,"stage generated image");
            break;
        }
        sent.push(name);
    }
    sent
}
