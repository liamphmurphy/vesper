//! Tests for link previews: the public-address guard, redirects and metadata
//! extraction.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

fn rec(url: &str, note: &str) -> Recommendation {
    Recommendation {
        url: url.to_string(),
        note: note.to_string(),
    }
}

#[test]
fn recommended_reads_only_real_fences() {
    let md = [
        "Try these:",
        "```recommend",
        "https://a.example/x",
        "Why.",
        "```",
        "~~~ recommend",
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "~~~",
        "```recommend",
        "https://a.example/x",
        "```",
        "```recommend",
        "ftp://a.example",
        "```",
        "```recommend",
        "https://u:p@a.example",
        "```",
        "````md",
        "```recommend",
        "https://quoted.example",
        "```",
        "````",
        "```go",
        "https://code.example",
        "```",
        "```recommend",
        "https://unclosed.example",
    ]
    .join("\n");
    assert_eq!(
        recommended(&md),
        vec![
            rec("https://a.example/x", "Why."),
            rec("https://www.youtube.com/watch?v=dQw4w9WgXcQ", ""),
        ]
    );
    let many: String = "abcdef"
        .chars()
        .map(|c| format!("```recommend\nhttps://{c}.example\n```\n"))
        .collect();
    assert_eq!(recommended(&many).len(), MAX_PER_MESSAGE);
}

#[test]
fn public_refuses_internal_addresses() {
    for a in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "fc00::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "64:ff9b::a00:1",
        "2002:a00:1::",
        "224.0.0.1",
    ] {
        assert!(!public(a.parse().unwrap()), "{a} allowed");
    }
    for a in ["93.184.216.34", "2606:4700:4700::1111"] {
        assert!(public(a.parse().unwrap()), "{a} refused");
    }
}

#[tokio::test]
async fn default_client_cannot_reach_local_servers() {
    let (base, hits, _srv) = serve(|_| Resp::ok("text/html", b"<title>x</title>")).await;
    let p = Fetcher::new().unwrap().fetch(&format!("{base}/")).await;
    assert!(p.title.is_empty(), "{p:?}");
    assert_eq!(hits.lock().unwrap().len(), 0, "reached local server");
    let ip: IpAddr = "93.184.216.34".parse().unwrap();
    assert!(guard_addr(Some(ip), 22).is_err(), "port 22 allowed");
    assert!(guard_addr(Some(ip), 443).is_ok());
}

#[test]
fn redirect_to_unusable_url_stops() {
    assert!(check_redirect("ftp://a.example/", 0).is_err());
    assert!(check_redirect("https://a.example/", MAX_REDIRECTS).is_err());
    assert!(check_redirect("https://a.example/", 1).is_ok());
}

// --- a tiny HTTP server standing in for httptest ---

pub(crate) struct Req {
    pub(crate) path: String,
    pub(crate) query: String,
    pub(crate) headers: HashMap<String, String>,
}

impl Req {
    pub(crate) fn h(&self, k: &str) -> &str {
        self.headers.get(k).map_or("", String::as_str)
    }
}

pub(crate) struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    pub(crate) fn ok(ct: &str, body: &[u8]) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".into(), ct.into())],
            body: body.to_vec(),
        }
    }
    pub(crate) fn bare(body: &[u8]) -> Self {
        Self {
            status: 200,
            headers: vec![],
            body: body.to_vec(),
        }
    }
    pub(crate) fn status(status: u16) -> Self {
        Self {
            status,
            headers: vec![],
            body: vec![],
        }
    }
    pub(crate) fn redirect(to: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".into(), to.into())],
            body: vec![],
        }
    }
}

type Hits = Arc<Mutex<Vec<String>>>;

pub(crate) async fn serve<F>(handler: F) -> (String, Hits, tokio::task::JoinHandle<()>)
where
    F: Fn(Req) -> Resp + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let hits: Hits = Arc::default();
    let handler = Arc::new(handler);
    let h2 = hits.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            let hits = h2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let mut lines = text.split("\r\n");
                let first = lines.next().unwrap_or("");
                let target = first.split(' ').nth(1).unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let mut headers = HashMap::new();
                for l in lines {
                    if let Some((k, v)) = l.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                hits.lock().unwrap().push(target.to_string());
                let resp = handler(Req {
                    path: path.to_string(),
                    query: query.to_string(),
                    headers,
                });
                let mut out = format!("HTTP/1.1 {} X\r\n", resp.status);
                for (k, v) in &resp.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    resp.body.len()
                ));
                let _ = sock.write_all(out.as_bytes()).await;
                let _ = sock.write_all(&resp.body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), hits, task)
}

fn png() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend(std::iter::repeat_n(0u8, 32));
    v
}

fn avif() -> Vec<u8> {
    let mut v = vec![0, 0, 0, 0x1c];
    v.extend_from_slice(b"ftypmif1");
    v.extend_from_slice(&[0, 0, 0, 0]);
    v.extend_from_slice(b"mif1avifmiaf");
    v
}

async fn fetcher<F>(h: F) -> (Fetcher, String, tokio::task::JoinHandle<()>)
where
    F: Fn(Req) -> Resp + Send + Sync + 'static,
{
    let (base, _, task) = serve(h).await;
    (Fetcher::unguarded(&base), base, task)
}

#[tokio::test]
async fn site_reads_metadata_and_resolves_its_image() {
    let (f, base, _t) = fetcher(|r| {
        if r.path == "/img.png" {
            return Resp::bare(&png());
        }
        Resp::ok(
            "text/html; charset=utf-8",
            br#"<html><head><title>Fallback</title><meta property="og:title" content=" Quiet
		 routes "><meta name="description" content="Plain"><meta property="og:description" content="Best"><meta property="og:site_name" content="Atlas"><meta property="og:image" content="/img.png"></head><body><meta property="og:title" content="late"></body></html>"#,
        )
    })
    .await;
    let p = f.fetch(&format!("{base}/page")).await;
    assert_eq!(p.kind, KIND_SITE);
    assert_eq!(p.title, "Quiet routes");
    assert_eq!(p.description, "Best");
    assert_eq!(p.site, "Atlas");
    assert_eq!(p.image_type, "image/png");
    assert!(p.image.is_some_and(|i| !i.is_empty()));
}

#[tokio::test]
async fn site_falls_back_and_refuses_non_images() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/evil.svg" => Resp::ok(
            "image/png",
            br#"<svg xmlns="http://www.w3.org/2000/svg"><script>1</script></svg>"#,
        ),
        "/file" => Resp::ok("application/pdf", b"%PDF"),
        "/gone" => Resp::status(404),
        _ => Resp::ok(
            "text/html",
            br#"<title>Just a <b>title</title><meta property="og:image" content="/evil.svg">"#,
        ),
    })
    .await;
    let p = f.fetch(&format!("{base}/")).await;
    assert!(!p.title.is_empty() && p.image.is_none(), "{p:?}");
    assert!(f.fetch(&format!("{base}/file")).await.title.is_empty());
    assert!(f.fetch(&format!("{base}/gone")).await.title.is_empty());
}

#[tokio::test]
async fn oversized_image_is_dropped() {
    let (f, base, _t) = fetcher(|_| {
        let mut b = png();
        b.extend(vec![0u8; MAX_IMAGE_BYTES]);
        Resp::bare(&b)
    })
    .await;
    let mut jar = CookieJar::default();
    assert!(
        f.image(&mut jar, &format!("{base}/big.png"), "")
            .await
            .is_none(),
        "kept oversized image"
    );
}

#[tokio::test]
async fn video_uses_oembed() {
    let base_cell: Arc<Mutex<String>> = Arc::default();
    let seen = base_cell.clone();
    let (f, base, _t) = fetcher(move |r| {
        if r.path == "/thumb.jpg" {
            return Resp::bare(&png());
        }
        assert_eq!(r.path, "/oembed");
        assert!(
            r.query
                .contains("url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ"),
            "request {}",
            r.query
        );
        let b = seen.lock().unwrap().clone();
        Resp::bare(
            format!(r#"{{"title":"A talk","author_name":"Lab","thumbnail_url":"{b}/thumb.jpg"}}"#)
                .as_bytes(),
        )
    })
    .await;
    *base_cell.lock().unwrap() = base;
    let p = f.fetch("https://youtu.be/dQw4w9WgXcQ?t=4").await;
    assert_eq!(p.kind, KIND_VIDEO);
    assert_eq!(p.video_id, "dQw4w9WgXcQ");
    assert_eq!(p.title, "A talk");
    assert_eq!(p.site, "Lab");
    assert!(p.image.is_some());
}

#[tokio::test]
async fn fetch_direct_raster_image_and_reject_svg() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/photo.png" => Resp::ok("image/png", &png()),
        _ => Resp::ok(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
        ),
    })
    .await;
    let p = f.fetch(&format!("{base}/photo.png")).await;
    assert_eq!(p.kind, KIND_IMAGE);
    assert_eq!(p.image_type, "image/png");
    assert!(p.image.is_some_and(|i| !i.is_empty()));
    let bad = f.fetch(&format!("{base}/bad.svg")).await;
    assert!(bad.image.is_none() && bad.kind != KIND_IMAGE, "{bad:?}");
}

#[tokio::test]
async fn site_retries_with_browser_ua_on_403_and_sends_image_referer() {
    let page_uas: Arc<Mutex<Vec<String>>> = Arc::default();
    let img: Arc<Mutex<(String, String)>> = Arc::default();
    let (uas, imgc) = (page_uas.clone(), img.clone());
    let (f, base, _t) = fetcher(move |r| match r.path.as_str() {
        "/product" => {
            uas.lock().unwrap().push(r.h("user-agent").to_string());
            if r.h("user-agent").contains("VesperBot") {
                return Resp::status(403);
            }
            Resp::ok(
                "text/html",
                br#"<html><head><title>Widget</title><meta property="og:image" content="/cdn/widget.png"></head></html>"#,
            )
        }
        "/cdn/widget.png" => {
            *imgc.lock().unwrap() = (r.h("referer").to_string(), r.h("accept").to_string());
            if r.h("referer").is_empty() {
                return Resp::status(403);
            }
            Resp::ok("image/png", &png())
        }
        _ => Resp::status(404),
    })
    .await;
    let p = f.fetch(&format!("{base}/product")).await;
    assert_eq!(p.title, "Widget", "{p:?}");
    assert_eq!(p.image_type, "image/png");
    assert!(p.image.is_some_and(|i| !i.is_empty()));
    let (referer, accept) = img.lock().unwrap().clone();
    assert_eq!(page_uas.lock().unwrap().len(), 2);
    assert!(accept.contains("image/webp"));
    assert_eq!(referer, format!("{base}/product"));
}

/// Hearst's CDN serves AVIF whenever the Accept header lists it, whatever
/// its q-value, and neither the server nor GPUI can decode AVIF: the
/// Florence Pugh portrait on biography.com came back as an empty frame.
#[tokio::test]
async fn page_images_are_requested_and_kept_only_in_decodable_formats() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/negotiated.jpg" if r.h("accept").contains("image/avif") => {
            Resp::ok("image/avif", &avif())
        }
        "/negotiated.jpg" => Resp::ok("image/png", &png()),
        "/only.avif" => Resp::ok("image/avif", &avif()),
        "/fallback.png" => Resp::ok("image/png", &png()),
        "/negotiating" => Resp::ok(
            "text/html",
            br#"<title>Florence Pugh</title><meta property="og:image" content="/negotiated.jpg">"#,
        ),
        _ => Resp::ok(
            "text/html",
            br#"<title>Florence Pugh</title><meta property="og:image" content="/only.avif"><meta name="twitter:image" content="/fallback.png">"#,
        ),
    })
    .await;
    let p = f.fetch(&format!("{base}/negotiating")).await;
    assert_eq!(p.image_type, "image/png", "{p:?}");
    // A server that sends AVIF anyway loses its turn to the page's next image.
    let p = f.fetch(&format!("{base}/avif-only")).await;
    assert_eq!(p.image_type, "image/png", "{p:?}");
    assert!(p.image_url.ends_with("/fallback.png"), "{p:?}");
}

#[tokio::test]
async fn fetch_direct_avif_image_and_reject_mp4() {
    let mut mp4 = vec![0, 0, 0, 0x14];
    mp4.extend_from_slice(b"ftypisom");
    mp4.extend_from_slice(&[0, 0, 2, 0]);
    mp4.extend_from_slice(b"isom");
    let (f, base, _t) = fetcher(move |r| match r.path.as_str() {
        "/photo.avif" => Resp::bare(&avif()),
        _ => Resp::bare(&mp4),
    })
    .await;
    let p = f.fetch(&format!("{base}/photo.avif")).await;
    assert!(p.kind == KIND_IMAGE && p.image_type == "image/avif" && p.image.is_some());
    let p = f.fetch(&format!("{base}/clip.mp4")).await;
    assert!(p.image.is_none() && p.kind != KIND_IMAGE, "{p:?}");
}

#[tokio::test]
async fn site_extracts_json_ld_product_image_in_body() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/prod.png" => Resp::bare(&png()),
        "/logo.svg" => Resp::bare(br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#),
        _ => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:image" content="/logo.svg"></head><body><script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"Organization","name":"Shop"},{"@type":"Product","name":"Mechanical Keyboard","description":"Tactile switches","image":[{"@type":"ImageObject","url":"/prod.png"}]}]}</script></body></html>"#,
        ),
    })
    .await;
    let p = f.fetch(&format!("{base}/item")).await;
    assert_eq!(p.title, "Mechanical Keyboard", "{p:?}");
    assert_eq!(p.description, "Tactile switches");
    assert_eq!(p.image_type, "image/png");
    assert!(p.image.is_some_and(|i| !i.is_empty()));
}

#[tokio::test]
async fn a_profile_photo_takes_precedence_over_publisher_art_on_the_same_page() {
    let (base, hits, _t) = serve(|r| match r.path.as_str() {
        "/profile" => Resp::ok(
            "text/html",
            br#"<title>Cailee Spaeny</title>
                <meta property="og:site_name" content="Golden Globes">
                <meta property="og:image:secure_url" content="/golden-globes-logo.png">
                <meta property="og:image" content="/Golden-Globes-800x800.jpg">
                <meta name="twitter:image" content="/45a12.png">
                <link rel="icon" href="./45a12.png">
                <script type="application/ld+json">{"@type":"Person","image":"/portrait.jpg"}</script>"#,
        ),
        _ => Resp::bare(&png()),
    })
    .await;
    let p = Fetcher::unguarded(&base)
        .fetch(&format!("{base}/profile"))
        .await;
    assert_eq!(p.image_url, format!("{base}/portrait.jpg"));
    assert!(!p.image_is_icon);
    assert_eq!(*hits.lock().unwrap(), ["/profile", "/portrait.jpg"]);
}

#[tokio::test]
async fn publisher_art_still_works_as_a_link_card_if_the_photo_fails() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/profile" => Resp::ok(
            "text/html",
            br#"<meta property="og:image" content="/og-default.jpg">
                <meta name="twitter:image" content="/portrait.jpg">"#,
        ),
        "/portrait.jpg" => Resp::status(404),
        _ => Resp::bare(&png()),
    })
    .await;
    let p = f.fetch(&format!("{base}/profile")).await;
    assert_eq!(p.image_url, format!("{base}/og-default.jpg"));
}

#[tokio::test]
async fn site_falls_back_across_image_candidates_and_without_title() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/missing.png" => Resp::status(404),
        "/logo.svg" => Resp::bare(br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#),
        "/real.png" => Resp::bare(&png()),
        _ => Resp::ok(
            "text/html",
            br#"<html><head><meta property="og:image" content="/missing.png"><meta name="twitter:image:src" content="/logo.svg"><link rel="image_src" href="/real.png"></head></html>"#,
        ),
    })
    .await;
    let p = f.fetch(&format!("{base}/no-title")).await;
    assert!(p.image_type == "image/png" && p.image.is_some(), "{p:?}");
}

#[tokio::test]
async fn site_cross_host_redirect_uses_final_url_and_ephemeral_cookies() {
    let img_seen: Arc<Mutex<(String, String)>> = Arc::default();
    let second: Arc<Mutex<String>> = Arc::default();
    let (iseen, sec) = (img_seen.clone(), second.clone());
    let (store, _, _t1) = serve(move |r| {
        let cookie = r.h("cookie").to_string();
        let has_sid = cookie.contains("sid=ok");
        match r.path.as_str() {
            "/gate" => {
                let mut resp = Resp::redirect("/products/brewer");
                resp.headers
                    .push(("Set-Cookie".into(), "sid=ok; Path=/".into()));
                resp
            }
            "/products/brewer" if !has_sid => Resp::redirect("/gate"),
            "/products/brewer" => Resp::ok(
                "text/html",
                br#"<html><head><title>Brewer</title><meta property="og:image" content="/img/brewer.png"></head></html>"#,
            ),
            "/img/brewer.png" => {
                *iseen.lock().unwrap() = (r.h("referer").to_string(), cookie);
                if r.h("referer").is_empty() || !has_sid {
                    return Resp::status(403);
                }
                Resp::bare(&png())
            }
            "/check-cookie" => {
                *sec.lock().unwrap() = cookie;
                Resp::ok("text/html", b"<html><head><title>Fresh</title></head></html>")
            }
            _ => Resp::status(404),
        }
    })
    .await;
    let store2 = store.clone();
    let (redir, _, _t2) = serve(move |_| Resp::redirect(&format!("{store2}/gate"))).await;
    let f = Fetcher::unguarded(&store);
    let p = f
        .fetch(&format!("{redir}/grounding-api-redirect/abc"))
        .await;
    assert!(
        p.title == "Brewer" && p.image_type == "image/png" && p.image.is_some(),
        "{p:?}"
    );
    assert_eq!(
        img_seen.lock().unwrap().0,
        format!("{store}/products/brewer")
    );
    let want_host = store
        .trim_start_matches("http://")
        .split(':')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(p.site, want_host);
    f.fetch(&format!("{store}/check-cookie")).await;
    assert_eq!(*second.lock().unwrap(), "", "cookie leaked across fetches");
    assert_eq!(p.final_url, format!("{store}/products/brewer"));
}

/// A real raster of the given size, so header parsing has something to read.
pub(crate) fn raster(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(w, h, image::Rgb([90, 120, 200]))
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

#[tokio::test]
async fn previews_record_the_image_size_and_the_page_actually_read() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/go" => Resp::redirect("/story"),
        "/story" => Resp::ok(
            "text/html",
            br#"<html><head><title>Story</title><meta property="og:image" content="/hero.png"></head></html>"#,
        ),
        "/hero.png" => Resp::bare(&raster(640, 360, image::ImageFormat::Png)),
        "/direct.jpg" => Resp::bare(&raster(300, 500, image::ImageFormat::Jpeg)),
        _ => Resp::status(404),
    })
    .await;
    let p = f.fetch(&format!("{base}/go")).await;
    assert_eq!(p.final_url, format!("{base}/story"));
    assert_eq!(p.dimensions, Some((640, 360)));
    let direct = f.fetch(&format!("{base}/direct.jpg")).await;
    assert_eq!(direct.kind, KIND_IMAGE);
    assert_eq!(direct.dimensions, Some((300, 500)));
    assert_eq!(direct.final_url, format!("{base}/direct.jpg"));
    let gone = f.fetch(&format!("{base}/missing")).await;
    assert!(gone.final_url.is_empty() && gone.dimensions.is_none());
}

#[tokio::test]
async fn site_parses_json_ld_past_one_mib() {
    let padding = "<div>padding</div>".repeat(70000);
    let (f, base, _t) = fetcher(move |r| {
        if r.path == "/big.png" {
            return Resp::bare(&png());
        }
        Resp::ok(
            "text/html",
            format!(r#"<html><head></head><body>{padding}<script type="application/ld+json">{{"@type":"Product","name":"Big Page Brewer","image":"/big.png"}}</script></body></html>"#).as_bytes(),
        )
    })
    .await;
    let p = f.fetch(&format!("{base}/heavy")).await;
    assert!(
        p.title == "Big Page Brewer" && p.image_type == "image/png" && p.image.is_some(),
        "title={:?} type={:?}",
        p.title,
        p.image_type
    );
}

#[test]
fn previewable_extracts_gallery_product_and_sources_with_cap() {
    let md = [
        "Check these out:",
        "```gallery",
        r#"{"title":"Photos","items":[{"image":"https://cdn.example/a.jpg","url":"https://news.example/a","caption":"First"},{"image":"ftp://bad.example/x.jpg"}]}"#,
        "```",
        "```product",
        r#"{"title":"Gear","items":[{"name":"Keyboard","url":"https://shop.example/kb","image":"https://cdn.example/kb.png","price":"$149"}]}"#,
        "```",
        "````md",
        "```gallery",
        r#"{"items":[{"image":"https://nested.example/ignore.png"}]}"#,
        "```",
        "````",
        "",
        "Sources:",
        "1. [Review](https://review.example/kb)",
        "2. [[Internal Wiki Page]]",
        "3. https://bare.example/spec.",
    ]
    .join("\n");
    let urls: Vec<String> = previewable(&md).into_iter().map(|r| r.url).collect();
    assert_eq!(
        urls,
        vec![
            "https://cdn.example/a.jpg",
            "https://news.example/a",
            "https://cdn.example/kb.png",
            "https://shop.example/kb",
            "https://review.example/kb",
            "https://bare.example/spec",
        ]
    );

    let mut many = String::from("```gallery\n{\"items\":[");
    for i in 0..MAX_PREVIEW_URLS_PER_MESSAGE + 8 {
        if i > 0 {
            many.push(',');
        }
        many.push_str(&format!(r#"{{"image":"https://img{i}.example/x.png"}}"#));
    }
    many.push_str("]}\n```\n");
    assert_eq!(previewable(&many).len(), MAX_PREVIEW_URLS_PER_MESSAGE);
}

#[test]
fn previewable_extracts_briefing_and_hero_urls() {
    let md = [
        "```briefing",
        r#"{"title":"Today","items":[{"headline":"Lead","url":"https://news.example/lead","image":"https://cdn.example/lead.jpg"},{"headline":"Second","link":"https://news.example/second","image":"3F2504E0-4F89-11D3-9A0C-0305E82C3301"}]}"#,
        "```",
        "```hero",
        r#"{"headline":"Single spotlight","url":"https://blog.example/spotlight","imageUrl":"https://cdn.example/spot.png"}"#,
        "```",
    ]
    .join("\n");
    let got: Vec<(String, String)> = previewable(&md)
        .into_iter()
        .map(|r| (r.url, r.note))
        .collect();
    assert_eq!(
        got,
        vec![
            ("https://cdn.example/lead.jpg".into(), "Lead".into()),
            ("https://news.example/lead".into(), "Lead".into()),
            ("https://news.example/second".into(), "Second".into()),
            (
                "https://cdn.example/spot.png".into(),
                "Single spotlight".into()
            ),
            (
                "https://blog.example/spotlight".into(),
                "Single spotlight".into()
            ),
        ]
    );
}

#[tokio::test]
async fn page_text_reads_html_and_plain_text() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/md" => Resp::ok("text/markdown", b"# Hi\n\nbody"),
        "/pdf" => Resp::ok("application/pdf", b"%PDF"),
        _ => Resp::ok(
            "text/html",
            b"<html><head><title>T</title></head><body><nav>menu</nav><p>One</p><p>Two</p></body></html>",
        ),
    })
    .await;
    let (title, text) = f.page_text(&format!("{base}/a")).await.unwrap();
    assert_eq!((title.as_str(), text.as_str()), ("T", "One\nTwo"));
    let (_, text) = f.page_text(&format!("{base}/md")).await.unwrap();
    assert_eq!(text, "# Hi\n\nbody");
    assert!(f.page_text(&format!("{base}/pdf")).await.is_err());
    assert!(f.page_text("ftp://x.example").await.is_err());
}

#[tokio::test]
async fn source_images_require_https_and_pages_can_fall_back_to_icons() {
    let (f, base, _t) = fetcher(|r| match r.path.as_str() {
        "/icon.png" => Resp::bare(&png()),
        _ => Resp::ok(
            "text/html",
            br#"<link rel="shortcut icon" href="/icon.png">"#,
        ),
    })
    .await;
    assert!(f.source_image(&format!("{base}/icon.png")).await.is_none());
    assert!(
        f.source_image("https://user:pass@example.org/img")
            .await
            .is_none()
    );
    assert_eq!(f.fetch(&base).await.image, Some(png()));
}

#[test]
fn publisher_photos_include_official_and_editorial_artwork() {
    for kind in [
        "Person",
        "Movie",
        "MusicAlbum",
        "Event",
        "Photograph",
        "TouristAttraction",
        "WebPage",
    ] {
        let html = format!(
            r#"<script type="application/ld+json">{{"@type":"{kind}","primaryImageOfPage":{{"@type":"ImageObject","url":"/cover.jpg"}}}}</script>"#
        );
        assert_eq!(parse_page(html.as_bytes()).other_ld_images, ["/cover.jpg"]);
    }
}

#[test]
fn bracketed_sources_provide_the_same_preview_candidates_as_numbered_lists() {
    let urls = previewable(
        "Two outfits [1][2].\n\nSources:\n[1] [Style](https://example.org/style)\n[2] https://example.org/gala",
    );
    assert_eq!(
        urls.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
        ["https://example.org/style", "https://example.org/gala"]
    );
}
