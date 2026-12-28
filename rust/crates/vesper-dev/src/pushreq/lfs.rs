//! GitHub LFS Batch API upload on push approval / auto-ship and staged blob
//! cleanup for Vesper's `lfs-staging` bucket.
//!
//! Security & quota invariant:
//! - During push staging, new Git LFS blobs are verified (SHA-256) and stored
//!   only in Vesper's local `lfs-staging` blob bucket.
//! - Blobs are uploaded to GitHub's LFS Batch API ONLY when the person approves
//!   the push request (or `auto_ship` runs for an auto-push repository), right
//!   before the branch ref is promoted.
//! - Rejected, superseded, expired, or shipped push requests delete their
//!   staged blobs from `lfs-staging`.

use std::collections::{BTreeMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncReadExt as _;
use vesper_core::blob::{BlobError, Store as BlobStore};
use vesper_core::config::BLOB_LFS_STAGING_BUCKET;
use vesper_core::lfs::{MAX_LFS_OBJECT_BYTES, StagedLfsObject, is_valid_lfs_oid};

use super::github::{DEFAULT_BASE_URL, GitHub, PushReqError, parse_repo};

const LFS_MEDIA_TYPE: &str = "application/vnd.git-lfs+json";

#[derive(Debug, Serialize)]
struct BatchUploadReq<'a> {
    operation: &'static str,
    transfers: [&'static str; 1],
    objects: Vec<BatchObjectSpec<'a>>,
}

#[derive(Debug, Serialize)]
struct BatchObjectSpec<'a> {
    oid: &'a str,
    size: u64,
}

#[derive(Debug, Deserialize)]
struct BatchUploadResp {
    #[serde(default)]
    objects: Vec<BatchRespObject>,
}

#[derive(Debug, Deserialize)]
struct BatchRespObject {
    #[serde(default)]
    oid: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    actions: Option<BatchRespActions>,
    #[serde(default)]
    error: Option<BatchRespError>,
}

#[derive(Debug, Deserialize)]
struct BatchRespActions {
    #[serde(default)]
    upload: Option<BatchRespAction>,
    #[serde(default)]
    verify: Option<BatchRespAction>,
}

#[derive(Debug, Deserialize)]
struct BatchRespAction {
    #[serde(default)]
    href: String,
    #[serde(default)]
    header: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct BatchRespError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

/// Resolves the Git LFS host base URL (`https://github.com` in production, or
/// `GITHUB_LFS_BASE_URL` / a custom mock `gh.base_url` in tests).
fn resolve_lfs_base_url(gh: &GitHub) -> String {
    if let Ok(url) = std::env::var("GITHUB_LFS_BASE_URL")
        && !url.trim().is_empty()
    {
        return url.trim().trim_end_matches('/').to_owned();
    }
    let api_base = gh.base_url.trim().trim_end_matches('/');
    if !api_base.is_empty() && api_base != DEFAULT_BASE_URL {
        return api_base.to_owned();
    }
    "https://github.com".to_owned()
}

/// Uploads staged Git LFS blobs from Vesper's `lfs-staging` bucket to GitHub's
/// LFS Batch API (`operation: "upload"`), skipping objects GitHub already has
/// and calling any returned `verify` action. Returns how many objects were
/// uploaded.
pub async fn upload_staged_lfs_objects(
    gh: &GitHub,
    blobs: &BlobStore,
    repo_url: &str,
    lfs_objects: &[StagedLfsObject],
) -> Result<usize, PushReqError> {
    if lfs_objects.is_empty() {
        return Ok(0);
    }
    let Some((owner, name)) = parse_repo(repo_url) else {
        return Err(PushReqError::Refusal(
            "Vesper only pushes Git LFS objects to github.com repositories.".to_owned(),
        ));
    };

    // Deduplicate by OID while preserving blob keys and validating integrity.
    let mut seen = HashSet::new();
    let mut unique: Vec<&StagedLfsObject> = Vec::new();
    for obj in lfs_objects {
        if !is_valid_lfs_oid(&obj.oid) {
            return Err(PushReqError::Refusal(format!(
                "Invalid staged Git LFS object id {:?}.",
                obj.oid
            )));
        }
        if obj.size > MAX_LFS_OBJECT_BYTES {
            return Err(PushReqError::Refusal(format!(
                "Staged Git LFS object {} exceeds the {} MiB per-object limit.",
                obj.oid,
                MAX_LFS_OBJECT_BYTES >> 20
            )));
        }
        if seen.insert(obj.oid.as_str()) {
            unique.push(obj);
        }
    }
    if unique.is_empty() {
        return Ok(0);
    }

    let lfs_base = resolve_lfs_base_url(gh);
    let batch_url = format!("{lfs_base}/{owner}/{name}.git/info/lfs/objects/batch");
    let auth = format!(
        "Basic {}",
        STANDARD.encode(format!("x-access-token:{}", gh.token))
    );
    let req_body = BatchUploadReq {
        operation: "upload",
        transfers: ["basic"],
        objects: unique
            .iter()
            .map(|o| BatchObjectSpec {
                oid: &o.oid,
                size: o.size,
            })
            .collect(),
    };

    let resp = gh
        .client
        .post(&batch_url)
        .header("Accept", LFS_MEDIA_TYPE)
        .header("Content-Type", LFS_MEDIA_TYPE)
        .header("Authorization", &auth)
        .header("User-Agent", "vesper")
        .json(&req_body)
        .send()
        .await?;
    let status = resp.status().as_u16();
    let raw = resp.bytes().await?;
    if status == 401 || status == 403 {
        return Err(PushReqError::Api {
            status,
            message: format!("GitHub LFS batch API rejected token ({status})"),
        });
    }
    if status == 404 {
        return Err(PushReqError::NotFound);
    }
    if status >= 300 {
        return Err(PushReqError::Api {
            status,
            message: String::from_utf8_lossy(&raw).trim().to_owned(),
        });
    }

    let batch: BatchUploadResp = serde_json::from_slice(&raw)?;
    let by_oid: BTreeMap<&str, &StagedLfsObject> =
        unique.iter().map(|o| (o.oid.as_str(), *o)).collect();
    let mut uploaded = 0usize;

    for item in batch.objects {
        if let Some(err) = item.error {
            let msg = if err.message.is_empty() {
                format!("error {}", err.code)
            } else {
                err.message
            };
            return Err(PushReqError::Refusal(format!(
                "GitHub LFS rejected object {}: {msg}",
                item.oid
            )));
        }
        let Some(staged) = by_oid.get(item.oid.as_str()).copied() else {
            continue;
        };
        let Some(actions) = item.actions else {
            // Absent `actions` means GitHub already holds this OID.
            continue;
        };
        if let Some(upload) = actions.upload
            && !upload.href.is_empty()
        {
            let mut blob_obj = blobs
                .get(BLOB_LFS_STAGING_BUCKET, &staged.blob_key)
                .await
                .map_err(|e| match e {
                    BlobError::NotFound => PushReqError::Refusal(format!(
                        "Staged Git LFS object {} is no longer in Vesper's staging store; request the push again.",
                        staged.oid
                    )),
                    other => PushReqError::Refusal(format!(
                        "Failed to read staged Git LFS object {}: {other}",
                        staged.oid
                    )),
                })?;
            let mut bytes = Vec::with_capacity(
                usize::try_from(staged.size.min(64 << 20)).unwrap_or(0),
            );
            blob_obj.body.read_to_end(&mut bytes).await.map_err(|e| {
                PushReqError::Refusal(format!(
                    "Failed to read staged Git LFS object {}: {e}",
                    staged.oid
                ))
            })?;
            let actual_oid = hex::encode(Sha256::digest(&bytes));
            if actual_oid != staged.oid || bytes.len() as u64 != staged.size {
                return Err(PushReqError::Refusal(format!(
                    "Staged Git LFS object {} failed host SHA-256 verification before upload.",
                    staged.oid
                )));
            }

            let mut put_req = gh
                .client
                .put(&upload.href)
                .header("Content-Length", bytes.len().to_string())
                .header("User-Agent", "vesper");
            for (k, v) in &upload.header {
                put_req = put_req.header(k.as_str(), v.as_str());
            }
            let put_resp = put_req.body(bytes).send().await?;
            let put_status = put_resp.status().as_u16();
            if put_status >= 300 {
                let err_body = put_resp.text().await.unwrap_or_default();
                return Err(PushReqError::Api {
                    status: put_status,
                    message: format!(
                        "GitHub LFS upload failed for {}: {}",
                        staged.oid,
                        err_body.trim()
                    ),
                });
            }
            uploaded += 1;

            if let Some(verify) = actions.verify
                && !verify.href.is_empty()
            {
                let mut ver_req = gh
                    .client
                    .post(&verify.href)
                    .header("Accept", LFS_MEDIA_TYPE)
                    .header("Content-Type", LFS_MEDIA_TYPE)
                    .header("User-Agent", "vesper");
                for (k, v) in &verify.header {
                    ver_req = ver_req.header(k.as_str(), v.as_str());
                }
                let ver_resp = ver_req
                    .json(&BatchObjectSpec {
                        oid: &staged.oid,
                        size: item.size.max(staged.size),
                    })
                    .send()
                    .await?;
                let ver_status = ver_resp.status().as_u16();
                if ver_status >= 300 {
                    let err_body = ver_resp.text().await.unwrap_or_default();
                    return Err(PushReqError::Api {
                        status: ver_status,
                        message: format!(
                            "GitHub LFS verify failed for {}: {}",
                            staged.oid,
                            err_body.trim()
                        ),
                    });
                }
            }
        }
    }

    Ok(uploaded)
}

/// Deletes every staged LFS blob referenced by `lfs_objects` from Vesper's
/// `lfs-staging` bucket (best effort).
pub async fn cleanup_staged_lfs_objects(blobs: &BlobStore, lfs_objects: &[StagedLfsObject]) {
    let mut seen = HashSet::new();
    for obj in lfs_objects {
        if obj.blob_key.trim().is_empty() || !seen.insert(obj.blob_key.as_str()) {
            continue;
        }
        if let Err(err) = blobs.delete(BLOB_LFS_STAGING_BUCKET, &obj.blob_key).await {
            tracing::warn!(
                blob_key = %obj.blob_key,
                oid = %obj.oid,
                %err,
                "failed to clean up staged LFS blob"
            );
        }
    }
}
