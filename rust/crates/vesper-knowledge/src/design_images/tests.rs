//! Design image tests.

use std::io::Cursor;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Duration, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;
use vesper_db::testdb;

use super::*;

fn assert_invalid(err: Result<impl std::fmt::Debug, AppError>, field: &str, substr: &str) {
    match err {
        Err(AppError::Invalid { field: f, message }) => {
            assert_eq!(f, field, "{message}");
            assert!(message.contains(substr), "{message:?} lacks {substr:?}");
        }
        other => panic!("want invalid {field:?}, got {other:?}"),
    }
}

fn encode(format: image::ImageFormat, img: image::DynamicImage) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, format).expect("encode");
    buf.into_inner()
}

fn make_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    img.put_pixel(0, 0, image::Rgba([12, 34, 56, 255]));
    encode(
        image::ImageFormat::Png,
        image::DynamicImage::ImageRgba8(img),
    )
}

fn make_jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 100, 50]));
    encode(
        image::ImageFormat::Jpeg,
        image::DynamicImage::ImageRgb8(img),
    )
}

fn make_gif(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::new(w, h);
    encode(
        image::ImageFormat::Gif,
        image::DynamicImage::ImageRgba8(img),
    )
}

/// A minimal valid PNG header (signature + IHDR chunk) with arbitrary
/// dimensions, so the edge limits are tested without pixel buffers.
fn make_png_header(w: u32, h: u32) -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    b.extend_from_slice(&13u32.to_be_bytes());
    let mut chunk = b"IHDR".to_vec();
    chunk.extend_from_slice(&w.to_be_bytes());
    chunk.extend_from_slice(&h.to_be_bytes());
    chunk.extend_from_slice(&[8, 2, 0, 0, 0]);
    b.extend_from_slice(&chunk);
    b.extend_from_slice(&crc32(&chunk).to_be_bytes());
    b
}

struct ErrReader;

impl std::io::Read for ErrReader {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::UnexpectedEof.into())
    }
}

fn read(b: &[u8], ws: Uuid, user: Uuid) -> Result<Asset, AppError> {
    read_asset(&mut Cursor::new(b.to_vec()), ws, user)
}

#[test]
fn read_asset_cases() {
    use sha2::{Digest, Sha256};
    let (ws, user) = (Uuid::new_v4(), Uuid::new_v4());

    // Valid PNG and content-addressed key scoping.
    let raw = make_png(12, 7);
    let a = read(&raw, ws, user).expect("png");
    assert_eq!((a.mime.as_str(), a.width, a.height), ("image/png", 12, 7));
    assert_eq!(a.bytes, raw);
    assert_eq!(
        a.key,
        format!("designs/{ws}/{user}/{}", hex::encode(Sha256::digest(&raw)))
    );
    assert_ne!(read(&raw, ws, Uuid::new_v4()).expect("u").key, a.key);
    assert_ne!(read(&raw, Uuid::new_v4(), user).expect("w").key, a.key);

    // Valid JPEG.
    let a = read(&make_jpeg(16, 9), ws, user).expect("jpeg");
    assert_eq!((a.mime.as_str(), a.width, a.height), ("image/jpeg", 16, 9));

    // The exact edge is accepted.
    let a = read(&make_png_header(MAX_ASSET_EDGE, 1), ws, user).expect("edge");
    assert_eq!((a.width, a.height), (MAX_ASSET_EDGE, 1));

    assert_invalid(read(&[], ws, user), "file", "empty");
    assert_invalid(
        read_asset(&mut ErrReader, ws, user),
        "file",
        "couldn't read",
    );
    assert_invalid(
        read(&vec![0u8; MAX_ASSET_BYTES + 1], ws, user),
        "file",
        "10 MB",
    );
    for payload in [
        b"hello design".to_vec(),
        br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#.to_vec(),
        make_gif(4, 4),
    ] {
        assert_invalid(read(&payload, ws, user), "file", "PNG or JPEG");
    }
    let corrupt = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 1, 2];
    assert_invalid(read(&corrupt, ws, user), "file", "couldn't be read");

    let over = format!("{MAX_ASSET_EDGE} pixels");
    assert_invalid(
        read(&make_png_header(MAX_ASSET_EDGE + 1, 10), ws, user),
        "file",
        &over,
    );
    assert_invalid(
        read(&make_png_header(10, MAX_ASSET_EDGE + 1), ws, user),
        "file",
        &over,
    );
    assert_invalid(read(&make_png_header(0, 10), ws, user), "file", "");
}

// ---- database tests -------------------------------------------------------

struct Fixture {
    db: testdb::TestDb,
    ws: Uuid,
    user: Uuid,
}

impl Fixture {
    fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    /// A design canvas in its own chat, the owner of design assets.
    async fn design(&self) -> Uuid {
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Design Agent', $2) RETURNING id",
        )
        .bind(self.ws)
        .bind(format!("de-{}", &Uuid::new_v4().simple().to_string()[..8]))
        .fetch_one(self.pool())
        .await
        .expect("agent");
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Design', $2, $3, 'claude', 'sonnet') RETURNING id",
        )
        .bind(self.ws)
        .bind(self.user)
        .bind(agent)
        .fetch_one(self.pool())
        .await
        .expect("chat");
        sqlx::query_scalar(
            "INSERT INTO chat_canvases (session_id, kind, title) VALUES ($1, 'design', 'Design') RETURNING id",
        )
        .bind(chat)
        .fetch_one(self.pool())
        .await
        .expect("canvas")
    }

    async fn add_asset(&self, canvas_id: Uuid, id: &str, key: &str) {
        sqlx::query(
            "INSERT INTO design_assets (canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes)
             VALUES ($1, $2, $3, $4, $5, 'image/png', 100, 50, 1234)",
        )
        .bind(canvas_id)
        .bind(id)
        .bind(self.ws)
        .bind(self.user)
        .bind(key)
        .execute(self.pool())
        .await
        .expect("asset");
    }

    async fn queue(&self) -> Vec<(String, chrono::DateTime<Utc>)> {
        sqlx::query_as("SELECT blob_key, queued_at FROM deck_blob_sweep ORDER BY blob_key")
            .fetch_all(self.pool())
            .await
            .expect("queue")
    }

    async fn enqueue(&self, key: &str, at: chrono::DateTime<Utc>) {
        sqlx::query("INSERT INTO deck_blob_sweep (blob_key, queued_at) VALUES ($1, $2)")
            .bind(key)
            .bind(at)
            .execute(self.pool())
            .await
            .expect("enqueue");
    }
}

async fn fixture() -> Option<Fixture> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ('di', 'DI') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .expect("ws");
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, email, name, initials, password_hash)
         VALUES ($1, 'di@example.com', 'DI User', 'DU', 'hash') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("user");
    Some(Fixture { db, ws, user })
}

#[tokio::test]
async fn get_my_canvas_is_the_owners_only() {
    let Some(f) = fixture().await else { return };
    let id = f.design().await;
    let got = get_my_canvas(f.pool(), id, f.ws, f.user)
        .await
        .expect("query")
        .expect("canvas");
    assert_eq!((got.id, got.kind.as_str()), (id, "design"));
    let other = get_my_canvas(f.pool(), id, f.ws, Uuid::new_v4())
        .await
        .expect("query");
    assert!(other.is_none());
    f.db.close().await;
}

#[derive(Default)]
struct FakeDeleter {
    deleted: Mutex<Vec<String>>,
    buckets: Mutex<Vec<String>>,
    fail_on: Vec<String>,
    /// Set after deleting this key.
    stop_after: Option<(String, std::sync::Arc<AtomicBool>)>,
}

impl BlobDeleter for FakeDeleter {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), BlobError>> {
        Box::pin(async move {
            if self.fail_on.iter().any(|k| k == key) {
                return Err(BlobError::Injected("s3 unavailable".to_owned()));
            }
            self.buckets.lock().expect("lock").push(bucket.to_owned());
            self.deleted.lock().expect("lock").push(key.to_owned());
            if let Some((k, flag)) = &self.stop_after
                && k == key
            {
                flag.store(true, Ordering::SeqCst);
            }
            Ok(())
        })
    }
}

fn no_stop() -> AtomicBool {
    AtomicBool::new(false)
}

#[tokio::test]
async fn sweep_deletes_due_unused_blobs_oldest_first() {
    let Some(f) = fixture().await else { return };
    let now = Utc::now();
    let cutoff = now - Duration::hours(1);
    f.enqueue("designs/due-oldest", now - Duration::hours(3))
        .await;
    f.enqueue("designs/due-second", now - Duration::hours(2))
        .await;
    f.enqueue("designs/not-due", now + Duration::hours(2)).await;

    let del = FakeDeleter::default();
    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 1, &no_stop())
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert!(out.errors.is_empty());
    assert_eq!(*del.deleted.lock().expect("lock"), ["designs/due-oldest"]);
    assert_eq!(*del.buckets.lock().expect("lock"), ["artifacts"]);

    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 10, &no_stop())
        .await
        .expect("pass 2");
    assert_eq!(out.deleted, 1);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "designs/not-due");
    f.db.close().await;
}

#[tokio::test]
async fn sweep_keeps_blobs_another_design_uses_and_dequeues_them() {
    let Some(f) = fixture().await else { return };
    let (src, copy) = (f.design().await, f.design().await);
    let key = format!("designs/{}/{}/shared", f.ws, f.user);
    f.add_asset(src, "a_shared", &key).await;
    f.add_asset(copy, "a_shared", &key).await;
    // Deleting the asset queues the key (a trigger), but the copy still holds it.
    sqlx::query("DELETE FROM design_assets WHERE canvas_id = $1 AND id = $2")
        .bind(src)
        .bind("a_shared")
        .execute(f.pool())
        .await
        .expect("delete asset");
    assert_eq!(f.queue().await.len(), 1);

    let del = FakeDeleter::default();
    let out = sweep_blobs(
        f.pool(),
        &del,
        "artifacts",
        Utc::now() + Duration::minutes(1),
        10,
        &no_stop(),
    )
    .await
    .expect("sweep");
    assert_eq!(out.deleted, 0);
    assert!(del.deleted.lock().expect("lock").is_empty());
    assert!(f.queue().await.is_empty());
    f.db.close().await;
}

#[tokio::test]
async fn sweep_requeues_failed_deletions_and_continues() {
    let Some(f) = fixture().await else { return };
    let old = Utc::now() - Duration::hours(3);
    f.enqueue("designs/fail-key", old).await;
    f.enqueue("designs/ok-key", old + Duration::minutes(1))
        .await;

    let del = FakeDeleter {
        fail_on: vec!["designs/fail-key".to_owned()],
        ..FakeDeleter::default()
    };
    let cutoff = Utc::now() - Duration::hours(1);
    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 10, &no_stop())
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert_eq!(out.errors.len(), 1);
    assert!(out.errors[0].contains("s3 unavailable"), "{:?}", out.errors);
    assert!(out.errors[0].starts_with("designs/fail-key: "));
    assert_eq!(*del.deleted.lock().expect("lock"), ["designs/ok-key"]);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "designs/fail-key");
    assert!(rem[0].1 > cutoff);
    f.db.close().await;
}

#[tokio::test]
async fn sweep_stops_between_keys() {
    let Some(f) = fixture().await else { return };
    let old = Utc::now() - Duration::hours(2);
    f.enqueue("designs/first", old).await;
    f.enqueue("designs/second", old + Duration::minutes(1))
        .await;

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let del = FakeDeleter {
        stop_after: Some(("designs/first".to_owned(), stop.clone())),
        ..FakeDeleter::default()
    };
    let out = sweep_blobs(f.pool(), &del, "artifacts", Utc::now(), 10, &stop)
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert_eq!(*del.deleted.lock().expect("lock"), ["designs/first"]);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "designs/second");
    f.db.close().await;
}
