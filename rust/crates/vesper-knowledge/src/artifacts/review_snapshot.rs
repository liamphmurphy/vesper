//! Port of `server/internal/artifacts/review_snapshot.go`.
//!
//! A review snapshot is the PNG a person saw when they reviewed a mockup
//! version. Runs get it beside the SVG, so an agent builds from exactly the
//! picture that was approved rather than its own reading of the source.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::service::Service;

/// Large enough for a 2x render of a big screen, small enough for a JSON body.
pub const MAX_REVIEW_SNAPSHOT_BYTES: usize = 12 << 20;
const MAX_REVIEW_SNAPSHOT_SIDE: u32 = 8192;

/// A decoded, checked snapshot ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub png: Vec<u8>,
    pub renderer: String,
    pub source_sha256: String,
}

/// Checks a snapshot sent with a review: a PNG of sane size, a renderer name
/// and the hash of the SVG it was drawn from.
pub fn decode_review_snapshot(
    png_base64: &str,
    renderer: &str,
    source_sha256: &str,
) -> Result<ReviewSnapshot, AppError> {
    let renderer = renderer.trim();
    if renderer.is_empty() || renderer.len() > 64 {
        return Err(AppError::invalid(
            "snapshot.renderer",
            "must name the renderer in 1 to 64 characters",
        ));
    }
    let sum = source_sha256.trim().to_lowercase();
    if !hex::decode(&sum).is_ok_and(|b| b.len() == 32) {
        return Err(AppError::invalid(
            "snapshot.source_sha256",
            "must be the hex SHA-256 of the version's SVG",
        ));
    }
    let too_big = || {
        AppError::invalid(
            "snapshot.png_base64",
            format!("is limited to {} MB", MAX_REVIEW_SNAPSHOT_BYTES >> 20),
        )
    };
    if png_base64.len() / 4 * 3 > MAX_REVIEW_SNAPSHOT_BYTES + 3 {
        return Err(too_big());
    }
    // Go's decoder skips line breaks.
    let compact: String = png_base64
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect();
    let data = STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| AppError::invalid("snapshot.png_base64", "isn't base64"))?;
    if data.len() > MAX_REVIEW_SNAPSHOT_BYTES {
        return Err(too_big());
    }
    let not_png = || AppError::invalid("snapshot.png_base64", "isn't a PNG image");
    let (w, h) =
        image::ImageReader::with_format(std::io::Cursor::new(&data), image::ImageFormat::Png)
            .into_dimensions()
            .map_err(|_| not_png())?;
    if w < 1 || h < 1 || w > MAX_REVIEW_SNAPSHOT_SIDE || h > MAX_REVIEW_SNAPSHOT_SIDE {
        return Err(AppError::invalid(
            "snapshot.png_base64",
            format!("must be 1 to {MAX_REVIEW_SNAPSHOT_SIDE} pixels on each side"),
        ));
    }
    Ok(ReviewSnapshot {
        png: data,
        renderer: renderer.to_owned(),
        source_sha256: sum,
    })
}

/// The hex SHA-256 a snapshot names its source by.
pub fn source_sha256(body: &str) -> String {
    hex::encode(Sha256::digest(body.as_bytes()))
}

/// A stored snapshot's key and the cleanup that deletes it again.
pub struct PutSnapshot {
    pub key: String,
    cleanup: Option<(std::sync::Arc<vesper_core::blob::Store>, String)>,
}

impl PutSnapshot {
    /// Deletes the stored blob; call it if the transaction recording the key fails.
    pub async fn cleanup(self) {
        if let Some((store, bucket)) = self.cleanup {
            let _ = store.delete(&bucket, &self.key).await;
        }
    }
}

impl Service {
    /// Stores a snapshot's PNG under a new key. The caller records the key in
    /// the same transaction as the review, and calls
    /// [`PutSnapshot::cleanup`] if that transaction fails.
    pub async fn put_review_snapshot(
        &self,
        ws: Uuid,
        version_id: Uuid,
        snap: &ReviewSnapshot,
    ) -> Result<PutSnapshot, AppError> {
        let Some(blobs) = &self.blobs else {
            return Err(AppError::internal("artifacts: no blob store configured"));
        };
        let key = format!("{ws}/review-snapshots/{version_id}-{}.png", Uuid::new_v4());
        blobs
            .put(
                &self.bucket,
                &key,
                std::io::Cursor::new(snap.png.clone()),
                snap.png.len() as u64,
                "image/png",
            )
            .await
            .map_err(AppError::internal)?;
        Ok(PutSnapshot {
            key,
            cleanup: Some((blobs.clone(), self.bucket.clone())),
        })
    }

    /// Removes a replaced snapshot. It runs after the review commits, so a
    /// failure leaves only an unreferenced blob behind.
    pub async fn delete_review_snapshot(&self, key: &str) {
        let Some(blobs) = &self.blobs else { return };
        if key.is_empty() {
            return;
        }
        let _ = blobs.delete(&self.bucket, key).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid 1x1 PNG.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn invalid_field<T>(r: Result<T, AppError>) -> Option<String> {
        match r {
            Err(AppError::Invalid { field, .. }) => Some(field),
            _ => None,
        }
    }

    #[test]
    fn decodes_and_validates() {
        let sum = source_sha256("<svg/>");
        assert_eq!(sum.len(), 64);
        let b64 = STANDARD.encode(PNG_1X1);
        let snap = decode_review_snapshot(&b64, " Resvg ", &sum.to_uppercase()).expect("valid");
        assert_eq!(
            (snap.renderer.as_str(), snap.source_sha256.as_str()),
            ("Resvg", sum.as_str())
        );
        assert_eq!(snap.png, PNG_1X1);
        let wrapped = format!("{}\n{}", &b64[..10], &b64[10..]);
        assert!(
            decode_review_snapshot(&wrapped, "r", &sum).is_ok(),
            "line breaks are skipped"
        );

        for (what, r, field) in [
            (
                "renderer",
                decode_review_snapshot(&b64, " ", &sum),
                "snapshot.renderer",
            ),
            (
                "sha",
                decode_review_snapshot(&b64, "r", "abc"),
                "snapshot.source_sha256",
            ),
            (
                "base64",
                decode_review_snapshot("!!!", "r", &sum),
                "snapshot.png_base64",
            ),
            (
                "not png",
                decode_review_snapshot(&STANDARD.encode(b"hello"), "r", &sum),
                "snapshot.png_base64",
            ),
        ] {
            assert_eq!(invalid_field(r).as_deref(), Some(field), "{what}");
        }
    }
}
