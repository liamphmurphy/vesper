//! Catalog-driven Postgres + blob archive importer.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use vesper_core::blob;
use vesper_db::migrate;
use zip::ZipArchive;

/// Fixed streaming buffer size for disk-backed table CSV and blob imports so
/// `import_dir_with_handover` uses O(1) RAM regardless of database or blob size.
const STREAM_BUF_BYTES: usize = 64 * 1024;

enum ArchiveSource<'a> {
    Memory(&'a HashMap<String, Vec<u8>>),
    Dir(PathBuf),
}

impl ArchiveSource<'_> {
    fn has_entry(&self, entry: &str) -> Result<bool, TransferError> {
        match self {
            Self::Memory(files) => Ok(files.contains_key(entry)),
            Self::Dir(root) => Ok(safe_dir_entry_path(root, entry)?.is_file()),
        }
    }
}

use super::crypto::{
    decrypt_archive_to_temp, decrypt_stream, has_encrypted_magic, is_encrypted_file,
};
use super::export::{TransferError, copy_in_sql};
use super::handover::{self, Handover};
use super::manifest::{
    FORMAT_VERSION, MANIFEST_NAME, Manifest, ObjectEntry, TableEntry, key_fingerprint,
};
use super::schema::{Column, Table, discover, exclude_blob_reason, exclude_reason, quote_ident};

/// Loads an archive into another Vesper instance.
pub struct Importer {
    pub pool: PgPool,
    pub blobs: blob::Store,
    pub secrets_key: String,
    pub replace: bool,
    pub drop_secrets: bool,
}

impl Importer {
    /// Imports a plain or password-encrypted archive from raw bytes.
    pub async fn import_bytes(&self, data: &[u8], password: &str) -> Result<(), TransferError> {
        let zip_bytes = if has_encrypted_magic(data) {
            let mut plain = Vec::new();
            let mut cursor = Cursor::new(data);
            decrypt_stream(&mut cursor, &mut plain, password)?;
            plain
        } else {
            data.to_vec()
        };
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes))?;
        let entries = read_zip_entries(&mut archive)?;
        self.import_from_entries(&entries, None).await
    }

    /// Imports an already-opened [`ZipArchive`].
    pub async fn import_zip<R: Read + Seek>(
        &self,
        archive: &mut ZipArchive<R>,
    ) -> Result<(), TransferError> {
        let entries = read_zip_entries(archive)?;
        self.import_from_entries(&entries, None).await
    }

    /// Imports an unpacked Vesper export directory containing `manifest.json`,
    /// `db/`, and `blobs/`.
    pub async fn import_dir(&self, dir: &Path) -> Result<(), TransferError> {
        self.import_dir_with_handover(dir, None).await
    }

    pub async fn import_dir_with_handover(
        &self,
        dir: &Path,
        handover: Option<&Handover>,
    ) -> Result<(), TransferError> {
        let resolved = resolve_export_dir(dir)?;
        let manifest_path = resolved.join(MANIFEST_NAME);
        if !manifest_path.is_file() {
            return Err(TransferError::Message(
                "not a Vesper export (no manifest.json)".into(),
            ));
        }
        let manifest_bytes = fs::read(&manifest_path)?;
        let m = parse_manifest_bytes(&manifest_bytes)?;
        // Stream table CSVs and blobs directly from disk one file at a time
        // instead of loading the whole export into memory.
        self.import_from_source(&m, &ArchiveSource::Dir(resolved), handover)
            .await
    }

    async fn import_from_entries(
        &self,
        files: &HashMap<String, Vec<u8>>,
        handover: Option<&Handover>,
    ) -> Result<(), TransferError> {
        let m = read_manifest(files)?;
        self.import_from_source(&m, &ArchiveSource::Memory(files), handover)
            .await
    }

    async fn import_from_source(
        &self,
        m: &Manifest,
        source: &ArchiveSource<'_>,
        handover: Option<&Handover>,
    ) -> Result<(), TransferError> {
        self.preflight(m, source, handover).await?;
        self.import_blobs(m, source).await?;
        self.import_tables(m, source, handover).await?;

        // Bring target schema up to latest after loading rows at the archive's schema version.
        let latest = migrate::latest_version();
        let cur = migrate::version(&self.pool)
            .await
            .map_err(|e| TransferError::Message(format!("read schema version: {e}")))?;
        if cur < latest {
            migrate::migrate_to(&self.pool, latest).await.map_err(|e| {
                TransferError::Message(format!("rows loaded, but upgrading the schema failed: {e}"))
            })?;
        }
        Ok(())
    }

    async fn preflight(
        &self,
        m: &Manifest,
        source: &ArchiveSource<'_>,
        handover: Option<&Handover>,
    ) -> Result<(), TransferError> {
        if let Some(key) = handover {
            if self.drop_secrets
                || !key.matches(&m.secrets_key_fingerprint)
                || self.secrets_key.trim().is_empty()
            {
                return Err(TransferError::Message(
                    "invalid key handover for this archive".into(),
                ));
            }
        } else if !self.drop_secrets
            && !m.secrets_key_fingerprint.is_empty()
            && key_fingerprint(&self.secrets_key) != m.secrets_key_fingerprint
        {
            return Err(TransferError::Message(
                "this export holds secrets sealed with a different SECRETS_KEY; \
                 set SECRETS_KEY to the source instance's value, or the secrets can't be read"
                    .into(),
            ));
        }
        let latest = migrate::latest_version();
        if m.schema_version > latest {
            return Err(TransferError::Message(format!(
                "the export is from a newer Vesper (schema {}, this build knows {}); upgrade this instance first",
                m.schema_version, latest
            )));
        }
        let cur = migrate::version(&self.pool)
            .await
            .map_err(|e| TransferError::Message(format!("read schema version: {e}")))?;
        if cur > m.schema_version {
            return Err(TransferError::Message(format!(
                "the target's schema ({cur}) is newer than the export's ({}); \
                 import into an empty database that hasn't been migrated, or re-export from an up-to-date source",
                m.schema_version
            )));
        }
        if cur < m.schema_version {
            tracing::info!(
                from = cur,
                to = m.schema_version,
                "migrating target to the export's schema"
            );
            migrate::migrate_to(&self.pool, m.schema_version)
                .await
                .map_err(|e| TransferError::Message(format!("migrate target: {e}")))?;
        }
        for t in &m.tables {
            if !source.has_entry(&t.entry)? {
                return Err(TransferError::Message(format!(
                    "archive is missing {}",
                    t.entry
                )));
            }
        }
        for b in &m.buckets {
            for o in &b.objects {
                if !source.has_entry(&o.entry)? {
                    return Err(TransferError::Message(format!(
                        "archive is missing {} ({}/{})",
                        o.entry, b.name, o.key
                    )));
                }
            }
        }
        self.check_target(m).await
    }

    async fn check_target(&self, m: &Manifest) -> Result<(), TransferError> {
        let mut tx = self.pool.begin().await?;
        let schema = discover(&mut tx).await?;
        let have: HashMap<&str, &Table> =
            schema.tables.iter().map(|t| (t.name.as_str(), t)).collect();

        let mut with_rows = Vec::new();
        for te in &m.tables {
            if exclude_reason(&te.name).is_some() {
                continue;
            }
            let Some(t) = have.get(te.name.as_str()) else {
                return Err(TransferError::Message(format!(
                    "the target has no table {:?}",
                    te.name
                )));
            };
            if !same_columns(&t.columns, &te.columns) {
                return Err(TransferError::Message(format!(
                    "table {:?} has different columns on the target than in the export",
                    te.name
                )));
            }
            let has: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM {})",
                quote_ident(&te.name)
            )))
            .fetch_one(&mut *tx)
            .await?;
            if has {
                with_rows.push(te.name.clone());
            }
        }
        tx.rollback().await?;

        if !with_rows.is_empty() && !self.replace {
            if with_rows.len() > 5 {
                with_rows.truncate(5);
                with_rows.push("...".into());
            }
            return Err(TransferError::Message(format!(
                "the target already has data ({}); import into a fresh instance, or pass --replace to discard it",
                with_rows.join(", ")
            )));
        }
        Ok(())
    }

    async fn import_blobs(
        &self,
        m: &Manifest,
        source: &ArchiveSource<'_>,
    ) -> Result<(), TransferError> {
        for b in &m.buckets {
            self.blobs.ensure_bucket(&b.name).await?;
            for o in &b.objects {
                if exclude_blob_reason(&o.key).is_some() {
                    tracing::info!(bucket = %b.name, key = %o.key, "skipping excluded object from archive");
                    continue;
                }
                match source {
                    ArchiveSource::Memory(files) => {
                        let Some(data) = files.get(&o.entry) else {
                            return Err(TransferError::Message(format!(
                                "archive is missing {}",
                                o.entry
                            )));
                        };
                        self.import_object(&b.name, o, data).await?;
                    }
                    ArchiveSource::Dir(root) => {
                        let path = safe_dir_entry_path(root, &o.entry)?;
                        if !path.is_file() {
                            return Err(TransferError::Message(format!(
                                "archive is missing {}",
                                o.entry
                            )));
                        }
                        let label = format!("{}/{}", b.name, o.key);
                        let file =
                            open_verified_file(&path, &o.sha256, Some(o.size), &label).await?;
                        self.blobs
                            .put(&b.name, &o.key, file, o.size as u64, &o.content_type)
                            .await?;
                    }
                }
            }
            tracing::info!(bucket = %b.name, objects = b.objects.len(), "imported bucket");
        }
        Ok(())
    }

    async fn import_object(
        &self,
        bucket: &str,
        o: &ObjectEntry,
        data: &[u8],
    ) -> Result<(), TransferError> {
        if data.len() as i64 != o.size {
            return Err(TransferError::Message(format!(
                "{bucket}/{} is {} bytes in the archive, the manifest says {}",
                o.key,
                data.len(),
                o.size
            )));
        }
        let got = hex::encode(Sha256::digest(data));
        if got != o.sha256 {
            return Err(TransferError::Message(format!(
                "{bucket}/{} is corrupt in the archive (checksum mismatch)",
                o.key
            )));
        }
        let cursor = Cursor::new(data);
        self.blobs
            .put(bucket, &o.key, cursor, o.size as u64, &o.content_type)
            .await?;
        Ok(())
    }

    async fn import_tables(
        &self,
        m: &Manifest,
        source: &ArchiveSource<'_>,
        handover: Option<&Handover>,
    ) -> Result<(), TransferError> {
        let mut tx = self.pool.begin().await?;
        let schema = discover(&mut tx).await?;
        let by_name: HashMap<&str, &TableEntry> =
            m.tables.iter().map(|te| (te.name.as_str(), te)).collect();

        let load: Vec<&Table> = schema
            .tables
            .iter()
            .filter(|t| by_name.contains_key(t.name.as_str()))
            .collect();

        if self.replace && !load.is_empty() {
            let names: Vec<String> = load.iter().map(|t| quote_ident(&t.name)).collect();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "TRUNCATE {} CASCADE",
                names.join(", ")
            )))
            .execute(&mut *tx)
            .await?;
        }

        for t in &load {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {} DISABLE TRIGGER USER",
                quote_ident(&t.name)
            )))
            .execute(&mut *tx)
            .await?;
        }

        for d in &schema.deferred {
            if !by_name.contains_key(d.table.as_str()) {
                continue;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {} ALTER CONSTRAINT {} DEFERRABLE INITIALLY DEFERRED",
                quote_ident(&d.table),
                quote_ident(&d.constraint)
            )))
            .execute(&mut *tx)
            .await?;
        }

        for t in &load {
            let Some(&te) = by_name.get(t.name.as_str()) else {
                continue;
            };
            let loaded = match source {
                ArchiveSource::Memory(files) => {
                    let Some(csv_bytes) = files.get(&te.entry) else {
                        return Err(TransferError::Message(format!(
                            "archive is missing {}",
                            te.entry
                        )));
                    };
                    let got = hex::encode(Sha256::digest(csv_bytes));
                    if got != te.sha256 {
                        return Err(TransferError::Message(format!(
                            "{} is corrupt in the archive (checksum mismatch)",
                            t.name
                        )));
                    }
                    let mut copy_in = tx.copy_in_raw(&copy_in_sql(t)).await?;
                    copy_in.send(csv_bytes.as_slice()).await?;
                    copy_in.finish().await? as i64
                }
                ArchiveSource::Dir(root) => {
                    let path = safe_dir_entry_path(root, &te.entry)?;
                    if !path.is_file() {
                        return Err(TransferError::Message(format!(
                            "archive is missing {}",
                            te.entry
                        )));
                    }
                    let mut file = open_verified_file(&path, &te.sha256, None, &t.name).await?;
                    let mut copy_in = tx.copy_in_raw(&copy_in_sql(t)).await?;
                    let mut buf = vec![0u8; STREAM_BUF_BYTES];
                    loop {
                        let n = file.read(&mut buf).await?;
                        if n == 0 {
                            break;
                        }
                        copy_in.send(&buf[..n]).await?;
                    }
                    copy_in.finish().await? as i64
                }
            };
            if loaded != te.rows {
                return Err(TransferError::Message(format!(
                    "{} loaded {loaded} rows, the export has {}",
                    t.name, te.rows
                )));
            }
            tracing::info!(table = %t.name, rows = te.rows, "imported table");
        }

        if let Some(source) = handover {
            let target = vesper_core::secrets::SecretBox::new(&self.secrets_key)
                .ok()
                .flatten()
                .ok_or_else(|| TransferError::Message("invalid target SECRETS_KEY".into()))?;
            handover::transform(&mut tx, &load, Some((source, &target))).await?;
        } else if self.drop_secrets {
            handover::transform(&mut tx, &load, None).await?;
        }

        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await?;

        for d in &schema.deferred {
            if !by_name.contains_key(d.table.as_str()) {
                continue;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {} ALTER CONSTRAINT {} NOT DEFERRABLE",
                quote_ident(&d.table),
                quote_ident(&d.constraint)
            )))
            .execute(&mut *tx)
            .await?;
        }

        for t in &load {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {} ENABLE TRIGGER USER",
                quote_ident(&t.name)
            )))
            .execute(&mut *tx)
            .await?;
        }

        for s in &schema.sequences {
            if !by_name.contains_key(s.table.as_str()) {
                continue;
            }
            let q = format!(
                "SELECT setval($1::regclass, COALESCE(max({col}), 1), max({col}) IS NOT NULL) FROM {tbl}",
                col = quote_ident(&s.column),
                tbl = quote_ident(&s.table)
            );
            sqlx::query(sqlx::AssertSqlSafe(q.as_str()))
                .bind(&s.name)
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }
}

/// Reads `manifest.json` from a plain `.zip`, password-encrypted `.vesper.enc`,
/// or unpacked export folder.
pub fn inspect_archive_path(archive_path: &Path) -> Result<Manifest, TransferError> {
    inspect_archive_path_with_password(archive_path, "")
}

pub fn inspect_archive_path_with_password(
    archive_path: &Path,
    password: &str,
) -> Result<Manifest, TransferError> {
    let meta = fs::metadata(archive_path)?;
    if meta.is_dir() {
        let resolved = resolve_export_dir(archive_path)?;
        let bytes = fs::read(resolved.join(MANIFEST_NAME))?;
        return parse_manifest_bytes(&bytes);
    }
    let encrypted = is_encrypted_file(archive_path)?;
    let (actual_path, cleanup_path) = if encrypted {
        let tmp = decrypt_archive_to_temp(archive_path, password)?;
        (tmp.clone(), Some(tmp))
    } else {
        (archive_path.to_path_buf(), None)
    };
    let result = (|| -> Result<Manifest, TransferError> {
        let f = File::open(&actual_path)?;
        let mut zr = ZipArchive::new(f)?;
        let entries = read_zip_entries(&mut zr)?;
        read_manifest(&entries)
    })();
    if let Some(tmp) = cleanup_path {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn is_ignored_archive_path(name: &str) -> bool {
    if name.is_empty() || name == "." {
        return true;
    }
    if name.split('/').any(|seg| seg == "__MACOSX") {
        return true;
    }
    let base = name.rsplit('/').next().unwrap_or(name);
    base == ".DS_Store" || base.starts_with("._")
}

fn read_zip_entries<R: Read + Seek>(
    zr: &mut ZipArchive<R>,
) -> Result<HashMap<String, Vec<u8>>, TransferError> {
    let mut raw: HashMap<String, Vec<u8>> = HashMap::with_capacity(zr.len());
    let mut manifest_candidates = Vec::new();
    for i in 0..zr.len() {
        let mut f = zr.by_index(i)?;
        if f.is_dir() {
            continue;
        }
        let norm = f.name()?.replace('\\', "/");
        let norm = norm.strip_prefix("./").unwrap_or(&norm).to_string();
        if is_ignored_archive_path(&norm) {
            continue;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        if norm == MANIFEST_NAME || norm.ends_with(&format!("/{MANIFEST_NAME}")) {
            manifest_candidates.push(norm.clone());
        }
        raw.insert(norm, buf);
    }
    if raw.contains_key(MANIFEST_NAME) || manifest_candidates.len() != 1 {
        return Ok(raw);
    }
    let prefix = manifest_candidates[0]
        .strip_suffix(MANIFEST_NAME)
        .unwrap_or("");
    let mut out = HashMap::with_capacity(raw.len());
    for (name, bytes) in raw {
        if let Some(stripped) = name.strip_prefix(prefix) {
            out.insert(stripped.to_string(), bytes);
        }
    }
    Ok(out)
}

fn resolve_export_dir(dir: &Path) -> Result<PathBuf, TransferError> {
    let resolved = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if resolved.join(MANIFEST_NAME).is_file() {
        return Ok(resolved);
    }
    let mut found: Option<PathBuf> = None;
    for entry in fs::read_dir(&resolved)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !entry.file_type()?.is_dir() || name_str.starts_with('.') || name_str == "__MACOSX" {
            continue;
        }
        let cand = entry.path();
        if cand.join(MANIFEST_NAME).is_file() {
            if found.is_some() {
                return Err(TransferError::Message(
                    "multiple export subdirectories contain manifest.json; choose one directly"
                        .into(),
                ));
            }
            found = Some(cand);
        }
    }
    found.ok_or_else(|| TransferError::Message("not a Vesper export (no manifest.json)".into()))
}

fn read_manifest(files: &HashMap<String, Vec<u8>>) -> Result<Manifest, TransferError> {
    let bytes = files
        .get(MANIFEST_NAME)
        .ok_or_else(|| TransferError::Message("not a Vesper export (no manifest.json)".into()))?;
    parse_manifest_bytes(bytes)
}

fn parse_manifest_bytes(bytes: &[u8]) -> Result<Manifest, TransferError> {
    let m: Manifest = serde_json::from_slice(bytes)?;
    if m.format != FORMAT_VERSION {
        return Err(TransferError::Message(format!(
            "archive format {} isn't supported (this build reads {FORMAT_VERSION})",
            m.format
        )));
    }
    Ok(m)
}

fn safe_dir_entry_path(root: &Path, entry: &str) -> Result<PathBuf, TransferError> {
    let rel = Path::new(entry);
    if entry.is_empty() || rel.is_absolute() {
        return Err(TransferError::Message(format!(
            "invalid archive entry path {entry:?}"
        )));
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TransferError::Message(format!(
                    "invalid archive entry path {entry:?}"
                )));
            }
        }
    }
    Ok(root.join(rel))
}

async fn open_verified_file(
    path: &Path,
    expected_sha256: &str,
    expected_size: Option<i64>,
    label: &str,
) -> Result<tokio::fs::File, TransferError> {
    let mut file = tokio::fs::File::open(path).await?;
    if let Some(expected) = expected_size {
        let actual = file.metadata().await?.len() as i64;
        if actual != expected {
            return Err(TransferError::Message(format!(
                "{label} is {actual} bytes in the archive, the manifest says {expected}"
            )));
        }
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUF_BYTES];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let got = hex::encode(hasher.finalize());
    if got != expected_sha256 {
        return Err(TransferError::Message(format!(
            "{label} is corrupt in the archive (checksum mismatch)"
        )));
    }
    file.seek(SeekFrom::Start(0)).await?;
    Ok(file)
}

fn same_columns(a: &[Column], b: &[Column]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.name == y.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_dir_entry_path_rejects_traversal_and_absolute_paths() {
        let root = Path::new("/tmp/export");
        assert_eq!(
            safe_dir_entry_path(root, "db/chat_messages.csv").unwrap(),
            PathBuf::from("/tmp/export/db/chat_messages.csv")
        );
        for bad in ["", "/etc/passwd", "../secret", "db/../../secret"] {
            assert!(
                safe_dir_entry_path(root, bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[tokio::test]
    async fn open_verified_file_streams_multi_chunk_and_rewinds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("big.csv");
        // Larger than STREAM_BUF_BYTES so verification and rewind cross chunk boundaries.
        let payload = vec![b'a'; STREAM_BUF_BYTES * 2 + 123];
        fs::write(&path, &payload).expect("write payload");
        let sha = hex::encode(Sha256::digest(&payload));

        let mut file = open_verified_file(&path, &sha, Some(payload.len() as i64), "big")
            .await
            .expect("valid file should verify");
        let mut read_back = Vec::new();
        file.read_to_end(&mut read_back)
            .await
            .expect("read rewound file");
        assert_eq!(read_back, payload);

        let err = open_verified_file(&path, "0000", None, "big")
            .await
            .expect_err("corrupt sha should fail");
        assert!(err.to_string().contains("checksum mismatch"), "{err}");

        let err = open_verified_file(&path, &sha, Some(10), "big")
            .await
            .expect_err("wrong size should fail");
        assert!(err.to_string().contains("manifest says 10"), "{err}");
    }
}
