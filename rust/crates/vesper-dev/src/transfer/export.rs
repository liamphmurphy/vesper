//! Catalog-driven Postgres + blob archive exporter ported from
//! `server/internal/transfer/export.go`.

use std::io::{Cursor, Write};

use chrono::Utc;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use vesper_core::blob::{self, BlobError};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::crypto::EncryptWriter;
use super::manifest::{
    BucketEntry, FORMAT_VERSION, MANIFEST_NAME, Manifest, ObjectEntry, TableEntry, key_fingerprint,
};
use super::schema::{Table, discover, exclude_blob_reason, quote_ident};

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("transfer: {0}")]
    Message(String),
    #[error(transparent)]
    Crypto(#[from] super::crypto::CryptoError),
    #[error("transfer: db: {0}")]
    Db(#[from] sqlx::Error),
    #[error("transfer: blob: {0}")]
    Blob(#[from] BlobError),
    #[error("transfer: zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("transfer: json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("transfer: io: {0}")]
    Io(#[from] std::io::Error),
}

/// Writes an archive of the database and the object store.
pub struct Exporter {
    pub pool: PgPool,
    pub blobs: blob::Store,
    pub app_version: String,
    pub secrets_key: String,
    pub known_buckets: Vec<String>,
}

impl Exporter {
    /// Streams a plain `.zip` archive to `w`.
    pub async fn export<W: Write>(&self, w: W) -> Result<Manifest, TransferError> {
        self.export_with_password(w, "").await
    }

    /// Streams the archive to `w`, encrypting the whole zip stream with
    /// `password` when non-empty.
    pub async fn export_with_password<W: Write>(
        &self,
        mut w: W,
        password: &str,
    ) -> Result<Manifest, TransferError> {
        let mut zip_buf = Cursor::new(Vec::new());
        let mut zw = ZipWriter::new(&mut zip_buf);
        let mut m = Manifest {
            format: FORMAT_VERSION,
            exported_at: Utc::now(),
            app_version: self.app_version.clone(),
            schema_version: 0,
            secrets_key_fingerprint: key_fingerprint(&self.secrets_key),
            tables: Vec::new(),
            buckets: Vec::new(),
        };

        self.export_tables(&mut zw, &mut m).await?;
        self.export_blobs(&mut zw, &mut m).await?;

        let manifest_opts =
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file(MANIFEST_NAME, manifest_opts)?;
        let manifest_bytes = serde_json::to_vec_pretty(&m)?;
        zw.write_all(&manifest_bytes)?;
        zw.finish()?;

        let raw_zip = zip_buf.into_inner();
        if password.is_empty() {
            w.write_all(&raw_zip)?;
        } else {
            let mut ew = EncryptWriter::new(w, password)?;
            ew.write_all(&raw_zip)?;
            let _ = ew.finish()?;
        }
        Ok(m)
    }

    async fn export_tables<W: Write + std::io::Seek>(
        &self,
        zw: &mut ZipWriter<W>,
        m: &mut Manifest,
    ) -> Result<(), TransferError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;

        let schema_version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(max(version_id), 0) FROM goose_db_version WHERE is_applied",
        )
        .fetch_one(&mut *tx)
        .await?;
        m.schema_version = schema_version;

        let schema = discover(&mut tx).await?;
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        for t in &schema.tables {
            let row_count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {}",
                quote_ident(&t.name)
            )))
            .fetch_one(&mut *tx)
            .await?;

            let entry = format!("db/{}.csv", t.name);
            zw.start_file(&entry, opts)?;
            let mut sum = Sha256::new();
            {
                let mut stream = tx.copy_out_raw(&copy_out_sql(t)).await?;
                while let Some(chunk) = stream.next().await {
                    let bytes = chunk?;
                    zw.write_all(&bytes)?;
                    sum.update(&bytes);
                }
            }
            m.tables.push(TableEntry {
                name: t.name.clone(),
                columns: t.columns.clone(),
                rows: row_count,
                sha256: hex::encode(sum.finalize()),
                entry,
            });
            tracing::info!(table = %t.name, rows = row_count, "exported table");
        }

        tx.rollback().await?;
        Ok(())
    }

    async fn export_blobs<W: Write + std::io::Seek>(
        &self,
        zw: &mut ZipWriter<W>,
        m: &mut Manifest,
    ) -> Result<(), TransferError> {
        let mut buckets = self.blobs.list_buckets().await?;
        for b in &self.known_buckets {
            if !buckets.contains(b) {
                buckets.push(b.clone());
            }
        }
        buckets.sort();

        let mut n = 0usize;
        for bucket in buckets {
            let infos = match self.blobs.list(&bucket).await {
                Ok(list) => list,
                Err(BlobError::NotFound) if self.known_buckets.contains(&bucket) => {
                    tracing::info!(bucket = %bucket, "configured bucket doesn't exist yet, skipped");
                    continue;
                }
                Err(e) => return Err(e.into()),
            };

            let mut be = BucketEntry {
                name: bucket.clone(),
                objects: Vec::new(),
            };
            for info in infos {
                if exclude_blob_reason(&info.key).is_some() {
                    continue;
                }
                match self.export_object(zw, &bucket, &info.key, n).await {
                    Ok(oe) => {
                        n += 1;
                        be.objects.push(oe);
                    }
                    Err(TransferError::Blob(BlobError::NotFound)) => {
                        tracing::warn!(bucket = %bucket, key = %info.key, "object deleted during export, skipped");
                    }
                    Err(e) => return Err(e),
                }
            }
            tracing::info!(bucket = %bucket, objects = be.objects.len(), "exported bucket");
            m.buckets.push(be);
        }
        Ok(())
    }

    async fn export_object<W: Write + std::io::Seek>(
        &self,
        zw: &mut ZipWriter<W>,
        bucket: &str,
        key: &str,
        n: usize,
    ) -> Result<ObjectEntry, TransferError> {
        let mut obj = self.blobs.get(bucket, key).await?;
        let mut data = Vec::new();
        obj.body.read_to_end(&mut data).await?;

        let entry = format!("blobs/{n:07}");
        let method = if compressible(&obj.content_type) {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        let opts = SimpleFileOptions::default().compression_method(method);
        zw.start_file(&entry, opts)?;
        zw.write_all(&data)?;
        let sha256 = hex::encode(Sha256::digest(&data));

        Ok(ObjectEntry {
            key: key.to_string(),
            size: data.len() as i64,
            sha256,
            content_type: obj.content_type,
            entry,
        })
    }
}

pub(crate) fn copy_out_sql(t: &Table) -> String {
    format!(
        "COPY (SELECT {} FROM {}) TO STDOUT WITH (FORMAT csv)",
        column_list(t),
        quote_ident(&t.name)
    )
}

pub(crate) fn copy_in_sql(t: &Table) -> String {
    format!(
        "COPY {} ({}) FROM STDIN WITH (FORMAT csv)",
        quote_ident(&t.name),
        column_list(t)
    )
}

fn column_list(t: &Table) -> String {
    t.columns
        .iter()
        .map(|c| quote_ident(&c.name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn compressible(content_type: &str) -> bool {
    content_type.is_empty()
        || content_type.starts_with("text/")
        || content_type.contains("json")
        || content_type.contains("xml")
        || content_type.contains("yaml")
        || content_type.contains("svg")
}
