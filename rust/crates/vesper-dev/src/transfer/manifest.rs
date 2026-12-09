//! Archive manifest format and secrets-key fingerprinting ported from
//! `server/internal/transfer/manifest.go`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::schema::Column;

/// Archive layout version. Bump when an old importer could misread a new archive.
pub const FORMAT_VERSION: i32 = 1;

/// Archive entry that describes the rest. Written last because it carries
/// checksums computed while the others stream out.
pub const MANIFEST_NAME: &str = "manifest.json";

/// Describes a Vesper export archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: i32,
    pub exported_at: DateTime<Utc>,
    #[serde(default)]
    pub app_version: String,
    pub schema_version: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secrets_key_fingerprint: String,
    #[serde(default)]
    pub tables: Vec<TableEntry>,
    #[serde(default)]
    pub buckets: Vec<BucketEntry>,
}

/// One table's rows, stored as CSV from `COPY`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableEntry {
    pub name: String,
    pub columns: Vec<Column>,
    pub rows: i64,
    pub sha256: String,
    pub entry: String,
}

/// One blob bucket and its objects.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketEntry {
    pub name: String,
    #[serde(default)]
    pub objects: Vec<ObjectEntry>,
}

/// One stored blob object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectEntry {
    pub key: String,
    pub size: i64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_type: String,
    pub entry: String,
}

/// Identifies a `SECRETS_KEY` without revealing it: an HMAC-SHA256 keyed by the
/// key itself, truncated to 32 hex chars (16 bytes), matching Go's
/// `transfer.KeyFingerprint`. Empty for no key.
pub fn key_fingerprint(secrets_key: &str) -> String {
    let k = secrets_key.trim();
    if k.is_empty() {
        return String::new();
    }
    let mac = hmac_sha256(k.as_bytes(), b"vesper export key check v1");
    hex::encode(&mac[..16])
}

/// RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut k_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let digest = Sha256::digest(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}
