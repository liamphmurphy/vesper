//! Port of `slides_test.go`.

use std::io::Cursor;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Duration, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;
use vesper_db::models::ChatSession;
use vesper_db::testdb;

use super::service::NewAsset;
use super::*;
use crate::canvas::{self, Actor};
use crate::deck;
use crate::docs::ports::{ChatStarter, StartChatInput};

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
    b.extend_from_slice(&service::crc32(&chunk).to_be_bytes());
    b
}

struct ErrReader;

impl std::io::Read for ErrReader {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::UnexpectedEof.into())
    }
}

#[test]
fn clean_title_cases() {
    let max_ascii = "a".repeat(200);
    let max_multibyte = "🚀".repeat(200);
    let padded = format!("   {max_ascii}\n\t");
    let cases: [(&str, &str, &str); 6] = [
        ("", "", UNTITLED_TITLE),
        ("   \t\n\r  ", "", UNTITLED_TITLE),
        ("  Q4\t\tRoadmap \n Review  ", "", "Q4 Roadmap Review"),
        (&max_ascii, "", &max_ascii),
        (&max_multibyte, "", &max_multibyte),
        (&padded, "", &max_ascii),
    ];
    for (input, _, want) in cases {
        assert_eq!(clean_title(input).expect("ok"), want);
    }
    assert_invalid(clean_title(&"x".repeat(201)), "title", "200");
    assert_invalid(clean_title(&"日".repeat(201)), "title", "200");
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
        format!("slides/{ws}/{user}/{}", hex::encode(Sha256::digest(&raw)))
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
        b"hello slides".to_vec(),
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

struct FakeChats {
    pool: PgPool,
}

impl ChatStarter for FakeChats {
    fn start_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: StartChatInput,
    ) -> BoxFuture<'a, Result<ChatSession, AppError>> {
        Box::pin(async move {
            let agent: Uuid = sqlx::query_scalar(
                "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Slides Agent', $2) RETURNING id",
            )
            .bind(ws)
            .bind(format!("sl-{}", &Uuid::new_v4().simple().to_string()[..8]))
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;
            sqlx::query_as(
                "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, space_id)
                 VALUES ($1, $2, $3, $4, 'claude', 'sonnet', $5) RETURNING *",
            )
            .bind(ws)
            .bind(input.title)
            .bind(user)
            .bind(agent)
            .bind(input.space_id)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)
        })
    }
}

struct Fixture {
    db: testdb::TestDb,
    svc: Service,
    ws: Uuid,
    user: Uuid,
}

impl Fixture {
    fn pool(&self) -> &PgPool {
        &self.db.pool
    }

    async fn new_user(&self, email: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO users (workspace_id, email, name, initials, password_hash)
             VALUES ($1, $2, 'Other', 'OT', 'hash') RETURNING id",
        )
        .bind(self.ws)
        .bind(email)
        .fetch_one(self.pool())
        .await
        .expect("user")
    }

    async fn latest(&self, canvas_id: Uuid) -> vesper_db::models::ChatCanvasVersion {
        sqlx::query_as(
            "SELECT id, canvas_id, seq, body, note, author_type, author_id, created_at
             FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(canvas_id)
        .fetch_one(self.pool())
        .await
        .expect("latest")
    }

    async fn my_canvas(&self, id: Uuid) -> MyCanvas {
        get_my_canvas(self.pool(), id, self.ws, self.user)
            .await
            .expect("query")
            .expect("canvas")
    }

    async fn deck_count(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
             WHERE cv.kind = 'deck' AND c.workspace_id = $1 AND c.created_by = $2",
        )
        .bind(self.ws)
        .bind(self.user)
        .fetch_one(self.pool())
        .await
        .expect("count")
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
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ('sl', 'SL') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .expect("ws");
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, email, name, initials, password_hash)
         VALUES ($1, 'sl@example.com', 'SL User', 'SU', 'hash') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("user");
    let svc = Service::new(
        db.pool.clone(),
        Some(std::sync::Arc::new(FakeChats {
            pool: db.pool.clone(),
        })),
    );
    Some(Fixture { db, svc, ws, user })
}

fn first_slide_title(body: &str) -> String {
    let d = deck::parse(body).expect("parse");
    let s = d.slides.first().expect("slide");
    for el in &s.elements {
        if el.placeholder == "title"
            && let Some(p) = el.paragraphs.first()
            && let Some(r) = p.runs.first()
        {
            return r.text.clone();
        }
    }
    String::new()
}

#[tokio::test]
async fn ensure_space() {
    let Some(f) = fixture().await else { return };
    let sp1 = f.svc.ensure_space(f.ws, f.user).await.expect("first");
    assert_eq!(sp1.name, "Slides");
    assert_eq!(sp1.color, "violet");
    assert_eq!(sp1.app.as_deref(), Some(APP_NAME));
    assert_eq!(sp1.instructions, SPACE_INSTRUCTIONS);
    let sp2 = f.svc.ensure_space(f.ws, f.user).await.expect("second");
    assert_eq!(sp2.id, sp1.id);
    let other = f.new_user("other-slides@example.com").await;
    let other_sp = f.svc.ensure_space(f.ws, other).await.expect("other");
    assert_ne!(other_sp.id, sp1.id);
    f.db.close().await;
}

#[tokio::test]
async fn create_off_without_chat_service() {
    let Some(f) = fixture().await else { return };
    let off = Service::new(f.pool().clone(), None);
    assert!(off.create(f.ws, f.user, "x", "light").await.is_err());
    f.db.close().await;
}

#[tokio::test]
async fn create_decks() {
    let Some(f) = fixture().await else { return };

    let (cv, chat) = f
        .svc
        .create(f.ws, f.user, "  Launch   Plan\n", "ocean")
        .await
        .expect("create");
    assert_eq!(cv.kind, canvas::KIND_DECK);
    assert_eq!(cv.title, "Launch Plan");
    assert_eq!(chat.title, "Launch Plan");
    let sp = f.svc.ensure_space(f.ws, f.user).await.expect("space");
    assert_eq!(chat.space_id, Some(sp.id));
    let ver = f.latest(cv.id).await;
    let d = deck::parse(&ver.body).expect("parse");
    assert_eq!(d.slides.len(), 1);
    assert_eq!(d.theme.name, deck::theme_named("ocean").name);
    assert_eq!(first_slide_title(&ver.body), "Launch Plan");

    // An empty title keeps the default placeholder instead of "Untitled deck".
    let (cv, chat) = f
        .svc
        .create(f.ws, f.user, "   ", "light")
        .await
        .expect("untitled");
    assert_eq!(cv.title, UNTITLED_TITLE);
    assert_eq!(chat.title, UNTITLED_TITLE);
    assert_eq!(first_slide_title(&f.latest(cv.id).await.body), "Title");

    // An invalid title is rejected before anything is created.
    let before = f.deck_count().await;
    assert_invalid(
        f.svc.create(f.ws, f.user, &"z".repeat(201), "light").await,
        "title",
        "200",
    );
    assert_eq!(f.deck_count().await, before);
    f.db.close().await;
}

#[tokio::test]
async fn create_from_starter() {
    let Some(f) = fixture().await else { return };

    let (cv1, _) = f
        .svc
        .create_from_starter(f.ws, f.user, "pitch", "", "dark")
        .await
        .expect("starter 1");
    assert_eq!(cv1.title, "Pitch");
    let v1 = f.latest(cv1.id).await;
    assert_eq!(v1.note, "Started from the Pitch starter");
    let d1 = deck::parse(&v1.body).expect("parse");
    assert_eq!(d1.theme.name, deck::theme_named("dark").name);
    assert!(d1.slides.len() >= 2);
    assert_ne!(first_slide_title(&v1.body), "");

    let (cv2, _) = f
        .svc
        .create_from_starter(f.ws, f.user, "pitch", "", "dark")
        .await
        .expect("starter 2");
    let d2 = deck::parse(&f.latest(cv2.id).await.body).expect("parse");
    assert_ne!(d1.slides[0].id, d2.slides[0].id);
    assert_ne!(d1.slides[0].elements[0].id, d2.slides[0].elements[0].id);

    let (cv, _) = f
        .svc
        .create_from_starter(f.ws, f.user, "retro", "  Sprint 42   Retro ", "forest")
        .await
        .expect("custom");
    assert_eq!(cv.title, "Sprint 42 Retro");
    assert_eq!(
        first_slide_title(&f.latest(cv.id).await.body),
        "Sprint 42 Retro"
    );

    assert_invalid(
        f.svc
            .create_from_starter(f.ws, f.user, "does-not-exist", "Deck", "light")
            .await,
        "starter",
        "starter",
    );
    assert_invalid(
        f.svc
            .create_from_starter(f.ws, f.user, "pitch", &"a".repeat(201), "light")
            .await,
        "title",
        "200",
    );
    f.db.close().await;
}

fn new_asset(f: &Fixture, canvas_id: Uuid, id: &str, key: &str) -> NewAsset {
    NewAsset {
        canvas_id,
        id: id.to_owned(),
        workspace_id: f.ws,
        user_id: f.user,
        blob_key: key.to_owned(),
        mime: "image/png".to_owned(),
        width: 100,
        height: 50,
        size_bytes: 1234,
    }
}

#[tokio::test]
async fn duplicate() {
    let Some(f) = fixture().await else { return };
    let (src, src_chat) = f
        .svc
        .create(f.ws, f.user, "Board Deck", "paper")
        .await
        .expect("create");
    let v1 = f.latest(src.id).await;

    // Save a v2 body so Duplicate is shown to copy the latest version.
    let mut updated = deck::parse(&v1.body).expect("parse");
    updated.slides[0].notes = "Speaker notes in v2".to_owned();
    let v2_body = updated.encode().expect("encode");
    canvas::Service::new(f.pool().clone())
        .patch_with(
            src.session_id,
            src.id,
            v1.seq,
            "add speaker notes",
            &Actor {
                kind: "user".to_owned(),
                id: f.user,
            },
            |_, _| Ok(v2_body.clone()),
        )
        .await
        .expect("save");

    let key = format!("slides/{}/{}/deadbeef", f.ws, f.user);
    f.svc
        .add_asset(new_asset(&f, src.id, "a_logo", &key))
        .await
        .expect("asset");

    let row = f.my_canvas(src.id).await;
    let (dup, dup_chat) = f.svc.duplicate(f.ws, f.user, &row).await.expect("dup");
    assert_ne!(dup.id, src.id);
    assert_ne!(dup_chat.id, src_chat.id);
    assert_eq!(dup.title, "Copy of Board Deck");
    let dv = f.latest(dup.id).await;
    assert_eq!(dv.note, "Copied from Board Deck");
    assert_eq!(dv.body, v2_body);
    let assets: Vec<(String, String)> =
        sqlx::query_as("SELECT id, blob_key FROM deck_assets WHERE canvas_id = $1")
            .bind(dup.id)
            .fetch_all(f.pool())
            .await
            .expect("assets");
    assert_eq!(assets, vec![("a_logo".to_owned(), key)]);

    // A long multibyte "Copy of" title is cut at 200 characters.
    let (long, _) = f
        .svc
        .create(f.ws, f.user, &"🎨".repeat(198), "light")
        .await
        .expect("long");
    let long_row = f.my_canvas(long.id).await;
    let (copy, _) = f
        .svc
        .duplicate(f.ws, f.user, &long_row)
        .await
        .expect("dup long");
    assert_eq!(copy.title.chars().count(), 200);
    assert!(copy.title.starts_with("Copy of 🎨"));

    // A missing source is an error.
    let ghost = MyCanvas {
        id: Uuid::new_v4(),
        kind: "deck".to_owned(),
        title: "Ghost".to_owned(),
        updated_at: Utc::now(),
        reviewed_seq: 0,
        chat_id: Uuid::new_v4(),
        chat_title: String::new(),
    };
    assert!(matches!(
        f.svc.duplicate(f.ws, f.user, &ghost).await,
        Err(AppError::NotFound)
    ));
    f.db.close().await;
}

#[tokio::test]
async fn rename() {
    let Some(f) = fixture().await else { return };
    let (cv, chat) = f
        .svc
        .create(f.ws, f.user, "Initial Deck", "light")
        .await
        .expect("create");
    let row = f.my_canvas(cv.id).await;
    assert_eq!(
        f.svc
            .rename(&row, "  Final   Deck\t")
            .await
            .expect("rename"),
        "Final Deck"
    );
    let reloaded = f.my_canvas(cv.id).await;
    assert_eq!(reloaded.title, "Final Deck");
    let chat_title: String = sqlx::query_scalar("SELECT title FROM chat_sessions WHERE id = $1")
        .bind(chat.id)
        .fetch_one(f.pool())
        .await
        .expect("chat");
    assert_eq!(chat_title, "Initial Deck");

    assert_eq!(
        f.svc.rename(&reloaded, "   ").await.expect("blank"),
        UNTITLED_TITLE
    );
    assert_invalid(
        f.svc.rename(&reloaded, &"x".repeat(201)).await,
        "title",
        "200",
    );
    assert_eq!(f.my_canvas(cv.id).await.title, UNTITLED_TITLE);
    f.db.close().await;
}

#[tokio::test]
async fn add_asset() {
    let Some(f) = fixture().await else { return };
    let (cv, _) = f
        .svc
        .create(f.ws, f.user, "Asset Deck", "light")
        .await
        .expect("create");
    let key = format!("slides/{}/{}/0123456789abcdef", f.ws, f.user);
    let mut p = new_asset(&f, cv.id, "a_hero", &key);
    p.mime = "image/jpeg".to_owned();
    p.width = 1920;
    p.height = 1080;
    p.size_bytes = 42000;
    let row = f.svc.add_asset(p).await.expect("add");
    assert_eq!(row.canvas_id, cv.id);
    assert_eq!(row.id, "a_hero");
    assert_eq!(row.blob_key, key);
    assert_eq!(row.mime, "image/jpeg");
    assert_eq!((row.width, row.height, row.size_bytes), (1920, 1080, 42000));
    let got: String =
        sqlx::query_scalar("SELECT blob_key FROM deck_assets WHERE canvas_id = $1 AND id = $2")
            .bind(cv.id)
            .bind("a_hero")
            .fetch_one(f.pool())
            .await
            .expect("get");
    assert_eq!(got, key);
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
    f.enqueue("slides/due-oldest", now - Duration::hours(3))
        .await;
    f.enqueue("slides/due-second", now - Duration::hours(2))
        .await;
    f.enqueue("slides/not-due", now + Duration::hours(2)).await;

    let del = FakeDeleter::default();
    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 1, &no_stop())
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert!(out.errors.is_empty());
    assert_eq!(*del.deleted.lock().expect("lock"), ["slides/due-oldest"]);
    assert_eq!(*del.buckets.lock().expect("lock"), ["artifacts"]);

    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 10, &no_stop())
        .await
        .expect("pass 2");
    assert_eq!(out.deleted, 1);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "slides/not-due");
    f.db.close().await;
}

#[tokio::test]
async fn sweep_keeps_blobs_another_deck_uses_and_dequeues_them() {
    let Some(f) = fixture().await else { return };
    let (src, _) = f
        .svc
        .create(f.ws, f.user, "Original", "light")
        .await
        .expect("create");
    let key = format!("slides/{}/{}/shared", f.ws, f.user);
    f.svc
        .add_asset(new_asset(&f, src.id, "a_shared", &key))
        .await
        .expect("asset");
    let row = f.my_canvas(src.id).await;
    f.svc.duplicate(f.ws, f.user, &row).await.expect("dup");
    // Deleting the asset queues the key (a trigger), but the copy still holds it.
    sqlx::query("DELETE FROM deck_assets WHERE canvas_id = $1 AND id = $2")
        .bind(src.id)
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
    f.enqueue("slides/fail-key", old).await;
    f.enqueue("slides/ok-key", old + Duration::minutes(1)).await;

    let del = FakeDeleter {
        fail_on: vec!["slides/fail-key".to_owned()],
        ..FakeDeleter::default()
    };
    let cutoff = Utc::now() - Duration::hours(1);
    let out = sweep_blobs(f.pool(), &del, "artifacts", cutoff, 10, &no_stop())
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert_eq!(out.errors.len(), 1);
    assert!(out.errors[0].contains("s3 unavailable"), "{:?}", out.errors);
    assert!(out.errors[0].starts_with("slides/fail-key: "));
    assert_eq!(*del.deleted.lock().expect("lock"), ["slides/ok-key"]);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "slides/fail-key");
    assert!(rem[0].1 > cutoff);
    f.db.close().await;
}

#[tokio::test]
async fn sweep_stops_between_keys() {
    let Some(f) = fixture().await else { return };
    let old = Utc::now() - Duration::hours(2);
    f.enqueue("slides/first", old).await;
    f.enqueue("slides/second", old + Duration::minutes(1)).await;

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let del = FakeDeleter {
        stop_after: Some(("slides/first".to_owned(), stop.clone())),
        ..FakeDeleter::default()
    };
    let out = sweep_blobs(f.pool(), &del, "artifacts", Utc::now(), 10, &stop)
        .await
        .expect("sweep");
    assert_eq!(out.deleted, 1);
    assert_eq!(*del.deleted.lock().expect("lock"), ["slides/first"]);
    let rem = f.queue().await;
    assert_eq!(rem.len(), 1);
    assert_eq!(rem[0].0, "slides/second");
    f.db.close().await;
}
