//! The local-directory blob store for artifacts and run logs. The on-disk
//! layout is:
//!
//! ```text
//! <dir>/.tmp/                         temp files, renamed into place
//! <dir>/<bucket>/<h[..2]>/<h>.blob    the bytes (h = hex sha256 of the key)
//! <dir>/<bucket>/<h[..2]>/<h>.meta    {"key":…,"content_type":…,"size":…}
//! ```
//!
//! A put writes both files under `.tmp`, then renames the blob first and the
//! meta last, so readers and listings only see committed pairs. Dropping a
//! future cancels it, and an abandoned put removes its temp files.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use sha2::{Digest, Sha256};
use tokio::fs::{self, File};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, Take};

use crate::error::go_quote;

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    /// The key (or, for a listing, the bucket) doesn't exist.
    #[error("blob: not found")]
    NotFound,
    #[error("blob: invalid bucket name {}", go_quote(.0))]
    InvalidBucket(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("{context}: {source}")]
    Meta {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    /// A bad request or store state: a short body, a bad range, a bucket
    /// that isn't a directory.
    #[error("{0}")]
    Invalid(String),
    /// Returned by a test's fault hook (see [`Store::set_fault`]).
    #[error("{0}")]
    Injected(String),
}

/// A fault hook: gets the operation (`put` or `delete`), bucket and key.
pub type FaultFn = dyn Fn(&str, &str, &str) -> Result<(), BlobError> + Send + Sync;

/// A blob being read. `body` yields exactly `content_length` bytes for a
/// range read, and the whole file for a full read.
#[derive(Debug)]
pub struct Object {
    pub body: Take<File>,
    pub content_type: String,
    pub content_length: u64,
}

/// One stored object as a listing reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub key: String,
    pub size: u64,
}

/// Metadata for a content-addressed blob in `.cas`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasInfo {
    pub sha256: String,
    pub content_type: String,
    pub size: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct LocalMeta {
    #[serde(default)]
    key: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    size: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct CasMeta {
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    size: u64,
}

pub struct Store {
    dir: PathBuf,
    buckets: Vec<String>,
    fault: RwLock<Option<Arc<FaultFn>>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("dir", &self.dir)
            .field("buckets", &self.buckets)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn new(cfg: &crate::config::BlobConfig) -> Self {
        Self::with_dir(cfg.dir.clone(), cfg.buckets.clone())
    }

    /// A store rooted at `dir` that [`Store::ensure_buckets`] sets up with
    /// `buckets`.
    pub fn with_dir(dir: impl Into<PathBuf>, buckets: Vec<String>) -> Self {
        Self {
            dir: dir.into(),
            buckets,
            fault: RwLock::new(None),
        }
    }

    /// Makes [`Store::put`] (`"put"`) and [`Store::delete`] (`"delete"`)
    /// return the hook's error when it returns one, so tests can cover
    /// partial-failure paths. `None` turns it off.
    pub fn set_fault(&self, hook: Option<Arc<FaultFn>>) {
        let mut slot = self.fault.write().unwrap_or_else(|e| e.into_inner());
        *slot = hook;
    }

    fn faulted(&self, op: &str, bucket: &str, key: &str) -> Result<(), BlobError> {
        let hook = self.fault.read().unwrap_or_else(|e| e.into_inner()).clone();
        match hook {
            Some(hook) => hook(op, bucket, key),
            None => Ok(()),
        }
    }

    /// Creates the store's root, its temp directory and every configured
    /// bucket if they don't exist yet.
    pub async fn ensure_buckets(&self) -> Result<(), BlobError> {
        mkdir_all(&self.tmp_dir()).await.map_err(|e| {
            io_err(
                format!("blob: init dir {}", go_quote(&self.dir.to_string_lossy())),
                e,
            )
        })?;
        for bucket in &self.buckets {
            self.ensure_bucket(bucket).await?;
        }
        Ok(())
    }

    /// Creates one bucket if it doesn't exist.
    pub async fn ensure_bucket(&self, bucket: &str) -> Result<(), BlobError> {
        let bucket_dir = self.bucket_dir(bucket)?;
        mkdir_all(&self.tmp_dir())
            .await
            .map_err(|e| io_err("blob: tmp dir", e))?;
        mkdir_all(&bucket_dir)
            .await
            .map_err(|e| io_err(format!("blob: bucket {}", go_quote(bucket)), e))
    }

    /// Validates and normalizes a 64-character ASCII hex SHA-256 digest to
    /// lowercase.
    pub fn normalize_sha256_hex(raw: &str) -> Result<String, BlobError> {
        let trimmed = raw.trim();
        if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(BlobError::Invalid(format!(
                "blob: invalid sha256 digest {}",
                go_quote(raw)
            )));
        }
        Ok(trimmed.to_ascii_lowercase())
    }

    /// Stores a blob. `size` must be the body's exact length: a shorter or
    /// longer body fails and leaves nothing behind.
    pub async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: impl AsyncRead + Unpin,
        size: u64,
        content_type: &str,
    ) -> Result<(), BlobError> {
        self.put_returning_sha256(bucket, key, body, size, content_type)
            .await
            .map(|_| ())
    }

    /// Stores a blob like [`Store::put`], also populating the content-addressed
    /// `.cas` layer and returning the lowercase hex SHA-256 of the stored bytes.
    pub async fn put_returning_sha256(
        &self,
        bucket: &str,
        key: &str,
        mut body: impl AsyncRead + Unpin,
        size: u64,
        content_type: &str,
    ) -> Result<String, BlobError> {
        self.faulted("put", bucket, key)?;
        self.ensure_bucket(bucket).await?;
        let paths = self.object_paths(bucket, key)?;
        let ctx = || format!("blob: put {bucket}/{key}");
        mkdir_all(&paths.dir).await.map_err(|e| io_err(ctx(), e))?;

        let (mut blob_file, blob_tmp) = self
            .create_temp("blob-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        let mut limited = (&mut body).take(size.saturating_add(1));
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; STREAM_IO_CHUNK];
        let mut written = 0u64;
        loop {
            let n = limited.read(&mut buf).await.map_err(|e| io_err(ctx(), e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            blob_file
                .write_all(&buf[..n])
                .await
                .map_err(|e| io_err(ctx(), e))?;
            written = written.saturating_add(n as u64);
        }
        if written != size {
            return Err(BlobError::Invalid(format!(
                "{}: read {written} bytes, expected {size}",
                ctx()
            )));
        }
        blob_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(blob_file);

        let digest = format_sha256(&hasher.finalize());

        let meta = go_json(&LocalMeta {
            key: key.to_owned(),
            content_type: content_type.to_owned(),
            size,
        })
        .map_err(|source| BlobError::Meta {
            context: ctx(),
            source,
        })?;
        let (mut meta_file, meta_tmp) = self
            .create_temp("meta-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file
            .write_all(meta.as_bytes())
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(meta_file);

        // Rename blob first, meta last so readers and listers only observe
        // committed pairs.
        // Index in `.cas` from the verified temp file (the exact inode we
        // hashed) before it becomes visible under `paths.blob`: linking by
        // the final path would race with a concurrent PUT to the same key.
        self.populate_cas_from_committed(blob_tmp.path(), &digest, content_type, size, &ctx)
            .await?;
        fs::rename(blob_tmp.path(), &paths.blob)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        blob_tmp.disarm();
        fs::rename(meta_tmp.path(), &paths.meta)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_tmp.disarm();
        Ok(digest)
    }

    /// Streams an object up to `max_bytes`, verifying its SHA-256 digest before
    /// atomically committing both `<bucket>/...` and `.cas/...`. On mismatch or
    /// size overflow, temp files are removed and zero files are committed.
    pub async fn put_verified(
        &self,
        bucket: &str,
        key: &str,
        expected_sha256: &str,
        mut body: impl AsyncRead + Unpin,
        max_bytes: u64,
        content_type: &str,
    ) -> Result<CasInfo, BlobError> {
        self.faulted("put", bucket, key)?;
        let expected = Self::normalize_sha256_hex(expected_sha256)?;
        self.ensure_bucket(bucket).await?;
        if key.is_empty() {
            return Err(BlobError::Invalid(
                "blob: put_verified: key must not be empty".to_owned(),
            ));
        }
        let paths = self.object_paths(bucket, key)?;
        let ctx = || format!("blob: put_verified {bucket}/{key}");

        let (mut blob_file, blob_tmp) = self
            .create_temp("blob-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        let mut limited = (&mut body).take(max_bytes.saturating_add(1));
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; STREAM_IO_CHUNK];
        let mut written = 0u64;
        loop {
            let n = limited.read(&mut buf).await.map_err(|e| io_err(ctx(), e))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            if written > max_bytes {
                return Err(BlobError::Invalid(format!(
                    "blob: put_verified {bucket}/{key}: body exceeds max {max_bytes} bytes"
                )));
            }
            hasher.update(&buf[..n]);
            blob_file
                .write_all(&buf[..n])
                .await
                .map_err(|e| io_err(ctx(), e))?;
        }
        let actual = format_sha256(&hasher.finalize());
        if actual != expected {
            return Err(BlobError::Invalid(format!(
                "blob: put_verified {bucket}/{key}: sha256 mismatch (got {actual}, expected {expected})"
            )));
        }
        blob_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(blob_file);

        mkdir_all(&paths.dir).await.map_err(|e| io_err(ctx(), e))?;
        let meta = go_json(&LocalMeta {
            key: key.to_owned(),
            content_type: content_type.to_owned(),
            size: written,
        })
        .map_err(|source| BlobError::Meta {
            context: ctx(),
            source,
        })?;
        let (mut meta_file, meta_tmp) = self
            .create_temp("meta-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file
            .write_all(meta.as_bytes())
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(meta_file);

        // Link the verified temp inode into `.cas` before publishing it.
        self.populate_cas_from_committed(blob_tmp.path(), &expected, content_type, written, &ctx)
            .await?;
        fs::rename(blob_tmp.path(), &paths.blob)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        blob_tmp.disarm();
        fs::rename(meta_tmp.path(), &paths.meta)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_tmp.disarm();

        Ok(CasInfo {
            sha256: expected,
            content_type: content_type.to_owned(),
            size: written,
        })
    }

    /// Reads metadata for a content-addressed blob in `.cas`.
    pub async fn head_cas(&self, sha256: &str) -> Result<CasInfo, BlobError> {
        let sha = Self::normalize_sha256_hex(sha256)?;
        let paths = self.cas_paths(&sha)?;
        let ctx = || format!("blob: head_cas {sha}");
        let meta = read_cas_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx()))?;
        fs::metadata(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx()))?;
        Ok(CasInfo {
            sha256: sha,
            content_type: meta.content_type,
            size: meta.size,
        })
    }

    /// Opens a content-addressed blob in `.cas` for reading.
    pub async fn get_cas(&self, sha256: &str) -> Result<Object, BlobError> {
        let sha = Self::normalize_sha256_hex(sha256)?;
        let paths = self.cas_paths(&sha)?;
        let ctx = || format!("blob: get_cas {sha}");
        let meta = read_cas_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx()))?;
        let file = File::open(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx()))?;
        Ok(Object {
            body: file.take(u64::MAX),
            content_type: meta.content_type,
            content_length: meta.size,
        })
    }

    /// Opens bytes `start` through `end` (inclusive) of a content-addressed
    /// blob in `.cas`. An `end` past the last byte is clamped to it.
    pub async fn get_cas_range(
        &self,
        sha256: &str,
        start: u64,
        end: u64,
    ) -> Result<Object, BlobError> {
        let sha = Self::normalize_sha256_hex(sha256)?;
        let ctx = |end: u64| format!("blob: get_cas {sha} bytes={start}-{end}");
        if end < start {
            return Err(BlobError::Invalid(format!("{}: invalid range", ctx(end))));
        }
        let paths = self.cas_paths(&sha)?;
        let meta = read_cas_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx(end)))?;
        if start >= meta.size {
            return Err(BlobError::Invalid(format!(
                "{}: start past end ({})",
                ctx(end),
                meta.size
            )));
        }
        let end = end.min(meta.size - 1);
        let len = end - start + 1;
        let mut file = File::open(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx(end)))?;
        file.seek(io::SeekFrom::Start(start))
            .await
            .map_err(|e| io_err(ctx(end), e))?;
        Ok(Object {
            body: file.take(len),
            content_type: meta.content_type,
            content_length: len,
        })
    }

    /// Ensures a bucket/key object (including legacy objects written
    /// before `.cas`) is indexed in `.cas`, returning its [`CasInfo`].
    pub async fn ensure_cas_for_object(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<CasInfo, BlobError> {
        if key.is_empty() {
            return Err(BlobError::Invalid(
                "blob: ensure_cas: key must not be empty".to_owned(),
            ));
        }
        let paths = self.object_paths(bucket, key)?;
        let ctx = || format!("blob: ensure_cas {bucket}/{key}");
        let meta = read_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx()))?;
        let mut file = File::open(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx()))?;
        // Hash while copying into a private temp file, then index that temp
        // copy: linking `paths.blob` by path could pick up a concurrently
        // replaced object whose bytes we never hashed.
        mkdir_all(&self.tmp_dir())
            .await
            .map_err(|e| io_err(ctx(), e))?;
        let (mut tmp_file, tmp_path) = self
            .create_temp("casblob-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; STREAM_IO_CHUNK];
        let mut size = 0u64;
        loop {
            let n = file.read(&mut buf).await.map_err(|e| io_err(ctx(), e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            tmp_file
                .write_all(&buf[..n])
                .await
                .map_err(|e| io_err(ctx(), e))?;
            size = size.saturating_add(n as u64);
        }
        tmp_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(tmp_file);
        drop(file);
        let sha = format_sha256(&hasher.finalize());
        self.populate_cas_from_committed(tmp_path.path(), &sha, &meta.content_type, size, &ctx)
            .await?;
        Ok(CasInfo {
            sha256: sha,
            content_type: meta.content_type,
            size,
        })
    }

    /// Opens a blob for reading.
    pub async fn get(&self, bucket: &str, key: &str) -> Result<Object, BlobError> {
        let paths = self.object_paths(bucket, key)?;
        let ctx = || format!("blob: get {bucket}/{key}");
        let meta = read_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx()))?;
        let file = File::open(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx()))?;
        Ok(Object {
            body: file.take(u64::MAX),
            content_type: meta.content_type,
            content_length: meta.size,
        })
    }

    /// Opens bytes `start` through `end` (inclusive) of a blob. An `end` past
    /// the last byte is clamped to it, as in an HTTP range.
    pub async fn get_range(
        &self,
        bucket: &str,
        key: &str,
        start: u64,
        end: u64,
    ) -> Result<Object, BlobError> {
        let ctx = |end: u64| format!("blob: get {bucket}/{key} bytes={start}-{end}");
        if end < start {
            return Err(BlobError::Invalid(format!("{}: invalid range", ctx(end))));
        }
        let paths = self.object_paths(bucket, key)?;
        let meta = read_meta(&paths.meta)
            .await
            .map_err(|e| e.or_not_found(ctx(end)))?;
        if start >= meta.size {
            return Err(BlobError::Invalid(format!(
                "{}: start past end ({})",
                ctx(end),
                meta.size
            )));
        }
        let end = end.min(meta.size - 1);
        let len = end - start + 1;
        let mut file = File::open(&paths.blob)
            .await
            .map_err(|e| not_found_or(e, ctx(end)))?;
        file.seek(io::SeekFrom::Start(start))
            .await
            .map_err(|e| io_err(ctx(end), e))?;
        Ok(Object {
            body: file.take(len),
            content_type: meta.content_type,
            content_length: len,
        })
    }

    /// Streams an object for callers that need only its content.
    pub async fn open(&self, bucket: &str, key: &str) -> Result<Take<File>, BlobError> {
        Ok(self.get(bucket, key).await?.body)
    }

    /// Removes a blob; a missing key is not an error.
    pub async fn delete(&self, bucket: &str, key: &str) -> Result<(), BlobError> {
        self.faulted("delete", bucket, key)?;
        let paths = self.object_paths(bucket, key)?;
        // An object whose inode has other links is (usually) hard-linked
        // into `.cas`; find that entry before the object goes so we can free
        // it afterwards. Objects with a single link have no CAS twin to free.
        let cas_sha = match fs::metadata(&paths.blob).await {
            Ok(md) if md.nlink() >= 2 => hash_file(&paths.blob).await.ok(),
            _ => None,
        };
        // Remove meta first, then blob, so the pair disappears from listings
        // before its bytes do.
        for path in [&paths.meta, &paths.blob] {
            match fs::remove_file(path).await {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(io_err(format!("blob: delete {bucket}/{key}"), e));
                }
                _ => {}
            }
        }
        if let Some(sha) = cas_sha {
            self.gc_cas_entry(&sha).await;
        }
        Ok(())
    }

    /// Removes the `.cas` entry for `sha256` when no bucket object links it
    /// any more (its link count dropped to 1). Best effort: a concurrent PUT
    /// that links the same content between the check and the unlink would
    /// lose its CAS twin, which `ensure_cas_for_object` rebuilds on demand.
    async fn gc_cas_entry(&self, sha256: &str) {
        let Ok(cas) = self.cas_paths(sha256) else {
            return;
        };
        match fs::metadata(&cas.blob).await {
            Ok(md) if md.nlink() == 1 => {
                let _ = fs::remove_file(&cas.meta).await;
                let _ = fs::remove_file(&cas.blob).await;
            }
            _ => {}
        }
    }

    /// Checks the store's directory exists.
    pub async fn ping(&self) -> Result<(), BlobError> {
        let md = fs::metadata(&self.dir)
            .await
            .map_err(|e| io_err(format!("stat {}", self.dir.display()), e))?;
        if !md.is_dir() {
            return Err(BlobError::Invalid(format!(
                "blob: {} is not a directory",
                go_quote(&self.dir.to_string_lossy())
            )));
        }
        Ok(())
    }

    /// Every bucket in the store, sorted. A store that doesn't exist yet has
    /// none.
    pub async fn list_buckets(&self) -> Result<Vec<String>, BlobError> {
        let ctx = "blob: list buckets";
        let mut entries = match fs::read_dir(&self.dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err(ctx, e)),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|e| io_err(ctx, e))? {
            let is_dir = entry
                .file_type()
                .await
                .map_err(|e| io_err(ctx, e))?
                .is_dir();
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_dir && !name.starts_with('.') {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Every object in a bucket, sorted by key. A missing bucket is
    /// [`BlobError::NotFound`].
    pub async fn list(&self, bucket: &str) -> Result<Vec<Info>, BlobError> {
        let bucket_dir = self.bucket_dir(bucket)?;
        let ctx = || format!("blob: list {bucket}");
        match fs::metadata(&bucket_dir).await {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(BlobError::NotFound),
            Err(e) => return Err(io_err(ctx(), e)),
            Ok(md) if !md.is_dir() => {
                return Err(BlobError::Invalid(format!("{}: not a directory", ctx())));
            }
            Ok(_) => {}
        }
        let mut infos = Vec::new();
        let mut pending = vec![bucket_dir];
        while let Some(dir) = pending.pop() {
            let mut entries = fs::read_dir(&dir).await.map_err(|e| io_err(ctx(), e))?;
            while let Some(entry) = entries.next_entry().await.map_err(|e| io_err(ctx(), e))? {
                let name = entry.file_name().to_string_lossy().into_owned();
                let file_type = entry.file_type().await.map_err(|e| io_err(ctx(), e))?;
                if file_type.is_dir() {
                    // Hidden directories hold nothing committed.
                    if !name.starts_with('.') {
                        pending.push(entry.path());
                    }
                    continue;
                }
                if !name.ends_with(".meta") {
                    continue;
                }
                match read_meta(&entry.path()).await {
                    Ok(meta) => infos.push(Info {
                        key: meta.key,
                        size: meta.size,
                    }),
                    // Deleted since the directory was read.
                    Err(MetaReadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.or_not_found(ctx())),
                }
            }
        }
        infos.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(infos)
    }

    fn tmp_dir(&self) -> PathBuf {
        self.dir.join(".tmp")
    }

    fn bucket_dir(&self, bucket: &str) -> Result<PathBuf, BlobError> {
        validate_bucket(bucket)?;
        Ok(self.dir.join(bucket))
    }

    fn object_paths(&self, bucket: &str, key: &str) -> Result<ObjectPaths, BlobError> {
        let hash = hex_sha256(key);
        let dir = self.bucket_dir(bucket)?.join(&hash[..2]);
        Ok(ObjectPaths {
            blob: dir.join(format!("{hash}.blob")),
            meta: dir.join(format!("{hash}.meta")),
            dir,
        })
    }

    fn cas_paths(&self, sha256: &str) -> Result<ObjectPaths, BlobError> {
        let sha = Self::normalize_sha256_hex(sha256)?;
        let dir = self.dir.join(".cas").join(&sha[..2]);
        Ok(ObjectPaths {
            blob: dir.join(format!("{sha}.blob")),
            meta: dir.join(format!("{sha}.meta")),
            dir,
        })
    }

    async fn populate_cas_from_committed(
        &self,
        src_blob: &Path,
        sha256: &str,
        content_type: &str,
        size: u64,
        ctx: &(dyn Fn() -> String + Sync),
    ) -> Result<(), BlobError> {
        let cas_paths = self.cas_paths(sha256)?;
        mkdir_all(&self.tmp_dir())
            .await
            .map_err(|e| io_err(ctx(), e))?;
        mkdir_all(&cas_paths.dir)
            .await
            .map_err(|e| io_err(ctx(), e))?;

        let meta_exists = fs::metadata(&cas_paths.meta).await.is_ok();
        let blob_exists = fs::metadata(&cas_paths.blob).await.is_ok();
        if meta_exists && blob_exists {
            return Ok(());
        }

        if !blob_exists {
            match fs::hard_link(src_blob, &cas_paths.blob).await {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => {
                    let mut src = File::open(src_blob).await.map_err(|e| io_err(ctx(), e))?;
                    let (mut tmp_file, tmp_path) = self
                        .create_temp("casblob-")
                        .await
                        .map_err(|e| io_err(ctx(), e))?;
                    tokio::io::copy(&mut src, &mut tmp_file)
                        .await
                        .map_err(|e| io_err(ctx(), e))?;
                    tmp_file.flush().await.map_err(|e| io_err(ctx(), e))?;
                    drop(tmp_file);
                    fs::rename(tmp_path.path(), &cas_paths.blob)
                        .await
                        .map_err(|e| io_err(ctx(), e))?;
                    tmp_path.disarm();
                }
            }
        }

        let cas_meta = serde_json::to_vec(&CasMeta {
            content_type: content_type.to_owned(),
            size,
        })
        .map_err(|source| BlobError::Meta {
            context: ctx(),
            source,
        })?;
        let (mut meta_file, meta_tmp) = self
            .create_temp("casmeta-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file
            .write_all(&cas_meta)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(meta_file);
        fs::rename(meta_tmp.path(), &cas_paths.meta)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_tmp.disarm();
        Ok(())
    }

    /// Creates a new, uniquely named file in the temp directory
    /// (mode 0600). The guard removes it
    /// unless disarmed.
    async fn create_temp(&self, prefix: &str) -> io::Result<(File, TempPath)> {
        let tmp = self.tmp_dir();
        let mut last_err = None;
        for _ in 0..10_000 {
            let path = tmp.join(format!("{prefix}{}", rand::random::<u32>()));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            opts.mode(0o600);
            match opts.open(&path).await {
                Ok(file) => return Ok((file, TempPath(Some(path)))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("no unique temp file name")))
    }
}

struct ObjectPaths {
    dir: PathBuf,
    blob: PathBuf,
    meta: PathBuf,
}

/// A temp file removed when dropped, so a failed or abandoned put leaves
/// nothing in `.tmp`.
struct TempPath(Option<PathBuf>);

impl TempPath {
    fn path(&self) -> &Path {
        self.0.as_deref().unwrap_or(Path::new(""))
    }

    /// The file was renamed into place; keep it.
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            // Drop can't await; a single unlink is cheap enough to block on.
            let _ = std::fs::remove_file(path);
        }
    }
}

enum MetaReadError {
    Io(io::Error),
    Json(serde_json::Error),
}

impl MetaReadError {
    /// A missing meta file means a missing object; anything else is wrapped
    /// with `context`.
    fn or_not_found(self, context: String) -> BlobError {
        match self {
            Self::Io(e) => not_found_or(e, context),
            Self::Json(source) => BlobError::Meta { context, source },
        }
    }
}

const STREAM_IO_CHUNK: usize = 64 * 1024;

async fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_IO_CHUNK];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format_sha256(&hasher.finalize()))
}

async fn read_meta(path: &Path) -> Result<LocalMeta, MetaReadError> {
    let bytes = fs::read(path).await.map_err(MetaReadError::Io)?;
    serde_json::from_slice(&bytes).map_err(MetaReadError::Json)
}

async fn read_cas_meta(path: &Path) -> Result<CasMeta, MetaReadError> {
    let bytes = fs::read(path).await.map_err(MetaReadError::Io)?;
    serde_json::from_slice(&bytes).map_err(MetaReadError::Json)
}

fn validate_bucket(bucket: &str) -> Result<(), BlobError> {
    let bad = bucket.is_empty()
        || bucket.len() > 63
        || bucket.starts_with('.')
        || bucket.contains(['/', '\\'])
        || bucket.chars().any(|c| c.is_control() || c.is_whitespace());
    if bad {
        return Err(BlobError::InvalidBucket(bucket.to_owned()));
    }
    Ok(())
}

fn format_sha256(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_sha256(key: &str) -> String {
    format_sha256(&Sha256::digest(key.as_bytes()))
}

/// Serializes JSON, also escaping `<`, `>`, `&`,
/// U+2028 and U+2029. Those characters only occur inside JSON strings, so
/// replacing them after serializing is safe.
fn go_json(meta: &LocalMeta) -> Result<String, serde_json::Error> {
    let json = serde_json::to_string(meta)?;
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    Ok(out)
}

async fn mkdir_all(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o755);
    builder.create(dir).await
}

fn io_err(context: impl Into<String>, source: io::Error) -> BlobError {
    BlobError::Io {
        context: context.into(),
        source,
    }
}

fn not_found_or(e: io::Error, context: String) -> BlobError {
    if e.kind() == io::ErrorKind::NotFound {
        BlobError::NotFound
    } else {
        io_err(context, e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_all(o: Object) -> Vec<u8> {
        let mut body = o.body;
        let mut out = Vec::new();
        body.read_to_end(&mut out).await.expect("read body");
        out
    }

    fn buckets(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn layout_matches_go() {
        // The expected paths for "with space/ü.txt".
        let s = Store::with_dir("/root", vec![]);
        let paths = s
            .object_paths("artifacts", "with space/ü.txt")
            .expect("paths");
        let h = "e18db13dc43dcac8f7e8f9ee8efed53d0595aef03e59b7c445dce49e0770fd9d";
        assert_eq!(paths.dir, PathBuf::from("/root/artifacts/e1"));
        assert_eq!(
            paths.blob,
            PathBuf::from(format!("/root/artifacts/e1/{h}.blob"))
        );
        assert_eq!(
            paths.meta,
            PathBuf::from(format!("/root/artifacts/e1/{h}.meta"))
        );
    }

    #[test]
    fn meta_json_matches_go() {
        // The expected JSON for these fields.
        let meta = LocalMeta {
            key: "a<b>&c\u{2028}\u{8}\u{c}\u{1}é\"\\".into(),
            content_type: "text/plain".into(),
            size: 5,
        };
        assert_eq!(
            go_json(&meta).expect("json"),
            r#"{"key":"a\u003cb\u003e\u0026c\u2028\b\f\u0001é\"\\","content_type":"text/plain","size":5}"#
        );
    }

    #[tokio::test]
    async fn reads_object_written_by_go_layout() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        let paths = s.object_paths("artifacts", "go/key").expect("paths");
        std::fs::create_dir_all(&paths.dir).expect("mkdir");
        std::fs::write(&paths.blob, b"hello").expect("blob");
        std::fs::write(
            &paths.meta,
            br#"{"key":"go/key","content_type":"text/plain","size":5}"#,
        )
        .expect("meta");
        let o = s.get("artifacts", "go/key").await.expect("get");
        assert_eq!(
            (o.content_type.as_str(), o.content_length),
            ("text/plain", 5)
        );
        assert_eq!(read_all(o).await, b"hello");
    }

    #[tokio::test]
    async fn round_trip_and_edge_cases() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("blobs");
        let s = Store::with_dir(&dir, buckets(&["artifacts", "run-logs"]));
        s.ensure_buckets().await.expect("ensure");
        s.ping().await.expect("ping");
        assert_eq!(
            s.list_buckets().await.expect("buckets"),
            ["artifacts", "run-logs"]
        );

        let long = "long-".repeat(80);
        let cases: Vec<(&str, &str, &[u8])> = vec![
            ("a", "text/plain", b"file-a"),
            ("a/b", "text/plain", b"file-a-b"),
            ("Foo", "text/plain", b"upper"),
            ("foo", "text/plain", b"lower"),
            ("weird/../key with spaces?.txt", "text/plain", b"weird"),
            ("with space/ü.txt", "application/octet-stream", b"unicode"),
            ("empty.bin", "application/octet-stream", b""),
            (&long, "text/plain", b"long-key"),
        ];
        for (key, ct, body) in &cases {
            s.put("artifacts", key, *body, body.len() as u64, ct)
                .await
                .expect(key);
        }
        for (key, ct, body) in &cases {
            let o = s.get("artifacts", key).await.expect(key);
            assert_eq!(
                (o.content_type.as_str(), o.content_length),
                (*ct, body.len() as u64)
            );
            assert_eq!(read_all(o).await, *body, "{key}");
        }

        let listed = s.list("artifacts").await.expect("list");
        let mut want: Vec<Info> = cases
            .iter()
            .map(|(k, _, b)| Info {
                key: (*k).to_owned(),
                size: b.len() as u64,
            })
            .collect();
        want.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(listed, want);

        // Inclusive ranges, with the end clamped past EOF.
        let payload = b"0123456789";
        s.put(
            "artifacts",
            "range.bin",
            &payload[..],
            10,
            "application/octet-stream",
        )
        .await
        .expect("put range");
        let r = s
            .get_range("artifacts", "range.bin", 2, 5)
            .await
            .expect("range");
        assert_eq!(r.content_length, 4);
        assert_eq!(read_all(r).await, b"2345");
        let r = s
            .get_range("artifacts", "range.bin", 8, 999)
            .await
            .expect("clamped");
        assert_eq!(r.content_length, 2);
        assert_eq!(read_all(r).await, b"89");
        assert!(s.get_range("artifacts", "range.bin", 10, 12).await.is_err());
        assert!(s.get_range("artifacts", "range.bin", 5, 2).await.is_err());

        s.delete("artifacts", "never-existed")
            .await
            .expect("delete missing");
        s.delete("artifacts", "range.bin").await.expect("delete");
        assert!(matches!(
            s.get("artifacts", "range.bin").await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            s.list("no-such-bucket").await,
            Err(BlobError::NotFound)
        ));

        // A size mismatch, short or long, stores nothing.
        let short = s
            .put("artifacts", "short", &b"abc"[..], 10, "text/plain")
            .await;
        assert_eq!(
            short.expect_err("short body").to_string(),
            "blob: put artifacts/short: read 3 bytes, expected 10"
        );
        assert!(
            s.put("artifacts", "long", &b"abcdef"[..], 3, "text/plain")
                .await
                .is_err()
        );
        assert!(matches!(
            s.get("artifacts", "short").await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            s.get("artifacts", "long").await,
            Err(BlobError::NotFound)
        ));

        for bad in [
            "",
            ".",
            "..",
            ".tmp",
            "a/b",
            "a\\b",
            "a\0b",
            &"x".repeat(64),
        ] {
            assert!(
                matches!(s.ensure_bucket(bad).await, Err(BlobError::InvalidBucket(_))),
                "accepted bad bucket {bad:?}"
            );
        }

        let leaked: Vec<_> = std::fs::read_dir(dir.join(".tmp")).expect("tmp").collect();
        assert!(leaked.is_empty(), ".tmp entries = {leaked:?}");
    }

    #[tokio::test]
    async fn fault_hook_fails_put_and_delete() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["b"]));
        s.ensure_buckets().await.expect("ensure");
        s.put("b", "k", &b"x"[..], 1, "text/plain")
            .await
            .expect("put");
        s.set_fault(Some(Arc::new(|op: &str, _: &str, key: &str| {
            if key == "k" {
                Err(BlobError::Injected(format!("injected {op}")))
            } else {
                Ok(())
            }
        })));
        assert_eq!(
            s.delete("b", "k").await.expect_err("faulted").to_string(),
            "injected delete"
        );
        assert!(s.put("b", "k", &b"y"[..], 1, "text/plain").await.is_err());
        s.put("b", "other", &b"z"[..], 1, "text/plain")
            .await
            .expect("unfaulted key");
        s.set_fault(None);
        s.delete("b", "k").await.expect("hook off");
        assert!(matches!(s.get("b", "k").await, Err(BlobError::NotFound)));
    }

    #[tokio::test]
    async fn ping_and_list_buckets_without_a_store() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path().join("missing"), vec![]);
        assert!(s.ping().await.is_err());
        assert!(s.list_buckets().await.expect("empty").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_put_get() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Arc::new(Store::with_dir(root.path(), buckets(&["concurrent"])));
        s.ensure_buckets().await.expect("ensure");
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..32 {
            let s = Arc::clone(&s);
            tasks.spawn(async move {
                let key = format!("item/{}", i % 8);
                let body = format!("payload-{i:02}");
                s.put(
                    "concurrent",
                    &key,
                    body.as_bytes(),
                    body.len() as u64,
                    "text/plain",
                )
                .await?;
                let o = s.get("concurrent", &key).await?;
                Ok::<_, BlobError>(read_all(o).await)
            });
        }
        while let Some(res) = tasks.join_next().await {
            let body = res.expect("join").expect("put/get");
            assert!(body.starts_with(b"payload-"), "{body:?}");
        }
    }

    #[tokio::test]
    async fn cas_populated_on_put_and_served_via_head_get_and_range() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        s.ensure_buckets().await.expect("ensure");

        let payload = b"0123456789abcdef";
        let expected_sha = hex_sha256("0123456789abcdef");
        let returned_sha = s
            .put_returning_sha256(
                "artifacts",
                "sample.bin",
                &payload[..],
                payload.len() as u64,
                "application/octet-stream",
            )
            .await
            .expect("put_returning_sha256");
        assert_eq!(returned_sha, expected_sha);

        // Uppercase with whitespace normalizes cleanly.
        let head = s
            .head_cas(&format!("  {}  ", expected_sha.to_ascii_uppercase()))
            .await
            .expect("head_cas");
        assert_eq!(
            head,
            CasInfo {
                sha256: expected_sha.clone(),
                content_type: "application/octet-stream".to_owned(),
                size: 16,
            }
        );

        let obj = s.get_cas(&expected_sha).await.expect("get_cas");
        assert_eq!(obj.content_type, "application/octet-stream");
        assert_eq!(obj.content_length, 16);
        assert_eq!(read_all(obj).await, payload);

        let range = s
            .get_cas_range(&expected_sha, 4, 9)
            .await
            .expect("get_cas_range");
        assert_eq!(range.content_length, 6);
        assert_eq!(read_all(range).await, b"456789");

        let clamped = s
            .get_cas_range(&expected_sha, 12, 999)
            .await
            .expect("clamped range");
        assert_eq!(clamped.content_length, 4);
        assert_eq!(read_all(clamped).await, b"cdef");

        assert!(s.get_cas_range(&expected_sha, 16, 20).await.is_err());
        assert!(s.get_cas_range(&expected_sha, 8, 3).await.is_err());

        // Empty blob range must reject start=0 cleanly.
        let empty_sha = s
            .put_returning_sha256("artifacts", "empty", &b""[..], 0, "text/plain")
            .await
            .expect("put empty");
        assert!(s.get_cas_range(&empty_sha, 0, 0).await.is_err());

        // Missing valid SHA returns NotFound; malformed SHA returns Invalid.
        let missing_sha = "f".repeat(64);
        assert!(matches!(
            s.head_cas(&missing_sha).await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            s.head_cas("not-a-sha").await,
            Err(BlobError::Invalid(_))
        ));
        assert_eq!(s.list_buckets().await.expect("buckets"), ["artifacts"]);
    }

    #[tokio::test]
    async fn put_verified_accepts_matching_digest_and_rejects_corrupted_stream_cleanly() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        s.ensure_buckets().await.expect("ensure");

        let good_payload = b"verified-attachment-payload";
        let good_sha = format_sha256(&Sha256::digest(good_payload));

        let info = s
            .put_verified(
                "artifacts",
                "chat/att-1.txt",
                &good_sha.to_ascii_uppercase(),
                &good_payload[..],
                1024,
                "text/plain",
            )
            .await
            .expect("put_verified good");
        assert_eq!(
            info,
            CasInfo {
                sha256: good_sha.clone(),
                content_type: "text/plain".to_owned(),
                size: good_payload.len() as u64,
            }
        );
        assert_eq!(
            read_all(s.get("artifacts", "chat/att-1.txt").await.expect("get")).await,
            good_payload
        );
        assert_eq!(
            read_all(s.get_cas(&good_sha).await.expect("get_cas")).await,
            good_payload
        );

        // Corrupted stream fails digest verification and commits nothing.
        let bad_payload = b"tampered-attachment-payload";
        let unstored_expected = format_sha256(&Sha256::digest(b"untampered-bytes"));
        let err = s
            .put_verified(
                "artifacts",
                "chat/corrupt.txt",
                &unstored_expected,
                &bad_payload[..],
                1024,
                "text/plain",
            )
            .await
            .expect_err("corrupted stream must fail");
        assert!(matches!(err, BlobError::Invalid(_)), "{err:?}");
        assert!(matches!(
            s.get("artifacts", "chat/corrupt.txt").await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            s.head_cas(&unstored_expected).await,
            Err(BlobError::NotFound)
        ));
        let bad_actual = format_sha256(&Sha256::digest(bad_payload));
        assert!(matches!(
            s.head_cas(&bad_actual).await,
            Err(BlobError::NotFound)
        ));

        // Oversized stream fails max_bytes check and commits nothing.
        let over_bytes = b"0123456789";
        let over_sha = format_sha256(&Sha256::digest(over_bytes));
        let over_err = s
            .put_verified(
                "artifacts",
                "chat/too-large.bin",
                &over_sha,
                &over_bytes[..],
                5,
                "application/octet-stream",
            )
            .await
            .expect_err("oversized stream must fail");
        assert!(matches!(over_err, BlobError::Invalid(_)), "{over_err:?}");
        assert!(matches!(
            s.get("artifacts", "chat/too-large.bin").await,
            Err(BlobError::NotFound)
        ));

        let leaked: Vec<_> = std::fs::read_dir(root.path().join(".tmp"))
            .expect("tmp")
            .collect();
        assert!(leaked.is_empty(), ".tmp entries = {leaked:?}");
    }

    #[tokio::test]
    async fn ensure_cas_for_object_backfills_legacy_go_layout_without_listing_cas_bucket() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        let paths = s
            .object_paths("artifacts", "legacy/go-object.txt")
            .expect("paths");
        std::fs::create_dir_all(&paths.dir).expect("mkdir");
        let legacy_bytes = b"written-by-go-before-cas";
        std::fs::write(&paths.blob, legacy_bytes).expect("write blob");
        std::fs::write(
            &paths.meta,
            br#"{"key":"legacy/go-object.txt","content_type":"text/plain","size":24}"#,
        )
        .expect("write meta");

        let expected_sha = format_sha256(&Sha256::digest(legacy_bytes));
        assert!(matches!(
            s.head_cas(&expected_sha).await,
            Err(BlobError::NotFound)
        ));

        let info = s
            .ensure_cas_for_object("artifacts", "legacy/go-object.txt")
            .await
            .expect("backfill cas");
        assert_eq!(
            info,
            CasInfo {
                sha256: expected_sha.clone(),
                content_type: "text/plain".to_owned(),
                size: legacy_bytes.len() as u64,
            }
        );
        assert_eq!(
            read_all(s.get_cas(&expected_sha).await.expect("get_cas")).await,
            legacy_bytes
        );

        // Idempotent second call and `.cas` never appears in list_buckets().
        let info_again = s
            .ensure_cas_for_object("artifacts", "legacy/go-object.txt")
            .await
            .expect("second ensure_cas");
        assert_eq!(info_again, info);
        assert_eq!(s.list_buckets().await.expect("list_buckets"), ["artifacts"]);
    }

    #[tokio::test]
    async fn bucket_rejects_whitespace_and_control_chars() {
        assert!(validate_bucket("run-logs").is_ok());
        for bad in ["run-logs ", " run-logs", "a b", "a\tb", "a\nb", "a\0b"] {
            assert!(validate_bucket(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn delete_frees_cas_entry_when_last_object_goes() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        s.ensure_buckets().await.expect("ensure");
        let sha = hex_sha256("shared bytes");
        for k in ["a", "b"] {
            s.put_verified(
                "artifacts",
                k,
                &sha,
                &b"shared bytes"[..],
                1024,
                "text/plain",
            )
            .await
            .expect("put");
        }
        // "a" owns the CAS link; "b" is a separate copy, so deleting it
        // leaves the entry alone.
        s.delete("artifacts", "b").await.expect("delete b");
        assert!(s.head_cas(&sha).await.is_ok(), "still linked by a");
        s.delete("artifacts", "a").await.expect("delete a");
        assert!(s.head_cas(&sha).await.is_err(), "cas entry freed");
    }

    #[tokio::test]
    async fn racing_puts_never_poison_cas() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Store::with_dir(root.path(), buckets(&["artifacts"]));
        s.ensure_buckets().await.expect("ensure");
        let sha_a = hex_sha256("AAAA");
        let sha_b = hex_sha256("BBBB");
        let s = Arc::new(s);
        let mut tasks = Vec::new();
        for i in 0..16 {
            let s = Arc::clone(&s);
            let (sha, body): (String, &'static [u8]) = if i % 2 == 0 {
                (sha_a.clone(), b"AAAA")
            } else {
                (sha_b.clone(), b"BBBB")
            };
            tasks.push(tokio::spawn(async move {
                s.put_verified("artifacts", "same", &sha, body, 64, "text/plain")
                    .await
            }));
        }
        for t in tasks {
            t.await.expect("join").expect("put");
        }
        for (sha, want) in [(&sha_a, &b"AAAA"[..]), (&sha_b, &b"BBBB"[..])] {
            let got = read_all(s.get_cas(sha).await.expect("cas")).await;
            assert_eq!(got, want);
        }
    }
}
