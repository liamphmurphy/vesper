use super::*;
use crate::linkpreview::tests::{Resp, raster, serve};
use serde_json::json;
use vesper_db::{seed, testdb};
use vesper_proto::photos::Intent;

/// A smooth pattern in normalized coordinates, so the same `phase` at any
/// size is a resized copy of one photo and another phase is another photo.
fn jpeg(w: u32, h: u32, phase: f32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let u = x as f32 / w.max(1) as f32;
        let v = y as f32 / h.max(1) as f32;
        let a = ((u * 12.0 + phase).sin() + (v * 9.0 + phase * 0.5).cos()) * 60.0 + 128.0;
        let b = ((u * 7.0 - phase).cos() * 50.0) + 120.0;
        image::Rgb([a as u8, b as u8, (v * 200.0) as u8])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

#[test]
fn fingerprints_survive_reencoding_and_differ_between_photos() {
    let a = fingerprints(&jpeg(640, 480, 0.0));
    assert!(!a.is_empty());
    assert!(
        fingerprints(&raster(320, 240, image::ImageFormat::Png)).is_empty(),
        "a flat tile has no structure to identify"
    );
    let copy = Seen {
        source: "b".into(),
        pixels: 1,
        hashes: fingerprints(&jpeg(320, 240, 0.0)),
    };
    let original = Seen {
        source: "a".into(),
        pixels: 2,
        hashes: a,
    };
    assert!(original.matches(&copy), "a resized copy is the same photo");
    let other = Seen {
        source: "c".into(),
        pixels: 3,
        hashes: fingerprints(&jpeg(640, 480, 2.0)),
    };
    assert!(!original.matches(&other), "a different photo is not");
}

#[test]
fn captions_history_and_keys() {
    assert_eq!(
        commons_caption("Alex_Rivera_at_the_2024_gala_(cropped).jpg"),
        "Alex Rivera at the 2024 gala"
    );
    assert_eq!(commons_caption("Plain.jpeg"), "Plain");
    assert_eq!(
        series_name("Alex_Rivera_gala_2025_07_(edited).jpg"),
        "Alex Rivera gala 2025"
    );
    assert_eq!(
        series_name("Alex_Rivera_gala_2025.jpg"),
        "Alex Rivera gala 2025"
    );
    assert_eq!(page_id("https://a.example/x/#top"), "https://a.example/x");
    let stored = json!({"v":1,"items":[{"preview_id":Uuid::nil(),"image_url":"/i","page_url":"p","caption":"c","source":"s","width":1,"height":2,"seen":{"source":"p","pixels":2,"hashes":[7]}}]});
    let history = Resolved::history(&[stored, json!("not a payload")]);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].hashes, [7]);
    let subject = Subject::from_question("Tell me about Alex Rivera from Smosh").unwrap();
    assert_eq!(portrait_key(&subject), "commons:v1:Alex Rivera:Smosh");
}

struct Env {
    db: testdb::TestDb,
    svc: Service,
    ws: Uuid,
    base: String,
    _dir: tempfile::TempDir,
    _task: tokio::task::JoinHandle<()>,
}

/// A publisher with two articles about Alex Rivera (one behind a redirect),
/// an unrelated article, and a Commons API with two licensed files.
async fn setup() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    seed::run(&db.pool, &seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("test-hash".to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&db.pool)
        .await
        .unwrap()
        .unwrap();
    let (base, _, task) = serve(|r| match r.path.as_str() {
        "/redirect/gown" => {
            Resp::redirect(&format!("http://{}/alex-rivera-gala-gown", r.h("host")))
        }
        "/alex-rivera-gala-gown" => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:title" content="Alex Rivera wore a silver gown to the gala"><meta property="og:image" content="/img/gown.jpg"></head></html>"#,
        ),
        "/alex-rivera-premiere" => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:title" content="Alex Rivera at the premiere"><meta property="og:description" content="A green dress"><meta property="og:image" content="/img/premiere.jpg"></head></html>"#,
        ),
        "/other" => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:title" content="Sam Reed in a red dress"><meta property="og:image" content="/img/other.jpg"></head></html>"#,
        ),
        "/img/gown.jpg" => Resp::bare(&jpeg(800, 1200, 0.0)),
        "/img/premiere.jpg" => Resp::bare(&jpeg(1200, 800, 1.0)),
        "/img/other.jpg" => Resp::bare(&jpeg(900, 900, 2.0)),
        "/thumb/commons.jpg" => Resp::bare(&jpeg(1280, 853, 3.0)),
        // CirrusSearch sheds load inside a 200 reply, not with a status.
        "/w/api.php" if r.query.contains("busy") => Resp::ok(
            "application/json",
            br#"{"error":{"code":"cirrussearch-too-busy-error","info":"Search is currently too busy. Please try again later."}}"#,
        ),
        "/w/api.php" => {
            let info = |thumb: &str| {
                json!({
                    "mime": "image/jpeg", "thumburl": thumb, "thumbwidth": 1280, "thumbheight": 853,
                    "descriptionurl": "https://commons.wikimedia.org/wiki/File:Alex_Rivera_gala.jpg",
                    "extmetadata": {
                        "LicenseShortName": {"value": "CC BY-SA 4.0"},
                        "LicenseUrl": {"value": "https://creativecommons.org/licenses/by-sa/4.0/"},
                        "Artist": {"value": "Ana"},
                        "ImageDescription": {"value": "Alex Rivera at the gala"},
                        "Categories": {"value": "Women wearing gray dresses|Black boots"}
                    }
                })
            };
            let host = format!("http://{}", r.h("host"));
            let doc = json!({"query":{"pages":[
                {"title":"File:Alex_Rivera_gala.jpg","index":0,"imageinfo":[info(&format!("{host}/thumb/commons.jpg"))]},
                {"title":"File:Sam_Reed_gala.jpg","index":1,"imageinfo":[info(&format!("{host}/thumb/commons.jpg"))]}
            ]}});
            Resp::ok("application/json", doc.to_string().as_bytes())
        }
        _ => Resp::status(404),
    })
    .await;
    // The loopback address is one of the hosts the plan treats as noise, so
    // the publisher is reached through the wildcard address instead.
    let base = base.replace("127.0.0.1", "0.0.0.0");
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    let svc = Service::new(
        db.pool.clone(),
        Some(blobs),
        "artifacts".into(),
        Arc::new(Fetcher::unguarded(&base)),
    );
    Some(Env {
        ws: me.workspace_id,
        svc,
        db,
        base,
        _dir: dir,
        _task: task,
    })
}

fn request(e: &Env, plan: Plan, urls: &[&str], history: Vec<Seen>) -> Request {
    Request {
        workspace_id: e.ws,
        search: plan.search_query(),
        plan,
        subject: None,
        candidates: urls
            .iter()
            .map(|u| Candidate {
                preview_id: None,
                url: format!("{}{u}", e.base),
                caption: None,
            })
            .collect(),
        history,
        keep_order: false,
        budget: Duration::from_secs(10),
    }
}

#[tokio::test]
async fn resolves_cited_pages_and_commons_in_parallel_and_skips_repeats() {
    let Some(e) = setup().await else { return };
    let plan = Plan::requested("Alex Rivera", Intent::Outfits, "gala", 6);
    let first = e
        .svc
        .resolve(request(
            &e,
            plan.clone(),
            &[
                "/redirect/gown",
                "/other",
                "/alex-rivera-premiere",
                "/missing",
            ],
            vec![],
        ))
        .await
        .unwrap();
    let pages: Vec<&str> = first.items.iter().map(|p| p.page_url.as_str()).collect();
    assert!(
        pages.contains(&format!("{}/alex-rivera-gala-gown", e.base).as_str()),
        "the redirect resolves to the publisher: {pages:?}"
    );
    assert!(
        pages.contains(&"https://commons.wikimedia.org/wiki/File:Alex_Rivera_gala.jpg"),
        "the licensed Commons match is included: {pages:?}"
    );
    assert!(
        !pages.iter().any(|p| p.contains("/other")),
        "someone else's dress is rejected: {pages:?}"
    );
    assert!(
        !pages.iter().any(|p| p.contains("/alex-rivera-premiere")),
        "the premiere is not the gala: {pages:?}"
    );
    let gown = first
        .items
        .iter()
        .find(|p| p.page_url.ends_with("/alex-rivera-gala-gown"))
        .unwrap();
    assert_eq!((gown.width, gown.height), (800, 1200));
    assert_eq!(gown.image_source, format!("{}/img/gown.jpg", e.base));
    assert!(
        !gown.seen.hashes.is_empty(),
        "stored photos carry fingerprints"
    );
    let commons = first
        .items
        .iter()
        .find(|p| p.page_url.contains("commons"))
        .unwrap();
    assert_eq!(commons.source, "Ana · Wikimedia Commons · CC BY-SA 4.0");
    assert_eq!(commons.caption, "Alex Rivera gala");
    let element = crate::composition::image_element(&commons.page_url, "Alex Rivera").unwrap();
    let urls = crate::linkpreview::previewable(&format!("```ui\n{element}\n```"));
    assert_eq!(urls.len(), 1);
    let cached = e.svc.preview(e.ws, &urls[0].url).await.unwrap();
    assert!(!cached.blob_key.is_empty());
    assert_eq!(cached.image_source, commons.image_source);

    // Replaying a tool gallery at settlement must keep the photo even
    // though only a Commons category identifies the dress.
    let mut replay = request(&e, plan.clone(), &[], vec![]);
    replay.search = None;
    replay.candidates.push(Candidate {
        preview_id: Some(commons.preview_id),
        url: commons.page_url.clone(),
        caption: Some(commons.caption.clone()),
    });
    let settled = e.svc.resolve(replay).await.unwrap();
    assert_eq!(settled.items.as_slice(), std::slice::from_ref(commons));

    // The publisher's final page and the image itself are cached under their
    // own URLs, so a gallery naming them costs no second download.
    let aliased: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM link_previews WHERE workspace_id=$1 AND url = ANY($2)",
    )
    .bind(e.ws)
    .bind(vec![
        format!("{}/alex-rivera-gala-gown", e.base),
        format!("{}/img/gown.jpg", e.base),
        format!("{}/thumb/commons.jpg", e.base),
    ])
    .fetch_one(&e.db.pool)
    .await
    .unwrap();
    assert_eq!(aliased, 3);

    // A later turn that already showed the gown gets the rest.
    let history = Resolved::history(&[serde_json::to_value(&first).unwrap()]);
    let again = e
        .svc
        .resolve(request(&e, plan.clone(), &["/redirect/gown"], history))
        .await
        .unwrap();
    assert!(
        again
            .items
            .iter()
            .all(|p| !p.page_url.ends_with("/alex-rivera-gala-gown")),
        "{again:?}"
    );
    // The same picture under another size is still the same picture.
    let resized = Seen {
        source: "elsewhere".into(),
        pixels: 1,
        hashes: fingerprints(&jpeg(400, 600, 0.0)),
    };
    let dedup = e
        .svc
        .resolve(request(&e, plan, &["/redirect/gown"], vec![resized]))
        .await
        .unwrap();
    assert!(
        dedup
            .items
            .iter()
            .all(|p| !p.page_url.ends_with("/alex-rivera-gala-gown"))
    );

    // Nothing wanted, nothing fetched.
    let none = e
        .svc
        .resolve(request(
            &e,
            Plan::new("Is she married?", None, Some("Alex Rivera"), false),
            &["/redirect/gown"],
            vec![],
        ))
        .await
        .unwrap();
    assert!(none.items.is_empty());
    e.db.close().await;
}

// Commons answered "too busy" to both searches for a singer one evening, and
// the stored result looked identical to a search that found nothing.
#[tokio::test]
async fn a_busy_commons_search_is_an_outage_not_an_empty_match() {
    let Some(e) = setup().await else { return };
    let plan = Plan::requested("Alex Busy", Intent::Photos, "", 6);
    assert_eq!(plan.search_query().as_deref(), Some("alex busy"));
    let out = e.svc.resolve(request(&e, plan, &[], vec![])).await.unwrap();
    assert!(out.items.is_empty() && out.unavailable, "{out:?}");
    assert_eq!(
        serde_json::to_value(&out).unwrap()["unavailable"],
        json!(true),
        "the outage is stored with the decision"
    );
    let fine = Plan::requested("Alex Rivera", Intent::Outfits, "gala", 6);
    let out = e.svc.resolve(request(&e, fine, &[], vec![])).await.unwrap();
    assert!(!out.items.is_empty() && !out.unavailable, "{out:?}");
    assert!(
        serde_json::to_value(&out)
            .unwrap()
            .get("unavailable")
            .is_none(),
        "a search that answered keeps the payload unchanged"
    );
    e.db.close().await;
}

#[tokio::test]
async fn slow_sources_are_left_out_within_the_budget() {
    let Some(e) = setup().await else { return };
    let plan = Plan::requested("Alex Rivera", Intent::Outfits, "gala", 6);
    let mut req = request(&e, plan, &["/redirect/gown"], vec![]);
    req.budget = Duration::from_millis(1);
    let started = std::time::Instant::now();
    let out = e.svc.resolve(req).await.unwrap();
    assert!(out.items.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5));
    e.db.close().await;
}

#[test]
fn similar_framing_is_deferred_but_not_discarded_as_an_exact_copy() {
    let a = Seen {
        source: "a".into(),
        pixels: 1,
        hashes: vec![0xaaaaffff],
    };
    let b = Seen {
        source: "b".into(),
        pixels: 2,
        hashes: vec![0xaaaaff00],
    };
    assert!(!a.matches(&b));
    assert!(similar_composition(&a, &b));
    assert!(!similar_composition(
        &a,
        &Seen {
            hashes: vec![0x55550000],
            ..b
        }
    ));
}
