//! Promote lease-scoped uploads only after the control plane verifies the
//! frozen run's permission, owner, image type and remaining storage.
use sqlx::PgPool;
use uuid::Uuid;
use tokio::io::AsyncReadExt;
use vesper_core::blob::Store;
use vesper_proto::runner_node::{image_slot_key,IMAGE_BYTES,IMAGE_SLOTS};
use super::chat::GeneratedImage;
use crate::runs::attachments::{MAX_GENERATED_IMAGE_STORAGE_BYTES,chat_attachment_key,chat_attachment_name,generated_image_type};
use crate::store::chat as qc;

pub(super) async fn collect(
    pool:&PgPool, blobs:&Store, bucket:&str, run:Uuid, turn:Uuid, workspace:Uuid,user:Uuid,
)->Vec<GeneratedImage>{
    let mut images=vec![];
    let mut used=None;
    for index in 0..IMAGE_SLOTS {
        let slot=image_slot_key(&run.to_string(),&turn.to_string(),index);
        let Ok(mut object)=blobs.get("run-logs",&slot).await else {break};
        let mut data=vec![];
        let ok=object.content_length<=(IMAGE_BYTES+256) as u64 && object.body.read_to_end(&mut data).await.is_ok();
        let _=blobs.delete("run-logs",&slot).await;
        if !ok {continue}
        let Some(end)=data.iter().position(|b|*b==0).filter(|n| *n<=255) else {continue};
        let Ok(raw)=std::str::from_utf8(&data[..end]) else {continue};
        let name=chat_attachment_name(raw);
        let bytes=&data[end+1..];
        let Some(ct)=generated_image_type(bytes).filter(|_| !name.is_empty() && bytes.len()<=IMAGE_BYTES) else {continue};
        let size=bytes.len() as i64;
        let current=match used {
            Some(n)=>n,
            None=>match qc::chat_generated_image_bytes(pool,workspace,user).await {
                Ok(n)=>n.unwrap_or_default(),
                Err(err)=>{tracing::warn!(%err,"generated image quota");continue}
            },
        };
        if current.saturating_add(size)>MAX_GENERATED_IMAGE_STORAGE_BYTES {continue}
        let key=chat_attachment_key(workspace,user);
        if let Err(err)=blobs.put(bucket,&key,bytes,size as u64,ct).await {
            tracing::warn!(%err,"store generated image");
            continue
        }
        used=Some(current+size);
        images.push(GeneratedImage{outbox:raw.to_owned(),name,content_type:ct.into(),size,key});
    }
    images
}

pub(super) async fn discard(blobs:&Store,bucket:&str,images:&[GeneratedImage]){
    for image in images {
        if let Err(err)=blobs.delete(bucket,&image.key).await {
            tracing::warn!(%err,"remove unbound image");
        }
    }
}
