use super::*;
use crate::linkpreview::tests::{Resp, raster, serve};
use vesper_db::{seed, testdb};

/// A page reached through a redirect is fetched once, stored with its image,
/// and then served from the cache under the redirect, the publisher page and
/// the image URL alike. A cached row without dimensions is backfilled from
/// the stored image without another request.
#[tokio::test]
async fn previews_are_fetched_once_and_cached_under_every_url_they_answer_for() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .unwrap();
    let ws = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap()
        .workspace_id;
    let (base, hits, _task) = serve(|r| match r.path.as_str() {
        "/go" => Resp::redirect(&format!("http://{}/story", r.h("host"))),
        "/story" => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:title" content="A silver gown"><meta property="og:image" content="/img/gown.jpg"></head></html>"#,
        ),
        "/img/gown.jpg" => Resp::bare(&raster(800, 1200, image::ImageFormat::Jpeg)),
        "/profile" => Resp::ok(
            "text/html",
            br#"<title>Cailee Spaeny</title><link rel="apple-touch-icon" href="/45a12.png">"#,
        ),
        "/45a12.png" => Resp::bare(&raster(512, 512, image::ImageFormat::Png)),
        _ => Resp::status(404),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    let svc = Service::new(
        db.pool.clone(),
        Some(blobs),
        "artifacts".into(),
        Arc::new(Fetcher::unguarded(&base)),
    );

    let row = svc.preview(ws, &format!("{base}/go")).await.unwrap();
    assert!(!row.blob_key.is_empty());
    assert_eq!(row.final_url, format!("{base}/story"));
    assert_eq!(row.image_source, format!("{base}/img/gown.jpg"));
    assert_eq!(dimensions(&row), Some((800, 1200)));
    let fetched = hits.lock().unwrap().len();

    for url in ["/go", "/story", "/img/gown.jpg"] {
        let cached = svc.preview(ws, &format!("{base}{url}")).await.unwrap();
        assert_eq!(cached.blob_key, row.blob_key, "{url}");
        assert_eq!(dimensions(&cached), Some((800, 1200)), "{url}");
    }
    assert_eq!(hits.lock().unwrap().len(), fetched, "served from the cache");

    sqlx::query("UPDATE link_previews SET image_width=NULL, image_height=NULL WHERE id=$1")
        .bind(row.id)
        .execute(&db.pool)
        .await
        .unwrap();
    let upgraded = svc.preview(ws, &format!("{base}/go")).await.unwrap();
    assert_eq!(dimensions(&upgraded), Some((800, 1200)));
    let stored: (Option<i32>, Option<i32>) =
        sqlx::query_as("SELECT image_width, image_height FROM link_previews WHERE id=$1")
            .bind(row.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(stored, (Some(800), Some(1200)));
    assert_eq!(hits.lock().unwrap().len(), fetched, "no new request");

    // A large site icon still belongs on the link card. Its filename gives
    // no clue what it is, so the cache must remember how it was declared.
    let card = svc.preview(ws, &format!("{base}/profile")).await.unwrap();
    assert!(!card.blob_key.is_empty());
    assert_eq!(dimensions(&card), Some((512, 512)));
    for url in ["/profile", "/45a12.png"] {
        let cached = svc.preview(ws, &format!("{base}{url}")).await.unwrap();
        assert_eq!(cached.blob_key, card.blob_key);
        assert!(cached.image_is_icon, "{url}");
    }
    db.close().await;
}

/// A preview cached with an AVIF (stored before the fetcher stopped asking
/// for them) shows an empty frame forever unless it is fetched again. It is
/// retried like a preview without an image: at most once a day.
#[tokio::test]
async fn a_cached_image_vesper_cannot_decode_is_fetched_again() {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .unwrap();
    let ws = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap()
        .workspace_id;
    let (base, hits, _task) = serve(|r| match r.path.as_str() {
        "/florence-pugh" => Resp::ok(
            "text/html",
            br#"<title>Florence Pugh</title><meta property="og:image" content="/portrait.jpg">"#,
        ),
        "/portrait.jpg" => Resp::bare(&raster(750, 1125, image::ImageFormat::Jpeg)),
        _ => Resp::status(404),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    let svc = Service::new(
        db.pool.clone(),
        Some(blobs),
        "artifacts".into(),
        Arc::new(Fetcher::unguarded(&base)),
    );
    let url = format!("{base}/florence-pugh");
    let stuck = |age: &'static str| {
        sqlx::query(
            "INSERT INTO link_previews (workspace_id, url, kind, title, blob_key, image_type, fetched_at) \
             VALUES ($1, $2, 'site', 'Florence Pugh', 'link-previews/stale', 'image/avif', now() - $3::interval) \
             ON CONFLICT (workspace_id, url) DO UPDATE SET blob_key = EXCLUDED.blob_key, \
               image_type = EXCLUDED.image_type, fetched_at = EXCLUDED.fetched_at",
        )
        .bind(ws)
        .bind(url.clone())
        .bind(age)
    };

    // Fetched within the day: kept, so a page that only offers AVIF isn't
    // fetched on every request.
    stuck("1 hour").execute(&db.pool).await.unwrap();
    let cached = svc.preview(ws, &url).await.unwrap();
    assert_eq!(cached.image_type, "image/avif");
    assert_eq!(hits.lock().unwrap().len(), 0);

    stuck("2 days").execute(&db.pool).await.unwrap();
    let row = svc.preview(ws, &url).await.unwrap();
    assert_eq!(row.image_type, "image/jpeg");
    assert_eq!(dimensions(&row), Some((750, 1125)));
    assert!(row.image_source.ends_with("/portrait.jpg"));
    db.close().await;
}
