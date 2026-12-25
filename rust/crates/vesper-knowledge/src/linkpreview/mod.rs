//! Link preview cards (page text extraction is [`pagetext`]).
//!
//! A persona chooses the URLs, so every request goes through a client that can
//! only reach public addresses on the web ports, with bounded reads.
//!
//! The transport is reqwest, so the dial guard is split in two: a resolver that refuses any
//! non-public answer ([`PublicResolver`]) and a
//! per-hop URL check ([`guard_url`]) for the port and IP literals. Redirects and
//! the per-fetch cookie jar are handled by hand (reqwest's own redirect policy
//! is off). `<head>` metadata is read from the parsed DOM (`scraper`) in document
//! order. The video-id helper is
//! `vesper_core::youtube::video_id`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use scraper::{ElementRef, Html};
use serde::Deserialize;
use url::Url;

mod artwork;
pub mod pagetext;

pub(crate) use artwork::publisher_art;
pub use pagetext::PageTextError;

#[cfg(test)]
pub(crate) mod tests;

/// Bounds the outbound fetches one reply's recommend fences can cause.
pub const MAX_PER_MESSAGE: usize = 4;
/// Bounds total outbound preview/image fetches across recommend, gallery,
/// product, picture templates and citation sources in a single reply. A
/// templated answer (a subject with a spare, a shelf, a list and sources)
/// needs about twenty, and a picture past the cap is drawn as a glyph tile.
pub const MAX_PREVIEW_URLS_PER_MESSAGE: usize = 24;
const MAX_URL_BYTES: usize = 2048;
const MAX_PAGE_BYTES: usize = 2 << 20;
const MAX_IMAGE_BYTES: usize = 3 << 20;
const MAX_REDIRECTS: usize = 8;
const MAX_IMAGE_CANDIDATES: usize = 4;
const MAX_JSONLD_SCRIPTS: usize = 16;
const MAX_JSONLD_BYTES: usize = 256 << 10;
pub(crate) const MAX_TITLE: usize = 200;
const MAX_DESC: usize = 300;
const USER_AGENT: &str = "VesperBot/1.0 (link preview)";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub(crate) const PAGE_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
/// Only formats Vesper can decode: the server reads image sizes and GPUI
/// draws previews with the `image` crate, built without AVIF. CDNs that
/// negotiate (Hearst's serves AVIF whenever it is listed, q-value or not)
/// then send one of these instead.
const IMAGE_ACCEPT: &str = "image/webp,image/jpeg,image/png,image/gif,*/*;q=0.5";

/// Whether a sniffed image type is one Vesper can't decode, so a preview
/// holding it shows nothing. A cached one is fetched again
/// (`photos::Service::preview`).
pub fn undecodable_image_type(ty: &str) -> bool {
    ty == "image/avif"
}

/// Query-string escaping: everything but letters, digits and `-_.~`.
const QUERY_ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub const KIND_SITE: &str = "site";
pub const KIND_VIDEO: &str = "video";
pub const KIND_IMAGE: &str = "image";

#[allow(clippy::expect_used)]
static FENCE_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^ {0,3}(`{3,}|~{3,})[ \t]*([^`]*)$").expect("static fence regex")
});
#[allow(clippy::expect_used)]
static SOURCES_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:#{1,6}\s+)?(?:\*\*)?sources(?:\*\*)?\s*:?\s*$")
        .expect("static sources regex")
});
#[allow(clippy::expect_used)]
static SOURCE_LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\d+[.)]|\[\d+\]|[-*])\s+").expect("static list regex"));
#[allow(clippy::expect_used)]
static SOURCE_ITEM_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:\d+[.)]|\[\d+\]|[-*])\s+\[([^\]]*)\]\((https?://[^)\s]+)\)")
        .expect("static source link regex")
});
#[allow(clippy::expect_used)]
static SOURCE_ITEM_BARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:\d+[.)]|\[\d+\]|[-*])\s+(https?://\S+)").expect("static bare source regex")
});

/// One recommend fence: a URL and the persona's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    pub url: String,
    pub note: String,
}

/// Finds fenced blocks, skipping any fence quoted inside another: calls
/// `f(info_words, body_start, end)` for each fence that closed.
pub(crate) fn each_fence(lines: &[&str], mut f: impl FnMut(&[&str], usize, usize)) {
    each_fence_with_open(lines, false, |info, start, end, _| f(info, start, end));
}

/// Like [`each_fence`], optionally visiting a trailing top-level unclosed fence
/// with `closed = false` while still skipping fences quoted inside an outer fence.
pub(crate) fn each_fence_with_open(
    lines: &[&str],
    allow_open: bool,
    mut f: impl FnMut(&[&str], usize, usize, bool),
) {
    let mut i = 0;
    while i < lines.len() {
        let Some(m) = FENCE_OPEN.captures(lines[i].trim_end_matches('\r')) else {
            i += 1;
            continue;
        };
        let fence = m.get(1).map_or("", |g| g.as_str());
        let info: Vec<&str> = m
            .get(2)
            .map_or("", |g| g.as_str())
            .split_whitespace()
            .collect();
        let mut end = i + 1;
        while end < lines.len() && !closes(lines[end], fence) {
            end += 1;
        }
        if !info.is_empty() && end > i + 1 {
            if end < lines.len() {
                f(&info, i, end, true);
            } else if allow_open {
                f(&info, i, end, false);
            }
        }
        i = end + 1;
    }
}

/// The recommend fences in a reply, in order, without duplicates or anything
/// that can't be previewed. A fence quoted inside another code block doesn't
/// count.
pub fn recommended(md: &str) -> Vec<Recommendation> {
    let mut out: Vec<Recommendation> = Vec::new();
    let lines: Vec<&str> = md.split('\n').collect();
    each_fence(&lines, |info, i, end| {
        if !info[0].eq_ignore_ascii_case("recommend") {
            return;
        }
        let u = lines[i + 1].trim();
        if valid(u) && !out.iter().any(|r| r.url == u) && out.len() < MAX_PER_MESSAGE {
            out.push(Recommendation {
                url: u.to_string(),
                note: clean(&lines[i + 2..end].join(" "), MAX_DESC),
            });
        }
    });
    out
}

#[derive(Deserialize, Default)]
struct GalleryItem {
    #[serde(default)]
    image: Option<String>,
    #[serde(default, rename = "imageUrl")]
    image_url: Option<String>,
    #[serde(default, rename = "heroImage")]
    hero_image: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    headline: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct GallerySpec {
    #[serde(default)]
    items: Option<Vec<GalleryItem>>,
    #[serde(default)]
    stories: Option<Vec<GalleryItem>>,
    #[serde(default)]
    cards: Option<Vec<GalleryItem>>,
    #[serde(flatten)]
    single: GalleryItem,
}

/// All URLs in an assistant reply that Vesper may safely fetch server-side for
/// preview cards: recommend fences, gallery, product and briefing/hero blocks
/// (both image and page URLs), and numbered web links in the closing Sources
/// list, deduplicated and capped at [`MAX_PREVIEW_URLS_PER_MESSAGE`].
pub fn previewable(md: &str) -> Vec<Recommendation> {
    let mut out: Vec<Recommendation> = Vec::new();
    fn add(out: &mut Vec<Recommendation>, raw: &str, note: &str) {
        let u = raw.trim();
        if !valid(u) || out.iter().any(|r| r.url == u) || out.len() >= MAX_PREVIEW_URLS_PER_MESSAGE
        {
            return;
        }
        out.push(Recommendation {
            url: u.to_string(),
            note: clean(note, MAX_DESC),
        });
    }

    // 1. Recommend fences keep their original 4-card cap.
    for r in recommended(md) {
        add(&mut out, &r.url, &r.note);
    }

    // 2. Gallery, product and briefing/hero JSON fences, plus closed or in-flight ui fences
    // (ignoring fences nested inside outer code blocks).
    let lines: Vec<&str> = md.split('\n').collect();
    each_fence_with_open(&lines, true, |info, i, end, closed| {
        let lang = info[0].to_lowercase();
        if lang == "ui" {
            use vesper_proto::composition::{Resource, parse};
            if let Ok(doc) = parse(&lines[i + 1..end].join("\n"), !closed) {
                doc.root.walk(&mut |node| {
                    if node.tag == "Image" {
                        if closed
                            && let Some(Resource::Artwork { url, title, .. }) =
                                doc.resources.get(&node.id)
                        {
                            add(&mut out, url, title);
                        } else if public_image_url(node.get("url")) {
                            add(&mut out, node.get("url"), node.get("query"));
                        }
                    }
                });
            }
            return;
        }
        if !closed || !matches!(lang.as_str(), "gallery" | "product" | "briefing" | "hero") {
            return;
        }
        let Ok(spec) = serde_json::from_str::<GallerySpec>(&lines[i + 1..end].join("\n")) else {
            return;
        };
        let is_briefing = matches!(lang.as_str(), "briefing" | "hero");
        let list = if is_briefing {
            let items = spec
                .items
                .or(spec.stories)
                .or(spec.cards)
                .unwrap_or_default();
            if items.is_empty() {
                vec![spec.single]
            } else {
                items
            }
        } else {
            spec.items.unwrap_or_default()
        };
        for item in list {
            let note = if lang == "gallery" {
                first(&[
                    item.caption.as_deref().unwrap_or(""),
                    item.title.as_deref().unwrap_or(""),
                ])
            } else if is_briefing {
                first(&[
                    item.headline.as_deref().unwrap_or(""),
                    item.title.as_deref().unwrap_or(""),
                    item.name.as_deref().unwrap_or(""),
                ])
            } else {
                first(&[
                    item.name.as_deref().unwrap_or(""),
                    item.title.as_deref().unwrap_or(""),
                ])
            };
            let candidates = [
                &item.image,
                &item.image_url,
                &item.hero_image,
                &item.url,
                &item.link,
            ];
            for u in candidates.into_iter().flatten() {
                if !u.is_empty() {
                    add(&mut out, u, &note);
                }
            }
        }
    });

    // 3. Closing Sources: list web links, for inline citation hover cards.
    for i in (0..lines.len()).rev() {
        if !SOURCES_HEADING.is_match(lines[i].trim_end_matches('\r')) {
            continue;
        }
        let mut j = i + 1;
        while j < lines.len() && out.len() < MAX_PREVIEW_URLS_PER_MESSAGE {
            let line = lines[j].trim_end_matches('\r');
            j += 1;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(m) = SOURCE_ITEM_LINK.captures(line) {
                add(&mut out, &m[2], &m[1]);
            } else if let Some(m) = SOURCE_ITEM_BARE.captures(line) {
                add(
                    &mut out,
                    m[1].trim_end_matches(['.', ',', ';', ')', '>', ']']),
                    "",
                );
            } else if !SOURCE_LIST_ITEM.is_match(line) {
                break;
            }
        }
        break;
    }
    out
}

fn closes(line: &str, fence: &str) -> bool {
    let t = line.trim();
    let Some(c) = fence.chars().next() else {
        return false;
    };
    t.len() >= fence.len() && t.starts_with(c) && t.chars().all(|x| x == c)
}

/// Reject invalid image targets before putting them in a preview plan.
/// The fetcher also checks DNS answers and each redirect at connection time.
pub fn public_image_url(raw: &str) -> bool {
    raw.starts_with("https://")
        && !raw.contains(['`', '<', '>', '"'])
        && !raw.contains(char::is_control)
        && valid(raw)
        && Url::parse(raw).is_ok_and(|url| {
            guard_url(&url).is_ok()
                && !url.query_pairs().any(|(key, _)| {
                    matches!(
                        key.to_ascii_lowercase().as_str(),
                        "access_token"
                            | "token"
                            | "key"
                            | "api_key"
                            | "signature"
                            | "x-amz-signature"
                            | "x-goog-signature"
                    )
                })
        })
}

/// Reports whether a URL may be previewed: http(s), with a host and no
/// embedded credentials.
pub fn valid(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_URL_BYTES {
        return false;
    }
    match Url::parse(raw) {
        Ok(u) => {
            (u.scheme() == "https" || u.scheme() == "http")
                && u.host_str().is_some_and(|h| !h.is_empty())
                && u.username().is_empty()
                && u.password().is_none()
        }
        Err(_) => false,
    }
}

/// What a card shows. An empty `title` means nothing could be read, and the
/// card falls back to the URL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preview {
    pub kind: &'static str,
    pub title: String,
    pub description: String,
    pub site: String,
    pub video_id: String,
    pub image: Option<Vec<u8>>,
    pub image_type: String,
    /// Where the page was finally read from, after redirects. Empty when the
    /// fetch failed before a response. A search engine's redirect link is
    /// what the reply cites; this is the publisher it stands for.
    pub final_url: String,
    /// The image's pixel size, read from its header.
    pub dimensions: Option<(u32, u32)>,
    /// The public URL the image was downloaded from, so a gallery can name
    /// it and a later preview of that URL needs no second download.
    pub image_url: String,
    /// The page declared this URL as an icon, possibly also as its OG image.
    pub image_is_icon: bool,
}

impl Preview {
    fn of(kind: &'static str) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    fn set_image(&mut self, bytes: Vec<u8>, ty: &str, source: &str) {
        self.dimensions = image_dimensions(&bytes);
        self.image = Some(bytes);
        self.image_type = ty.to_string();
        self.image_url = source.to_string();
    }
}

/// Reads an image's pixel size from its header without decoding pixels.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// Reads previews. `oembed_base` is overridable for tests.
pub struct Fetcher {
    client: reqwest::Client,
    pub oembed_base: String,
    guard: bool,
}

impl Fetcher {
    /// A fetcher restricted to public addresses on the web ports.
    pub fn new() -> Result<Self, reqwest::Error> {
        Self::build(true, "https://www.youtube.com".to_string())
    }

    fn build(guard: bool, oembed_base: String) -> Result<Self, reqwest::Error> {
        let mut b = reqwest::Client::builder()
            // No proxy: it would make the address guard check the proxy, not the target.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(0);
        if guard {
            b = b.dns_resolver(Arc::new(PublicResolver));
        }
        Ok(Self {
            client: b.build()?,
            oembed_base,
            guard,
        })
    }

    /// An unguarded fetcher that can reach local test servers.
    #[cfg(test)]
    pub(crate) fn unguarded(oembed_base: &str) -> Self {
        Self::build(false, oembed_base.to_string()).expect("test client")
    }
}

/// Refuses a lookup when any answer isn't a public address, so a public name
/// can't resolve to a private address for the connection.
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addrs.is_empty() || addrs.iter().any(|a| !public(a.ip())) {
                return Err(
                    std::io::Error::other(format!("address for {host} not allowed")).into(),
                );
            }
            let out: Addrs = Box::new(addrs.into_iter());
            Ok(out)
        })
    }
}

/// Checks a URL's port and IP-literal host before it is requested (the
/// dial guard for what DNS resolution doesn't cover).
pub(crate) fn guard_url(u: &Url) -> Result<(), String> {
    let port = u.port_or_known_default().unwrap_or(0);
    let ip = match u.host() {
        Some(url::Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
        _ => None,
    };
    guard_addr(ip, port)
}

/// The dial guard on an address about to be connected to.
pub(crate) fn guard_addr(ip: Option<IpAddr>, port: u16) -> Result<(), String> {
    if port != 80 && port != 443 {
        return Err(format!("port {port} not allowed"));
    }
    if let Some(ip) = ip
        && !public(ip)
    {
        return Err(format!("address {ip} not allowed"));
    }
    Ok(())
}

fn v4_in(ip: Ipv4Addr, net: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits)
    };
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn v6_in(ip: Ipv6Addr, net: &str, bits: u32) -> bool {
    let Ok(n) = net.parse::<Ipv6Addr>() else {
        return false;
    };
    let mask = if bits == 0 {
        0
    } else {
        u128::MAX << (128 - bits)
    };
    u128::from(ip) & mask == u128::from(n) & mask
}

/// Reports whether `ip` is a public unicast address.
pub(crate) fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            if v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_private()
            {
                return false;
            }
            const BLOCKED: &[([u8; 4], u32)] = &[
                ([0, 0, 0, 0], 8),
                ([100, 64, 0, 0], 10),
                ([192, 0, 0, 0], 24),
                ([192, 0, 2, 0], 24),
                ([198, 18, 0, 0], 15),
                ([198, 51, 100, 0], 24),
                ([203, 0, 113, 0], 24),
                ([240, 0, 0, 0], 4),
            ];
            !BLOCKED.iter().any(|(n, b)| v4_in(v4, *n, *b))
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            if v6.is_unspecified()
                || v6.is_loopback()
                || o[0] == 0xff
                || (o[0] == 0xfe && (o[1] & 0xc0) == 0x80)
                || (o[0] & 0xfe) == 0xfc
            {
                return false;
            }
            const BLOCKED: &[(&str, u32)] = &[
                ("64:ff9b::", 96),
                ("100::", 64),
                ("2001:db8::", 32),
                ("2002::", 16),
            ];
            !BLOCKED.iter().any(|(n, b)| v6_in(v6, n, *b))
        }
    }
}

/// Checks a redirect target against the hop limit and [`valid`]; `via` is the number of requests
/// already made.
pub(crate) fn check_redirect(next: &str, via: usize) -> Result<(), String> {
    if via >= MAX_REDIRECTS {
        return Err("too many redirects".to_string());
    }
    if !valid(next) {
        return Err("redirect to an unusable URL".to_string());
    }
    Ok(())
}

/// A per-fetch cookie jar, so cookie-gated redirects succeed without leaking
/// cookies across calls. Cookies are host-only.
#[derive(Debug, Default)]
pub(crate) struct CookieJar {
    cookies: Vec<(String, String, String)>,
}

impl CookieJar {
    fn store(&mut self, host: &str, set_cookie: &str) {
        let pair = set_cookie.split(';').next().unwrap_or("");
        let Some((name, value)) = pair.split_once('=') else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.cookies.retain(|(h, n, _)| !(h == host && n == name));
        self.cookies
            .push((host.to_string(), name.to_string(), value.trim().to_string()));
    }

    fn header_for(&self, host: &str) -> Option<String> {
        let parts: Vec<String> = self
            .cookies
            .iter()
            .filter(|(h, _, _)| h == host)
            .map(|(_, n, v)| format!("{n}={v}"))
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("; "))
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GetOpts<'a> {
    pub accept: &'a str,
    pub referer: &'a str,
    pub browser_ua: bool,
    pub is_image: bool,
    pub https_only: bool,
}

struct GetFail {
    status: u16,
    final_url: String,
    msg: String,
}

impl GetFail {
    fn new(final_url: &str, msg: impl Into<String>) -> Self {
        Self {
            status: 0,
            final_url: final_url.to_string(),
            msg: msg.into(),
        }
    }
}

fn media_type(ct: &str) -> String {
    ct.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn is_html(mt: &str) -> bool {
    mt == "text/html" || mt == "application/xhtml+xml"
}

impl Fetcher {
    /// Builds the preview for a URL. Remote failures aren't errors: they give a
    /// preview with no title.
    pub async fn fetch(&self, raw: &str) -> Preview {
        if let Ok(id) = vesper_core::youtube::video_id(raw) {
            return self.video(&id).await;
        }
        self.site(raw).await
    }

    async fn video(&self, id: &str) -> Preview {
        let mut p = Preview::of(KIND_VIDEO);
        p.video_id = id.to_string();
        let mut jar = CookieJar::default();
        let target = format!("https://www.youtube.com/watch?v={id}");
        let oembed = format!(
            "{}/oembed?format=json&url={}",
            self.oembed_base,
            percent_encoding::utf8_percent_encode(&target, QUERY_ESCAPE)
        );
        let Ok((body, _, _)) = self
            .get(&mut jar, &oembed, MAX_PAGE_BYTES, GetOpts::default())
            .await
        else {
            return p;
        };
        #[derive(Deserialize)]
        struct OEmbed {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            author_name: Option<String>,
            #[serde(default)]
            thumbnail_url: Option<String>,
        }
        let Ok(o) = serde_json::from_slice::<OEmbed>(&body) else {
            return p;
        };
        p.title = clean(o.title.as_deref().unwrap_or(""), MAX_TITLE);
        p.site = clean(o.author_name.as_deref().unwrap_or(""), MAX_TITLE);
        p.final_url = target.clone();
        let thumbnail = o.thumbnail_url.as_deref().unwrap_or("");
        if let Some((img, ty)) = self.image(&mut jar, thumbnail, &target).await {
            p.set_image(img, ty, thumbnail);
        }
        p
    }

    async fn site(&self, raw: &str) -> Preview {
        let mut p = Preview::of(KIND_SITE);
        let mut jar = CookieJar::default();
        let Ok((mut body, ct, final_url)) = self
            .get(
                &mut jar,
                raw,
                MAX_IMAGE_BYTES,
                GetOpts {
                    accept: PAGE_ACCEPT,
                    ..Default::default()
                },
            )
            .await
        else {
            return p;
        };
        // Direct raster images (for gallery/product cards) are verified by bytes, never by header,
        // and SVG is refused so scriptable markup can never be served back as an image.
        if let Some(detected) = detect_image_type(&body) {
            let mut img = Preview::of(KIND_IMAGE);
            img.site = host_label(&[&final_url, raw]);
            img.final_url = first(&[&final_url, raw]);
            img.set_image(body, detected, raw);
            return img;
        }
        body.truncate(MAX_PAGE_BYTES);
        p.final_url = first(&[&final_url, raw]);
        if !is_html(&media_type(&ct)) {
            return p;
        }
        let pm = parse_page(&body);
        let m = |k: &str| pm.meta.get(k).map_or("", String::as_str);
        p.title = clean(
            &first(&[m("og:title"), m("twitter:title"), m("title"), &pm.ld_title]),
            MAX_TITLE,
        );
        p.description = clean(
            &first(&[
                m("og:description"),
                m("twitter:description"),
                m("description"),
                &pm.ld_description,
            ]),
            MAX_DESC,
        );
        p.site = clean(m("og:site_name"), MAX_TITLE);
        let page_url = first(&[&final_url, raw]);
        if let Ok(base) = Url::parse(&page_url) {
            let mut refs: Vec<&str> = pm.product_images.iter().map(String::as_str).collect();
            refs.extend([
                m("og:image:secure_url"),
                m("og:image"),
                m("twitter:image"),
                m("twitter:image:src"),
            ]);
            refs.extend(pm.other_ld_images.iter().map(String::as_str));
            refs.extend(pm.link_images.iter().map(String::as_str));
            refs.extend(pm.icons.iter().map(String::as_str));
            // Keep the same bounded set of page-provided URLs. A site's
            // fallback card should not mask a portrait in its other metadata.
            let mut candidates = Vec::new();
            for r in refs {
                let r = r.trim();
                if r.is_empty() {
                    continue;
                }
                let Ok(u) = base.join(r) else { continue };
                if !valid(u.as_str()) || candidates.iter().any(|(url, _, _)| url == &u) {
                    continue;
                }
                let icon = pm
                    .icons
                    .iter()
                    .any(|icon| base.join(icon).is_ok_and(|i| i == u));
                let fallback = icon
                    || vesper_proto::photos::has_artwork_marker(u.as_str())
                    || publisher_art(&u, &page_url, &p.site, "");
                candidates.push((u, icon, fallback));
                if candidates.len() >= MAX_IMAGE_CANDIDATES {
                    break;
                }
            }
            candidates.sort_by_key(|(_, _, fallback)| *fallback);
            for (target, icon, _) in candidates {
                if let Some((img, ty)) = self.image(&mut jar, target.as_str(), &page_url).await {
                    p.set_image(img, ty, target.as_str());
                    p.image_is_icon = icon;
                    break;
                }
            }
        }
        if p.site.is_empty()
            && (!p.title.is_empty()
                || !p.description.is_empty()
                || p.image.as_ref().is_some_and(|i| !i.is_empty()))
        {
            p.site = host_label(&[&final_url, raw]);
        }
        p
    }

    /// Explicit user previews never follow page metadata or send a referrer.
    pub async fn source_image(&self, raw: &str) -> Option<(Vec<u8>, &'static str)> {
        if !valid(raw) {
            return None;
        }
        let (body, _, _) = self
            .get(
                &mut CookieJar::default(),
                raw,
                MAX_IMAGE_BYTES,
                GetOpts {
                    accept: IMAGE_ACCEPT,
                    is_image: true,
                    https_only: true,
                    ..Default::default()
                },
            )
            .await
            .ok()?;
        detect_image_type(&body).map(|ct| (body, ct))
    }

    /// Downloads a raster image, or nothing. The type comes from the bytes,
    /// never the server's header. SVG isn't accepted, nor is a format Vesper
    /// can't decode, so a page's next image candidate gets its turn.
    pub(crate) async fn image(
        &self,
        jar: &mut CookieJar,
        raw: &str,
        referer: &str,
    ) -> Option<(Vec<u8>, &'static str)> {
        if !valid(raw) {
            return None;
        }
        let (body, _, _) = self
            .get(
                jar,
                raw,
                MAX_IMAGE_BYTES,
                GetOpts {
                    accept: IMAGE_ACCEPT,
                    referer,
                    is_image: true,
                    ..Default::default()
                },
            )
            .await
            .ok()?;
        detect_image_type(&body)
            .filter(|ct| !undecodable_image_type(ct))
            .map(|ct| (body, ct))
    }

    /// Reads a 200 response of at most `limit` bytes; a larger one is an error.
    /// If the server rejects the default bot User-Agent with 403, 406, or 429,
    /// it retries once with a standard browser User-Agent. Returns the body,
    /// its Content-Type, and the final URL.
    pub(crate) async fn get(
        &self,
        jar: &mut CookieJar,
        raw: &str,
        limit: usize,
        opts: GetOpts<'_>,
    ) -> Result<(Vec<u8>, String, String), String> {
        match self.do_get(jar, raw, limit, opts).await {
            Ok(v) => Ok(v),
            Err(fail) if !opts.browser_ua && matches!(fail.status, 403 | 406 | 429) => {
                let retry_url = if valid(&fail.final_url) {
                    fail.final_url.as_str()
                } else {
                    raw
                };
                let opts = GetOpts {
                    browser_ua: true,
                    ..opts
                };
                self.do_get(jar, retry_url, limit, opts)
                    .await
                    .map_err(|f| f.msg)
            }
            Err(fail) => Err(fail.msg),
        }
    }

    async fn do_get(
        &self,
        jar: &mut CookieJar,
        raw: &str,
        limit: usize,
        opts: GetOpts<'_>,
    ) -> Result<(Vec<u8>, String, String), GetFail> {
        let mut current = Url::parse(raw).map_err(|e| GetFail::new(raw, e.to_string()))?;
        let mut via = 1usize;
        let res = loop {
            if opts.https_only && current.scheme() != "https" {
                return Err(GetFail::new(current.as_str(), "HTTPS required"));
            }
            if self.guard {
                guard_url(&current).map_err(|e| GetFail::new(current.as_str(), e))?;
            }
            let host = current.host_str().unwrap_or("").to_string();
            let mut req = self
                .client
                .get(current.clone())
                .header(
                    "User-Agent",
                    if opts.browser_ua {
                        BROWSER_USER_AGENT
                    } else {
                        USER_AGENT
                    },
                )
                .header("Accept-Language", "en-US,en;q=0.9");
            if !opts.accept.is_empty() {
                req = req.header("Accept", opts.accept);
            }
            if !opts.referer.is_empty() {
                req = req.header("Referer", opts.referer);
            }
            if opts.browser_ua {
                if opts.is_image {
                    req = req
                        .header("Sec-Fetch-Dest", "image")
                        .header("Sec-Fetch-Mode", "no-cors");
                } else {
                    req = req
                        .header("Sec-Fetch-Dest", "document")
                        .header("Sec-Fetch-Mode", "navigate")
                        .header("Sec-Fetch-Site", "none")
                        .header("Sec-Fetch-User", "?1")
                        .header("Upgrade-Insecure-Requests", "1");
                }
            }
            if let Some(c) = jar.header_for(&host) {
                req = req.header("Cookie", c);
            }
            let res = req
                .send()
                .await
                .map_err(|e| GetFail::new(current.as_str(), e.to_string()))?;
            for v in res.headers().get_all("set-cookie") {
                if let Ok(s) = v.to_str() {
                    jar.store(&host, s);
                }
            }
            let status = res.status();
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                && let Some(loc) = res.headers().get("location").and_then(|l| l.to_str().ok())
            {
                let next = current
                    .join(loc)
                    .map_err(|e| GetFail::new(current.as_str(), e.to_string()))?;
                check_redirect(next.as_str(), via)
                    .map_err(|e| GetFail::new(current.as_str(), e))?;
                via += 1;
                current = next;
                continue;
            }
            break res;
        };
        let final_url = current.to_string();
        if res.status().as_u16() != 200 {
            return Err(GetFail {
                status: res.status().as_u16(),
                final_url,
                msg: format!("status {}", res.status().as_u16()),
            });
        }
        let ct = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut res = res;
        let mut body: Vec<u8> = Vec::new();
        while body.len() <= limit {
            match res.chunk().await {
                Ok(Some(c)) => body.extend_from_slice(&c),
                Ok(None) => break,
                Err(e) => return Err(GetFail::new(&final_url, e.to_string())),
            }
        }
        // A page's metadata is at its top, so a long page is still usable; an image isn't.
        if body.len() > limit {
            if limit == MAX_IMAGE_BYTES && !is_html(&media_type(&ct)) {
                return Err(GetFail::new(&final_url, "too large"));
            }
            body.truncate(limit);
        }
        Ok((body, ct, final_url))
    }
}

fn host_label(urls: &[&str]) -> String {
    for raw in urls {
        if let Ok(u) = Url::parse(raw)
            && let Some(h) = u.host_str()
        {
            let h = h.trim_start_matches('[').trim_end_matches(']');
            if !h.is_empty() {
                return clean(h.strip_prefix("www.").unwrap_or(h), MAX_TITLE);
            }
        }
    }
    String::new()
}

/// Sniffs raster image formats from magic bytes only, never from HTTP headers,
/// so SVG or scriptable markup can never be served as an image.
fn detect_image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 14 && &b[..4] == b"RIFF" && &b[8..14] == b"WEBPVP" {
        Some("image/webp")
    } else if is_avif(b) {
        Some("image/avif")
    } else {
        None
    }
}

/// Reports whether `b` begins with an ISO BMFF ftyp box declaring an AVIF
/// major or compatible brand.
fn is_avif(b: &[u8]) -> bool {
    if b.len() < 12 || &b[4..8] != b"ftyp" {
        return false;
    }
    let mut box_size = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    if box_size < 12 || box_size > b.len() {
        box_size = b.len();
    }
    box_size = box_size.min(64);
    let brand = |s: &[u8]| s == b"avif" || s == b"avis";
    if brand(&b[8..12]) {
        return true;
    }
    let mut off = 16;
    while off + 4 <= box_size {
        if brand(&b[off..off + 4]) {
            return true;
        }
        off += 4;
    }
    false
}

#[derive(Default)]
struct PageMeta {
    meta: std::collections::HashMap<String, String>,
    product_images: Vec<String>,
    other_ld_images: Vec<String>,
    link_images: Vec<String>,
    icons: Vec<String>,
    ld_title: String,
    ld_description: String,
}

/// Reads `<title>`, `<meta>`, and image `<link>` tags outside `<body>`, plus
/// application/ld+json `<script>` blocks anywhere in the bounded HTML document.
fn parse_page(page: &[u8]) -> PageMeta {
    let doc = Html::parse_document(&String::from_utf8_lossy(page));
    let mut out = PageMeta::default();
    let mut scripts = 0;
    walk_page(doc.root_element(), false, &mut out, &mut scripts);
    out
}

fn walk_page(el: ElementRef<'_>, mut in_body: bool, out: &mut PageMeta, scripts: &mut usize) {
    let v = el.value();
    match v.name() {
        "body" => in_body = true,
        "title" if !in_body => {
            if out.meta.get("title").is_none_or(String::is_empty) {
                out.meta.insert("title".into(), el.text().collect());
            }
        }
        "meta" if !in_body => {
            let (mut name, mut content) = (String::new(), String::new());
            for (k, val) in v.attrs() {
                match k.to_ascii_lowercase().as_str() {
                    "property" => name = val.to_string(),
                    "name" if name.is_empty() => name = val.to_string(),
                    "content" => content = val.to_string(),
                    _ => {}
                }
            }
            let name = name.trim().to_lowercase();
            if !name.is_empty() && out.meta.get(&name).is_none_or(String::is_empty) {
                out.meta.insert(name, content);
            }
        }
        "link" if !in_body => {
            let (mut rel, mut asv, mut href) = (String::new(), String::new(), String::new());
            for (k, val) in v.attrs() {
                match k.to_ascii_lowercase().as_str() {
                    "rel" => rel = val.trim().to_lowercase(),
                    "as" => asv = val.trim().to_lowercase(),
                    "href" => href = val.trim().to_string(),
                    _ => {}
                }
            }
            if !href.is_empty()
                && (has_rel_token(&rel, "image_src")
                    || (has_rel_token(&rel, "preload") && asv == "image"))
            {
                out.link_images.push(href);
            } else if !href.is_empty()
                && (has_rel_token(&rel, "icon") || has_rel_token(&rel, "apple-touch-icon"))
            {
                out.icons.push(href);
            }
        }
        "script" if *scripts < MAX_JSONLD_SCRIPTS => {
            let is_ld = v.attr("type").is_some_and(|t| {
                t.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/ld+json")
            });
            if is_ld {
                *scripts += 1;
                let text: String = el.text().collect();
                if !text.is_empty() && text.len() <= MAX_JSONLD_BYTES {
                    parse_json_ld(text.as_bytes(), out);
                }
            }
        }
        _ => {}
    }
    for c in el.child_elements() {
        walk_page(c, in_body, out, scripts);
    }
}

fn has_rel_token(rel: &str, want: &str) -> bool {
    rel.split_whitespace().any(|t| t == want)
}

fn parse_json_ld(raw: &[u8], out: &mut PageMeta) {
    if let Ok(doc) = serde_json::from_slice::<serde_json::Value>(raw) {
        walk_json_ld(&doc, out, 0);
    }
}

fn walk_json_ld(node: &serde_json::Value, out: &mut PageMeta, depth: usize) {
    use serde_json::Value;
    if depth > 6 {
        return;
    }
    match node {
        Value::Array(items) => {
            for item in items {
                walk_json_ld(item, out, depth + 1);
            }
        }
        Value::Object(v) => {
            if let Some(graph) = v.get("@graph") {
                walk_json_ld(graph, out, depth + 1);
            }
            let ty = v.get("@type");
            if has_ld_type(ty, &["product", "productgroup", "individualproduct"]) {
                if let Some(i) = v.get("image") {
                    out.product_images.extend(extract_ld_images(i, 0));
                }
                if out.ld_title.is_empty()
                    && let Some(name) = v.get("name").and_then(Value::as_str)
                    && !name.trim().is_empty()
                {
                    out.ld_title = name.to_string();
                }
                if out.ld_description.is_empty()
                    && let Some(desc) = v.get("description").and_then(Value::as_str)
                    && !desc.trim().is_empty()
                {
                    out.ld_description = desc.to_string();
                }
                if let Some(variants) = v.get("hasVariant") {
                    walk_json_ld(variants, out, depth + 1);
                }
                return;
            }
            if has_ld_type(
                ty,
                &[
                    "article",
                    "newsarticle",
                    "photograph",
                    "person",
                    "movie",
                    "musicalbum",
                    "event",
                    "touristattraction",
                    "blogposting",
                    "review",
                    "recipe",
                    "webpage",
                    "itempage",
                    "videoobject",
                    "offer",
                ],
            ) {
                for k in ["image", "primaryImageOfPage", "thumbnailUrl"] {
                    if let Some(i) = v.get(k) {
                        out.other_ld_images.extend(extract_ld_images(i, 0));
                    }
                }
            }
        }
        _ => {}
    }
}

fn has_ld_type(raw: Option<&serde_json::Value>, want: &[&str]) -> bool {
    let matches = |s: &str| {
        let s = s.trim().to_lowercase();
        let s = s.strip_prefix("https://schema.org/").unwrap_or(&s);
        let s = s.strip_prefix("http://schema.org/").unwrap_or(s);
        want.contains(&s)
    };
    match raw {
        Some(serde_json::Value::String(s)) => matches(s),
        Some(serde_json::Value::Array(items)) => {
            items.iter().any(|i| i.as_str().is_some_and(matches))
        }
        _ => false,
    }
}

fn extract_ld_images(raw: &serde_json::Value, depth: usize) -> Vec<String> {
    use serde_json::Value;
    if depth > 4 {
        return Vec::new();
    }
    let usable = |s: &str| {
        let s = s.trim();
        (!s.is_empty() && !s.starts_with('#')).then(|| s.to_string())
    };
    match raw {
        Value::String(s) => usable(s).into_iter().collect(),
        Value::Array(items) => items
            .iter()
            .flat_map(|i| extract_ld_images(i, depth + 1))
            .collect(),
        Value::Object(v) => {
            for k in ["url", "contentUrl", "@id"] {
                if let Some(s) = v.get(k).and_then(Value::as_str)
                    && let Some(u) = usable(s)
                {
                    return vec![u];
                }
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// The first value that isn't blank.
pub(crate) fn first(vals: &[&str]) -> String {
    vals.iter()
        .find(|v| !v.trim().is_empty())
        .map_or_else(String::new, |v| (*v).to_string())
}

/// Collapses whitespace, drops control characters and truncates.
pub(crate) fn clean(s: &str, limit: usize) -> String {
    let kept: String = s
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let s = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let runes: Vec<char> = s.chars().collect();
    if runes.len() > limit {
        let head: String = runes[..limit.saturating_sub(1)].iter().collect();
        return format!("{}…", head.trim());
    }
    s
}
