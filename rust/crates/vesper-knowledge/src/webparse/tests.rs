use std::collections::HashMap;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

fn map_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn resolve_template_exact_url_without_params() {
    let (got, is_tmpl) = resolve_template(
        "https://api.example.com/v1/items?active=true",
        &HashMap::new(),
        false,
    )
    .unwrap();
    assert!(!is_tmpl);
    assert_eq!(got, "https://api.example.com/v1/items?active=true");

    assert!(
        resolve_template(
            "https://api.example.com/v1/items",
            &map_of(&[("slug", "acme")]),
            false
        )
        .is_err()
    );
}

#[test]
fn resolve_template_path_and_subdomain_with_valid_slugs() {
    let (got, is_tmpl) = resolve_template(
        "https://api.example.com/v1/{org}/boards/{board}?details=true",
        &map_of(&[("org", "acme-labs"), ("board", "eng-2026")]),
        false,
    )
    .unwrap();
    assert!(is_tmpl);
    assert_eq!(
        got,
        "https://api.example.com/v1/acme-labs/boards/eng-2026?details=true"
    );

    let (got, is_tmpl) = resolve_template(
        "https://{tenant}.example.com/feed.json",
        &map_of(&[("tenant", "northwind")]),
        false,
    )
    .unwrap();
    assert!(is_tmpl);
    assert_eq!(got, "https://northwind.example.com/feed.json");
}

#[test]
fn resolve_template_rejects_unsafe_templates_and_slugs() {
    let oversized = "a".repeat(65);
    let cases: Vec<(&str, &str, HashMap<String, String>)> = vec![
        ("http scheme", "http://example.com/items", HashMap::new()),
        (
            "userinfo",
            "https://user:pass@example.com/items",
            HashMap::new(),
        ),
        (
            "unclosed brace",
            "https://example.com/{slug",
            map_of(&[("slug", "a")]),
        ),
        (
            "stray close brace",
            "https://example.com/slug}",
            HashMap::new(),
        ),
        (
            "full host placeholder",
            "https://{host}/items",
            map_of(&[("host", "evil")]),
        ),
        (
            "tld placeholder",
            "https://api.{tld}/items",
            map_of(&[("tld", "com")]),
        ),
        (
            "two-label host placeholder",
            "https://{a}.com/items",
            map_of(&[("a", "evil")]),
        ),
        (
            "missing param",
            "https://example.com/{slug}",
            HashMap::new(),
        ),
        (
            "extra param",
            "https://example.com/{slug}",
            map_of(&[("slug", "ok"), ("extra", "ok")]),
        ),
        (
            "path traversal slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "../secret")]),
        ),
        (
            "query injection slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "a?d=secret")]),
        ),
        (
            "slash in slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "a/b")]),
        ),
        (
            "uppercase slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "Acme")]),
        ),
        (
            "leading dash slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "-acme")]),
        ),
        (
            "dot in slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "a.b")]),
        ),
        (
            "oversized slug",
            "https://example.com/{slug}",
            map_of(&[("slug", &oversized)]),
        ),
        (
            "empty slug",
            "https://example.com/{slug}",
            map_of(&[("slug", "")]),
        ),
    ];
    for (name, url, params) in cases {
        assert!(
            resolve_template(url, &params, false).is_err(),
            "{name}: expected error"
        );
    }
}

#[test]
fn token_mentioned_respects_boundaries() {
    let tmpl = "https://api.example.com/v1/orgs/{slug}/items?details=true";
    for txt in [
        tmpl.to_string(),
        format!("Use {tmpl} for each org."),
        format!("Endpoint: `{tmpl}`"),
        format!("See [API]({tmpl})"),
        format!("Template \"{tmpl}\""),
        format!("Check {tmpl}."),
    ] {
        assert!(token_mentioned(&txt, tmpl), "expected match in {txt:?}");
    }

    let source = format!("Fetch from {tmpl} weekly.");
    for bad in [
        "https://api.example.com",
        "https://api.example.com/v1/orgs/{slug}",
        "https://api.example.com/v1/orgs/{slug}/items",
        "https://api.example.com/v1/orgs/{slug}/items?details=tru",
    ] {
        assert!(
            !token_mentioned(&source, bad),
            "prefix {bad:?} should not match"
        );
    }
}

async fn start_test_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, ct, body): (&str, &str, String) = match path {
                    "/api/items" => (
                        "200 OK",
                        "application/json",
                        r#"{
                            "meta": {"total": 3},
                            "entries": [
                                {
                                    "id": "1",
                                    "title": "Senior Systems Engineer",
                                    "url": "https://example.com/1",
                                    "location": {"name": "Remote - US"},
                                    "isRemote": true,
                                    "publishedAt": "2026-11-28T10:00:00Z",
                                    "tags": [{"name": "go"}, {"name": "distributed"}]
                                },
                                {
                                    "id": "2",
                                    "title": "Product Designer",
                                    "url": "https://example.com/2",
                                    "location": {"name": "London"},
                                    "isRemote": false,
                                    "publishedAt": "2026-11-30T15:00:00Z",
                                    "tags": [{"name": "design"}]
                                },
                                {
                                    "id": "3",
                                    "title": "Staff Platform Engineer",
                                    "url": "https://example.com/3",
                                    "location": {"name": "Remote - Global"},
                                    "isRemote": true,
                                    "updatedAt": 1795910400000,
                                    "tags": [{"name": "go"}, {"name": "infra"}]
                                },
                                {
                                    "id": "4",
                                    "title": "Staff Backend Engineer (Old)",
                                    "url": "https://example.com/4",
                                    "location": {"name": "Remote"},
                                    "isRemote": true,
                                    "publishedAt": "2026-10-01T00:00:00Z"
                                }
                            ]
                        }"#
                        .to_string(),
                    ),
                    "/api/large" => (
                        "200 OK",
                        "application/json",
                        format!(r#"{{"alpha":"{}","beta":123}}"#, "z".repeat(3000)),
                    ),
                    "/feed.xml" => (
                        "200 OK",
                        "application/rss+xml",
                        r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel>
  <title>Example Updates</title>
  <link>https://example.com</link>
  <item>
    <guid>a1</guid>
    <title>Release 2.0</title>
    <link>https://example.com/r2</link>
    <description><![CDATA[<p>Added <b>structured</b> feeds.</p>]]></description>
    <pubDate>Mon, 30 Nov 2026 12:00:00 GMT</pubDate>
    <category>releases</category>
  </item>
  <item>
    <guid>a0</guid>
    <title>Release 1.0</title>
    <link>https://example.com/r1</link>
    <description>Old release.</description>
    <pubDate>Thu, 01 Oct 2026 12:00:00 GMT</pubDate>
  </item>
</channel></rss>"#
                            .to_string(),
                    ),
                    "/data.csv" => (
                        "200 OK",
                        "text/csv",
                        "name,status,score\nAlpha,active,95\nBeta,archived,80\nGamma,active,70\n"
                            .to_string(),
                    ),
                    "/page.html" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        r#"<!doctype html>
<html><head>
  <title>Example Page</title>
  <meta name="description" content="Summary text">
  <meta property="og:title" content="OG Example">
  <meta property="article:published_time" content="2026-11-29T08:00:00Z">
  <link rel="canonical" href="/canonical">
  <script type="application/ld+json">{"@type":"ItemList","itemListElement":[{"name":"Item A","date":"2026-11-29"},{"name":"Item B","date":"2026-10-01"}]}</script>
</head><body>
  <nav>Skip nav chrome</nav>
  <main>
    <h1>Main Heading</h1>
    <p>Hello structured world.</p>
    <table><tr><th>Col1</th><th>Col2</th></tr><tr><td>A</td><td>1</td></tr></table>
    <a href="/docs">Docs</a>
  </main>
</body></html>"#
                            .to_string(),
                    ),
                    // A search engine's redirect link, as Antigravity's
                    // grounded search returns them.
                    "/grounding-api-redirect/abc" => {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: /page.html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.shutdown().await;
                        return;
                    }
                    "/redirect-http" => {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: http://example.com/insecure\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.shutdown().await;
                        return;
                    }
                    _ => ("404 Not Found", "text/plain", "not found".to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn fetch_and_parse_json_rss_csv_html_and_ssrf() {
    let base = start_test_server().await;

    // 1. JSON projection, fallback, since, where, sort, limit
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/api/items"),
        items_path: "entries".into(),
        allow_insecure: true,
        allow_local: true,
        query: QueryOptions {
            fields: map_of(&[
                ("title", "title"),
                ("url", "url"),
                ("location", "location.name"),
                ("remote", "isRemote"),
                ("published_at", "publishedAt|updatedAt"),
                ("tags", "tags[].name"),
            ]),
            since_field: "published_at".into(),
            since: "2026-11-25".into(),
            where_filters: vec![
                Filter {
                    field: "remote".into(),
                    op: "eq".into(),
                    value: Some(json!(true)),
                    case_sensitive: false,
                },
                Filter {
                    field: "title".into(),
                    op: "regex".into(),
                    value: Some(json!("staff|senior")),
                    case_sensitive: false,
                },
                Filter {
                    field: "tags".into(),
                    op: "contains".into(),
                    value: Some(json!("go")),
                    case_sensitive: false,
                },
            ],
            sort_by: "published_at".into(),
            sort_order: "desc".into(),
            limit: 10,
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();

    assert_eq!(res.format, "json");
    assert!(res.untrusted);
    assert_eq!(res.total_items, 4);
    assert_eq!(res.matched_items, 2);
    let items = res.items.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["title"], "Staff Platform Engineer");
    assert_eq!(items[1]["title"], "Senior Systems Engineer");

    // 2. Oversized raw JSON bounds output and lists keys
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/api/large"),
        max_chars: 500,
        allow_insecure: true,
        allow_local: true,
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(res.truncated);
    assert!(res.data.is_none());
    assert_eq!(res.top_level_keys.len(), 2);
    assert!(!res.hint.is_empty());

    // 3. RSS feed with since filter
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/feed.xml"),
        allow_insecure: true,
        allow_local: true,
        query: QueryOptions {
            since: "2026-11-01".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(res.format, "feed");
    assert_eq!(res.title, "Example Updates");
    let items = res.items.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Release 2.0");
    assert_eq!(items[0]["summary"], "Added structured feeds.");

    // 4. CSV parsing and filtering
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/data.csv"),
        allow_insecure: true,
        allow_local: true,
        query: QueryOptions {
            where_filters: vec![Filter {
                field: "status".into(),
                op: "eq".into(),
                value: Some(json!("active")),
                case_sensitive: false,
            }],
            sort_by: "score".into(),
            sort_order: "desc".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(res.format, "csv");
    let items = res.items.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["name"], "Alpha");

    // 5. HTML metadata, table, links, and JSON-LD items_path
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/page.html"),
        include_links: true,
        items_path: "0.itemListElement".into(),
        allow_insecure: true,
        allow_local: true,
        query: QueryOptions {
            since_field: "date".into(),
            since: "2026-11-01".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(res.format, "html");
    assert_eq!(res.title, "Example Page");
    assert_eq!(res.description, "Summary text");
    assert_eq!(res.published_at, "2026-11-29T08:00:00Z");
    assert_eq!(res.tables.len(), 1);
    assert_eq!(res.tables[0].headers.len(), 2);
    assert_eq!(res.links.len(), 1);
    assert!(res.links[0].url.ends_with("/docs"));
    assert!(res.text.contains("Hello structured world."));
    assert!(!res.text.contains("Skip nav chrome"));
    let items = res.items.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "Item A");

    // 6. Default SafeClient blocks loopback SSRF
    let err = fetch_and_parse(&FetchOptions {
        url: "https://127.0.0.1:1/secret".into(),
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert!(matches!(err, WebParseError::Blocked(_)), "{err:?}");

    // 7. Blocks https-to-http downgrade redirect when allow_insecure is false
    let err = fetch_and_parse(&FetchOptions {
        url: format!("{base}/redirect-http"),
        allow_local: true,
        allow_insecure: false,
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert!(matches!(err, WebParseError::Blocked(_)), "{err:?}");
}

/// fetch_url's description promises agents that a search redirect link
/// resolves to the publisher's page: the URL it landed on, its timestamp and
/// its OpenGraph photo.
#[tokio::test]
async fn search_redirect_links_report_the_publisher_page_they_resolve_to() {
    let base = start_test_server().await;
    let res = fetch_and_parse(&FetchOptions {
        url: format!("{base}/grounding-api-redirect/abc"),
        allow_insecure: true,
        allow_local: true,
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(res.url, format!("{base}/grounding-api-redirect/abc"));
    assert_eq!(res.final_url, format!("{base}/page.html"));
    assert_eq!(res.canonical_url, format!("{base}/canonical"));
    assert_eq!(res.published_at, "2026-11-29T08:00:00Z");
    assert_eq!(
        res.open_graph.get("title").map(String::as_str),
        Some("OG Example")
    );
}
