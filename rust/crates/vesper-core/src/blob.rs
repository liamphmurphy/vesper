//! The local-directory blob store for artifacts and run logs, ported from
//! `server/internal/blob`. The on-disk layout is Go's, so either binary can
//! read what the other wrote:
//!
//! ```text
//! <dir>/.tmp/                         temp files, renamed into place
//! <dir>/<bucket>/<h[..2]>/<h>.blob    the bytes (h = hex sha256 of the key)
//! <dir>/<bucket>/<h[..2]>/<h>.meta    {"key":…,"content_type":…,"size":…}
//! ```
//!
//! A put writes both files under `.tmp`, then renames the blob first and the
//! meta last, so readers and listings only see committed pairs. Go's
//! `context.Context` checks have no counterpart: dropping a future cancels
//! it, and an abandoned put removes its temp files.

use std::io;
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

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct LocalMeta {
    #[serde(default)]
    key: String,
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
        self.faulted("put", bucket, key)?;
        self.ensure_bucket(bucket).await?;
        let paths = self.object_paths(bucket, key)?;
        let ctx = || format!("blob: put {bucket}/{key}");
        mkdir_all(&paths.dir).await.map_err(|e| io_err(ctx(), e))?;

        let (mut blob_file, blob_tmp) = self
            .create_temp("blob-")
            .await
            .map_err(|e| io_err(ctx(), e))?;
        let mut limited = body.take(size.saturating_add(1));
        let written = tokio::io::copy(&mut limited, &mut blob_file)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        if written != size {
            return Err(BlobError::Invalid(format!(
                "{}: read {written} bytes, expected {size}",
                ctx()
            )));
        }
        blob_file.flush().await.map_err(|e| io_err(ctx(), e))?;
        drop(blob_file);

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
        fs::rename(blob_tmp.path(), &paths.blob)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        blob_tmp.disarm();
        fs::rename(meta_tmp.path(), &paths.meta)
            .await
            .map_err(|e| io_err(ctx(), e))?;
        meta_tmp.disarm();
        Ok(())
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
        Ok(())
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

    /// Creates a new, uniquely named file in the temp directory (Go
    /// `os.CreateTemp(tmp, prefix+"*")`, mode 0600). The guard removes it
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

async fn read_meta(path: &Path) -> Result<LocalMeta, MetaReadError> {
    let bytes = fs::read(path).await.map_err(MetaReadError::Io)?;
    serde_json::from_slice(&bytes).map_err(MetaReadError::Json)
}

fn validate_bucket(bucket: &str) -> Result<(), BlobError> {
    let bad = bucket.is_empty()
        || bucket.len() > 63
        || bucket.starts_with('.')
        || bucket.contains(['/', '\\', '\0']);
    if bad {
        return Err(BlobError::InvalidBucket(bucket.to_owned()));
    }
    Ok(())
}

fn hex_sha256(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Serializes like Go's `encoding/json`, which also escapes `<`, `>`, `&`,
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
        // From Go's localObjectNames("with space/ü.txt").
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
        // From Go's json.Marshal(localMeta{...}) with the same fields.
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
}
