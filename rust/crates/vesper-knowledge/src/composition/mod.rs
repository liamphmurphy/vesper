//! Bind public resources for the components the model wrote, once, before
//! the assistant message is stored. The model decides what to show: phrases
//! in the question can only veto (`allowed`), never add a visual, and no
//! word of the question is sent to a provider. Vesper never searches for
//! photos. An Image shows its `url`, or the album cover of a named artist.
mod catalog;
#[cfg(test)]
mod tests;
mod turn;
pub use turn::VisualTurn;
mod weather;

use crate::linkpreview::{
    each_fence, each_fence_with_open, public_image_url, publisher_art, valid,
};
use crate::photos::Service;
use futures_util::{StreamExt, stream};
use reqwest::Client;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;
use vesper_db::models::LinkPreview;
use vesper_proto::composition::{self, DATA, Document, Resource, Resources};
use vesper_proto::photos::{TopicImageCandidate, usable_image};

/// The public providers. Tests point them at a local server.
#[derive(Clone)]
struct Endpoints {
    geocode: String,
    forecast: String,
    search: String,
    lookup: String,
}

impl Endpoints {
    fn public() -> Self {
        Self {
            geocode: "https://geocoding-api.open-meteo.com/v1/search".into(),
            forecast: "https://api.open-meteo.com/v1/forecast".into(),
            search: "https://itunes.apple.com/search".into(),
            lookup: "https://itunes.apple.com/lookup".into(),
        }
    }
}

struct Net {
    client: Client,
    at: Endpoints,
}

async fn get(net: &Net, url: &str, args: &[(&str, &str)]) -> Option<Value> {
    let mut response = net
        .client
        .get(url)
        .query(args)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 2_000_000 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

fn key(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name short enough to send to a provider. The model declared it, so it
/// need not appear in the question; this only keeps sentences, addresses and
/// markup out of the request.
fn searchable(term: &str) -> bool {
    (2..=120).contains(&term.trim().len())
        && term.split_whitespace().count() <= 12
        && !term.contains(char::is_control)
        && !term.contains(['<', '>', '`', '@'])
        && !term.contains("://")
        && !key(term).is_empty()
}

/// Phrases that turn lookups off for the turn. They can only veto.
fn allowed(q: &str) -> bool {
    let q = format!(" {} ", key(q));
    ![
        "text only",
        "plain text",
        "only text",
        "just text",
        "no image",
        "no graphic",
        "no picture",
        "no photo",
        "no visual",
        "no chart",
        "no cover",
        "without image",
        "without photo",
        "without graphic",
        "without cover",
        "without visual",
        "skip the",
        "don t show",
        "do not show",
        "no web",
        "no internet",
        "no search",
        "no online",
        "don t browse",
        "do not browse",
        "don t use the web",
        "do not use the web",
        "without web",
        "don t search",
        "do not search",
        "offline",
        "private",
        "confidential",
        "secret",
        "password",
        "source code",
        "example code",
        "syntax",
        "markdown",
    ]
    .iter()
    .any(|w| q.contains(&format!(" {w}")))
}

fn artist_name(name: &str) -> bool {
    name.split_whitespace().next().is_some_and(|first| {
        !matches!(
            first.to_lowercase().as_str(),
            "her" | "his" | "their" | "its" | "my" | "our" | "your" | "these" | "those"
        )
    })
}

fn escaped(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;")
}

/// Return a ready-to-place element for a verified photo. Use the public
/// page as the cache key, keeping provider thumbnail URLs out of the prompt.
pub fn image_element(page: &str, subject: &str) -> Option<String> {
    if !public_image_url(page)
        || subject.contains(['`', '<', '>'])
        || subject.contains(char::is_control)
    {
        return None;
    }
    let element = format!(
        r#"<Image url="{}" query="{}" />"#,
        escaped(page),
        escaped(subject)
    );
    composition::parse(&element, false).ok()?;
    Some(element)
}

type Archive<'a> = Option<(&'a Service, Uuid)>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetSpec {
    title: String,
    kind: String,
    who: String,
    unit: String,
    ids: Vec<usize>,
    tracks: bool,
}

/// What the layout itself asks for: forecasts for its Weather locations,
/// covers and track lists for albums whose node names the artist, and the
/// direct Image URLs to warm. An Image with neither resolves nothing.
fn collect_targets(doc: &Document) -> (Vec<TargetSpec>, Vec<String>) {
    let mut grouped: BTreeMap<(String, String, String, String), TargetSpec> = BTreeMap::new();
    let mut direct_urls = Vec::new();
    doc.root.walk(&mut |n| {
        if n.tag == "Image" && !n.get("url").is_empty() {
            let url = n.get("url");
            if public_image_url(url) && !direct_urls.iter().any(|u| u == url) {
                direct_urls.push(url.to_owned());
            }
            return;
        }
        let (title, kind, who, want_tracks) = match n.tag.as_str() {
            "Weather" => (n.get("location"), "weather", "", false),
            "Image" if matches!(n.get("kind"), "" | "album") => {
                (n.get("query"), "album", n.get("artist"), false)
            }
            "Tracks" => (n.get("album"), "album", n.get("artist"), true),
            _ => return,
        };
        if !searchable(title) || (kind == "album" && !(artist_name(who) && searchable(who))) {
            return;
        }
        let entry = grouped
            .entry((
                key(title),
                kind.to_owned(),
                key(who),
                n.get("unit").to_owned(),
            ))
            .or_insert_with(|| TargetSpec {
                title: title.to_owned(),
                kind: kind.to_owned(),
                who: who.to_owned(),
                unit: n.get("unit").to_owned(),
                ids: Vec::new(),
                tracks: false,
            });
        entry.ids.push(n.id);
        entry.tracks |= want_tracks;
    });
    (grouped.into_values().take(6).collect(), direct_urls)
}

/// The artist with the most albums in the layout. Their catalog is fetched
/// once; any other artist's albums use a title search.
fn main_artist(targets: &[TargetSpec]) -> Option<String> {
    let mut counts: BTreeMap<String, (usize, &str)> = BTreeMap::new();
    for t in targets.iter().filter(|t| t.kind == "album") {
        counts.entry(key(&t.who)).or_insert((0, &t.who)).0 += 1;
    }
    counts
        .into_values()
        .max_by_key(|(count, _)| *count)
        .map(|(_, who)| who.to_owned())
}

async fn bind_with<F, Fut>(
    targets: Vec<TargetSpec>,
    deadline: Instant,
    mut resolver: F,
) -> Resources
where
    F: FnMut(TargetSpec) -> Fut,
    Fut: std::future::Future<Output = Option<Resource>>,
{
    let requests = targets.into_iter().map(|spec| {
        let ids = spec.ids.clone();
        let fut = resolver(spec);
        async move {
            let resource = tokio::time::timeout_at(deadline, fut).await.ok().flatten();
            (ids, resource)
        }
    });
    let mut resources = Resources::new();
    let mut work = stream::iter(requests).buffer_unordered(3);
    while let Some((ids, resource)) = work.next().await {
        if let Some(resource) = resource {
            for id in ids.into_iter().take(4) {
                resources.insert(id, resource.clone());
            }
        }
    }
    resources
}

async fn bind(archive: Archive<'_>, net: &Net, doc: &Document, deadline: Instant) -> Resources {
    let (targets, direct_urls) = collect_targets(doc);
    let artist = main_artist(&targets);
    let catalog = match &artist {
        Some(artist) => {
            let catalog_deadline = (Instant::now() + Duration::from_secs(3)).min(deadline);
            tokio::time::timeout_at(catalog_deadline, catalog::catalog(net, artist))
                .await
                .ok()
                .flatten()
        }
        None => None,
    };
    let warm_direct = async {
        if let Some((photos, ws)) = archive {
            let budget = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(2500));
            if !budget.is_zero() {
                let warms = direct_urls.into_iter().take(4).map(|url| async move {
                    let _ = tokio::time::timeout(budget, photos.preview(ws, &url)).await;
                });
                futures_util::future::join_all(warms).await;
            }
        }
    };
    let (artist, catalog) = (artist.as_deref(), catalog.as_ref());
    let resolve_targets = bind_with(targets, deadline, |spec| async move {
        if spec.kind == "weather" {
            weather::forecast(net, &spec.title, &spec.unit).await
        } else {
            let data = catalog.filter(|_| artist.is_some_and(|a| key(a) == key(&spec.who)));
            catalog::lookup(
                archive,
                net,
                &spec.title,
                &spec.who,
                data,
                spec.tracks,
                deadline,
            )
            .await
        }
    });
    let (_, resources) = tokio::join!(warm_direct, resolve_targets);
    resources
}

fn attach(source: &str, data: &Resources) -> Option<String> {
    if data.is_empty() {
        return None;
    }
    let json = serde_json::to_string(data)
        .ok()?
        .replace('`', "\\u0060")
        .replace('<', "\\u003c");
    let result = format!("{source}{DATA}{json}");
    (result.len() <= 128 * 1024).then_some(result)
}

/// Bind the reply's own `ui` blocks. A reply without one stays as written.
async fn resolve(
    archive: Archive<'_>,
    net: &Net,
    reply: &str,
    deadline: Instant,
) -> Option<String> {
    let lines: Vec<_> = reply.lines().collect();
    let mut blocks = vec![];
    each_fence(&lines, |info, start, end| {
        if info[0].eq_ignore_ascii_case("ui") {
            blocks.push((start, end));
        }
    });
    let mut result = reply.split('\n').map(String::from).collect::<Vec<_>>();
    let mut changed = false;
    for (start, end) in blocks.into_iter().take(3).rev() {
        let source = lines[start + 1..end].join("\n");
        let source = source
            .split_once(DATA)
            .map_or(source.as_str(), |(raw, _)| raw);
        let Ok(doc) = composition::parse(source, false) else {
            continue;
        };
        let resources = bind(archive, net, &doc, deadline).await;
        if let Some(body) = attach(source, &resources) {
            result.splice(start + 1..end, [body]);
            changed = true;
        }
    }
    changed.then(|| result.join("\n"))
}

/// Recognize actual composition fences (including an in-flight streaming `ui`
/// fence), leaving quoted code examples alone.
pub fn has_images(text: &str) -> bool {
    if !text.contains("<Image") {
        return false;
    }
    let lines: Vec<_> = text.lines().collect();
    let mut found = false;
    each_fence_with_open(&lines, true, |info, start, end, _| {
        found |= info[0].eq_ignore_ascii_case("ui")
            && lines[start + 1..end]
                .iter()
                .any(|line| line.contains("<Image"));
    });
    found
}

/// A composed `<Image url=… query=…>`: the URL the preview route fetches
/// for it (see `linkpreview::previewable`), the subject it names, and what
/// kind of picture it is (its own `kind`, else its template's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposedImage {
    pub url: String,
    pub query: String,
    pub kind: String,
}

/// Each composed `<Image url=… query=…>` in the reply's `ui` blocks, once
/// per URL. Bound album covers are not included.
pub fn image_queries(text: &str) -> Vec<ComposedImage> {
    let mut out: Vec<ComposedImage> = Vec::new();
    if !text.contains("<Image") {
        return out;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    each_fence_with_open(&lines, true, |info, start, end, closed| {
        if !info[0].eq_ignore_ascii_case("ui") {
            return;
        }
        let Ok(doc) = composition::parse(&lines[start + 1..end].join("\n"), !closed) else {
            return;
        };
        collect_images(&doc, &doc.root, "", closed, &mut out);
    });
    out
}

/// A template's `kind` names its pictures' kind (a Shelf of films holds
/// posters) unless an Image names its own.
fn collect_images(
    doc: &Document,
    n: &composition::Node,
    inherited: &str,
    closed: bool,
    out: &mut Vec<ComposedImage>,
) {
    let kind = match n.get("kind") {
        "" => inherited,
        own => own,
    };
    if n.tag == "Image" {
        let bound = closed && matches!(doc.resources.get(&n.id), Some(Resource::Artwork { .. }));
        let url = n.get("url").trim();
        if !bound && public_image_url(url) && !out.iter().any(|i| i.url == url) {
            out.push(ComposedImage {
                url: url.to_owned(),
                query: n.get("query").to_owned(),
                kind: kind.to_owned(),
            });
        }
        return;
    }
    for child in &n.children {
        collect_images(doc, child, kind, closed, out);
    }
}

/// Words that say how a subject is pictured, not what it is.
const STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "and", "in", "on", "at", "for", "with", "to", "by", "from", "photo",
    "image", "picture", "exterior", "interior", "front", "side", "view", "shot",
];

/// Lowercase alphanumeric words without stopwords, with a plural `s` dropped.
fn significant(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty() && !STOPWORDS.contains(&w.as_str()))
        .map(|w| match w.strip_suffix('s') {
            Some(stem) if stem.len() > 2 => stem.to_owned(),
            _ => w,
        })
        .collect()
}

fn url_path(raw: &str) -> String {
    url::Url::parse(raw).map_or_else(
        |_| String::new(),
        |u| {
            percent_encoding::percent_decode_str(u.path())
                .decode_utf8_lossy()
                .into_owned()
        },
    )
}

/// Whether a fetched preview may stand for a composed `<Image url query>` of
/// `kind`. The picture must pass the shared image safety rules (at least 320
/// pixels on the short side, 200 for a poster or cover, aspect at most 3, not a developer site's card, no
/// logo, site artwork, placeholder or watermark). A page must also name the
/// subject: at least half (rounded up) of the query's significant words
/// appear in its title, address or description. A bare image has no page
/// to check, so safety alone decides.
pub fn depicts(query: &str, kind: &str, preview: &LinkPreview) -> bool {
    if preview.blob_key.is_empty() || preview.image_is_icon {
        return false;
    }
    let page = if preview.final_url.is_empty() {
        &preview.url
    } else {
        &preview.final_url
    };
    let candidate = TopicImageCandidate {
        source_url: page.clone(),
        image_path: String::new(),
        title: preview.title.clone(),
        site: preview.site.clone(),
        width: preview.image_width.and_then(|w| u32::try_from(w).ok()),
        height: preview.image_height.and_then(|h| u32::try_from(h).ok()),
    };
    // The image's own address counts as evidence for the logo words.
    if !usable_image(&candidate, &preview.image_source, kind) {
        return false;
    }
    // A direct image may be a search redirect. Check the final filename
    // in that case, and the actual asset (never the article slug) for pages.
    let image = if preview.kind == crate::linkpreview::KIND_IMAGE {
        page
    } else {
        &preview.image_source
    };
    if url::Url::parse(image).is_ok_and(|url| publisher_art(&url, page, &preview.site, query)) {
        return false;
    }
    if !wikimedia_file_names(image, query) {
        return false;
    }
    if preview.title.trim().is_empty() {
        return true;
    }
    let wanted = significant(query);
    if wanted.is_empty() {
        return true;
    }
    let mut evidence = significant(&preview.title);
    evidence.extend(significant(&url_path(&preview.url)));
    evidence.extend(significant(&url_path(&preview.final_url)));
    evidence.extend(significant(&preview.description));
    let found = wanted.iter().filter(|w| evidence.contains(w)).count();
    found * 2 >= wanted.len()
}

/// Wikimedia files are titled by what they show, so a file there must name
/// the subject. A page that only mentions it can lead with someone else:
/// Wikipedia's "List of accolades received by La La Land" passes the page
/// check but shows `Damien_Chazelle_(cropped).jpg`. Other hosts' filenames
/// are often opaque (`4f1c2b.jpg`) and prove nothing either way.
fn wikimedia_file_names(image: &str, query: &str) -> bool {
    let Ok(url) = url::Url::parse(image) else {
        return true;
    };
    if !url
        .host_str()
        .is_some_and(|h| h == "wikimedia.org" || h.ends_with(".wikimedia.org"))
    {
        return true;
    }
    let wanted = significant(query);
    if wanted.is_empty() {
        return true;
    }
    let path = url_path(image);
    let file = path.rsplit('/').next().unwrap_or_default();
    let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let named = significant(name);
    wanted.iter().any(|w| named.contains(w))
}

/// Provider output cannot supply resource snapshots. Only strip reserved
/// metadata in top-level ui blocks, leaving literal Markdown examples intact.
pub fn without_snapshots(reply: &str) -> String {
    if !reply.contains(DATA) {
        return reply.to_owned();
    }
    let mut lines: Vec<_> = reply.split('\n').collect();
    let mut ranges = Vec::new();
    each_fence(&lines, |info, start, end| {
        if info[0].eq_ignore_ascii_case("ui")
            && let Some(i) = lines[start + 1..end]
                .iter()
                .position(|l| l.starts_with("@data "))
        {
            ranges.push(start + 1 + i..end);
        }
    });
    for range in ranges.into_iter().rev() {
        lines.drain(range);
    }
    lines.join("\n")
}

/// Resolve outside the settlement transaction. Network errors and timeouts
/// always preserve the original answer. No arbitrary URL fetching here.
async fn enrich(archive: Archive<'_>, question: &str, reply: &str) -> Option<String> {
    enrich_at(archive, question, reply, Endpoints::public()).await
}

async fn enrich_at(
    archive: Archive<'_>,
    question: &str,
    reply: &str,
    at: Endpoints,
) -> Option<String> {
    if !allowed(question) || reply.len() > 128 * 1024 || reply.trim().is_empty() {
        return None;
    }
    if !reply.contains("<Weather") && !reply.contains("<Image") && !reply.contains("<Tracks") {
        return None;
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(6);
    resolve(archive, &Net { client, at }, reply, deadline).await
}
