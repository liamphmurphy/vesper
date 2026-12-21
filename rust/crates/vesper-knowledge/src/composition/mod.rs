//! Bind public resources once, before the assistant message is stored.
//! Search for short user-named terms only. A follow-up can reuse a single
//! subject, never the full prompt, earlier messages or Space context.
mod catalog;
mod estimate;
pub use estimate::recover_estimate;
#[cfg(test)]
mod tests;
mod turn;
pub use turn::VisualTurn;
mod weather;

use crate::linkpreview::{each_fence, valid};
use crate::photos::{Request, Service};
use futures_util::{StreamExt, stream};
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock, time::Duration};
use uuid::Uuid;
use vesper_proto::composition::{self, DATA, Document, Resources};
use vesper_proto::photos::{Intent, Plan};

async fn get(client: &Client, url: &'static str, args: &[(&str, &str)]) -> Option<Value> {
    let mut response = client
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

fn public_term(question: &str, term: &str) -> bool {
    (2..=84).contains(&term.len())
        && term.split_whitespace().count() <= 9
        && term
            .chars()
            .all(|c| c.is_alphanumeric() || " -'’&.,".contains(c))
        && !key(term).is_empty()
        && format!(" {} ", key(question)).contains(&format!(" {} ", key(term)))
}

#[derive(Clone, Copy)]
struct Terms<'a> {
    question: &'a str,
    previous: Option<&'a str>,
}

impl Terms<'_> {
    fn permits(self, term: &str) -> bool {
        public_term(self.question, term)
            || self
                .previous
                .is_some_and(|name| key(term) == key(name) && public_term(name, term))
    }
}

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

fn location(q: &str) -> Option<&str> {
    static LOCATION: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:what(?:'s| is) (?:the )?)?(?:current |today.s )?(?:weather|forecast|temperature)(?: (?:in|for|at))? ([\pL .,'’-]{2,65}?)(?: (?:right now|today|now))?[?.!]*$").ok()
    });
    let loc = LOCATION.as_ref()?.captures(q.trim())?.get(1)?.as_str();
    (loc.split_whitespace().count() <= 5
        && !["tomorrow", "next ", "week", "yesterday", "this ", " or "]
            .iter()
            .any(|w| loc.to_lowercase().contains(w)))
    .then_some(loc)
}

fn performer(q: &str) -> Option<&str> {
    static ARTIST: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:please )?(?:compare|describe|rank|show me|tell me about|list|what are|how do|what do you think of) (?:the )?)?(?:albums (?:by|of) )?([\pL. -]{2,46}?)(?:['’]s (?:.*)| (?:studio )?albums[.?!]*$)").ok()
    });
    let name = ARTIST.as_ref()?.captures(q.trim())?.get(1)?.as_str();
    (artist_name(name) && name.split_whitespace().count() <= 4 && public_term(q, name))
        .then_some(name)
}

fn artist_name(name: &str) -> bool {
    name.split_whitespace().next().is_some_and(|first| {
        !matches!(
            first.to_lowercase().as_str(),
            "her" | "his" | "their" | "its" | "my" | "our" | "your" | "these" | "those"
        )
    })
}

fn album_request(q: &str) -> bool {
    let normalized = key(q);
    normalized
        .split_whitespace()
        .any(|w| matches!(w, "album" | "albums" | "discography" | "records"))
        || (normalized.starts_with("compare ")
            && (normalized.contains(" and ") || normalized.contains(" vs ")))
}

fn escaped(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;")
}

/// Return a ready-to-place element for a verified photo. Use the public
/// page as the cache key, keeping provider thumbnail URLs out of the prompt.
pub fn image_element(page: &str, subject: &str) -> Option<String> {
    if !crate::linkpreview::public_image_url(page)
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

async fn photograph(
    archive: Archive<'_>,
    terms: Terms<'_>,
    title: &str,
) -> Option<composition::Resource> {
    let (photos, workspace_id) = archive?;
    if !terms.permits(title) {
        return None;
    }
    let plan = Plan::requested(title, Intent::Photos, "", 1);
    let resolved = photos
        .resolve(Request {
            workspace_id,
            search: plan.search_query(),
            plan,
            subject: None,
            candidates: vec![],
            history: vec![],
            keep_order: false,
            budget: Duration::from_secs(3),
        })
        .await
        .ok()?;
    let item = resolved.items.into_iter().next()?;
    // The existing photo service has already checked and cached this
    // Commons file, including the author and license in the credit.
    Some(composition::Resource::Artwork {
        title: title.into(),
        artist: item.source,
        url: item.page_url.clone(),
        source: item.page_url,
        tracks: vec![],
    })
}

async fn bind(
    archive: Archive<'_>,
    client: &Client,
    terms: Terms<'_>,
    doc: &Document,
    artist: &str,
    catalog: Option<&Value>,
) -> Resources {
    let q = terms.question;
    let mut targets = BTreeMap::new();
    let mut tracks = false;
    doc.root.walk(&mut |n| {
        let (title, kind) = match n.tag.as_str() {
            "Weather" => (n.get("location"), "weather"),
            "Image" if n.get("url").is_empty() => (n.get("query"), n.get("kind")),
            "Tracks" => {
                tracks = true;
                (n.get("album"), "album")
            }
            _ => return,
        };
        let kind = match kind {
            "" if artist.is_empty() && n.get("artist").is_empty() && !music(q) => "photo",
            "" => "album",
            _ => kind,
        };
        let who = if !artist_name(n.get("artist")) {
            artist
        } else {
            n.get("artist")
        };
        let target = (
            title.to_owned(),
            kind.to_owned(),
            who.to_owned(),
            n.get("unit").to_owned(),
        );
        targets.entry(target).or_insert_with(Vec::new).push(n.id);
    });
    let requests = targets
        .into_iter()
        .take(6)
        .map(|((title, kind, who, unit), ids)| async move {
            let resource = if kind == "weather" {
                weather::forecast(client, q, &title, &unit).await
            } else if kind == "photo" {
                photograph(archive, terms, &title).await
            } else {
                let data = if key(&who) == key(artist) {
                    catalog
                } else {
                    None
                };
                catalog::lookup(client, terms, &title, &who, &kind, data, tracks).await
            };
            (ids, resource)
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

fn default_albums(data: &Value, artist: &str, q: &str, answer: &str) -> Option<String> {
    let prompt = format!(" {} ", key(q));
    let body = format!(" {} ", key(answer));
    let mut names: Vec<_> = catalog::albums(data, artist)
        .filter_map(|(title, record)| {
            let k = key(title);
            let term = format!(" {k} ");
            if (k == key(artist)
                && prompt.matches(&term).count() < 2
                && !answer.contains(&format!("*{title}*")))
                || k.len() < 2
                || title.contains(['<', '>', '`', '\n', '\r'])
                || record["trackCount"].as_u64()? < 5
            {
                return None;
            }
            let order = prompt
                .find(&term)
                .map(|i| (0, i))
                .or_else(|| body.find(&term).map(|i| (1, i)))?;
            Some((order, title))
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        return None;
    }
    let mut layout = String::from("<Grid columns={2}>\n");
    for (_, title) in names.into_iter().take(4) {
        layout.push_str(&format!(
            "<Column><Image artist=\"{}\" query=\"{}\"/><Caption>{title}</Caption></Column>\n",
            escaped(artist),
            escaped(title)
        ));
    }
    layout.push_str("</Grid>");
    Some(layout)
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

fn music(text: &str) -> bool {
    key(text).split_whitespace().any(|s| {
        matches!(
            s,
            "album" | "albums" | "record" | "tracks" | "discography" | "music" | "songs"
        )
    })
}

async fn resolve(
    archive: Archive<'_>,
    client: &Client,
    terms: Terms<'_>,
    reply: &str,
) -> Option<String> {
    let q = terms.question;
    let lines: Vec<_> = reply.lines().collect();
    let mut blocks = vec![];
    let mut other = false;
    each_fence(&lines, |info, start, end| {
        if info[0].eq_ignore_ascii_case("ui") {
            blocks.push((start, end));
        } else {
            other = true;
        }
    });
    let mut artist = performer(q)
        .or_else(|| {
            terms.previous.filter(|_| {
                music(q)
                    && key(q)
                        .split_whitespace()
                        .any(|w| matches!(w, "her" | "his" | "their" | "its"))
            })
        })
        .filter(|_| album_request(q) && (music(q) || music(reply) || !blocks.is_empty()))
        .unwrap_or_default()
        .to_string();
    if !blocks.is_empty() {
        let mut result = reply.split('\n').map(String::from).collect::<Vec<_>>();
        for (start, end) in blocks.into_iter().take(3).rev() {
            let source = lines[start + 1..end].join("\n");
            let source = source
                .split_once(DATA)
                .map_or(source.as_str(), |(raw, _)| raw);
            let Ok(doc) = composition::parse(source, false) else {
                continue;
            };
            let mut needs_catalog = false;
            doc.root.walk(&mut |n| {
                if (n.tag == "Tracks"
                    || (n.tag == "Image" && matches!(n.get("kind"), "" | "album")))
                    && n.get("url").is_empty()
                {
                    needs_catalog = true;
                    if artist.is_empty()
                        && artist_name(n.get("artist"))
                        && terms.permits(n.get("artist"))
                    {
                        artist = n.get("artist").into();
                    }
                }
            });
            let data = if needs_catalog {
                catalog::catalog(client, terms, &artist).await
            } else {
                None
            };
            let resources = bind(archive, client, terms, &doc, &artist, data.as_ref()).await;
            let body = attach(source, &resources).unwrap_or_else(|| source.to_owned());
            result.splice(start + 1..end, [body]);
        }
        return Some(result.join("\n"));
    }
    if other || reply.contains("```") || reply.contains("![") {
        return None;
    }
    let mut catalog = None;
    let raw = reply.trim();
    let bare =
        (raw.starts_with("<Weather ") || raw.starts_with("<Image ") || raw.starts_with("<Row>"))
            && composition::parse(raw, false)
                .is_ok_and(|doc| doc.root.children.iter().all(|n| n.tag != "#"));
    let source = if let Some(place) = location(q) {
        format!("<Weather location=\"{}\" />", escaped(place))
    } else if !artist.is_empty() {
        catalog = catalog::catalog(client, terms, &artist).await;
        default_albums(catalog.as_ref()?, &artist, q, reply)?
    } else {
        return None;
    };
    let doc = composition::parse(&source, false).ok()?;
    let resources = bind(archive, client, terms, &doc, &artist, catalog.as_ref()).await;
    let body = attach(&source, &resources)?;
    let block = format!("```ui\n{body}\n```");
    Some(if bare {
        block
    } else {
        format!("{block}\n\n{reply}")
    })
}

/// Recognize actual composition fences, leaving quoted code examples alone.
pub fn has_images(text: &str) -> bool {
    if !text.contains("<Image") {
        return false;
    }
    let lines: Vec<_> = text.lines().collect();
    let mut found = false;
    each_fence(&lines, |info, start, end| {
        found |= info[0].eq_ignore_ascii_case("ui")
            && lines[start + 1..end]
                .iter()
                .any(|line| line.contains("<Image"));
    });
    found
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
async fn enrich(
    archive: Option<(&Service, Uuid)>,
    question: &str,
    reply: &str,
    previous: Option<&str>,
) -> Option<String> {
    if !turn::eligible(question) || reply.len() > 128 * 1024 || reply.trim().is_empty() {
        return None;
    }
    if !reply.contains("<Weather")
        && !reply.contains("<Image")
        && !reply.contains("<Tracks")
        && location(question).is_none()
        && !album_request(question)
    {
        return None;
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    tokio::time::timeout(
        Duration::from_secs(6),
        resolve(archive, &client, Terms { question, previous }, reply),
    )
    .await
    .ok()
    .flatten()
}
