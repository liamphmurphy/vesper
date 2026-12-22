//! Match the requested edition in the artist's catalog. A title search
//! alone often ranks singles, covers and tribute albums ahead of the album.
use super::{Archive, Terms, get, key};
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;
use vesper_proto::composition::Resource;

const SEARCH: &str = "https://itunes.apple.com/search";
const LOOKUP: &str = "https://itunes.apple.com/lookup";

fn records(data: &Value) -> impl Iterator<Item = &Value> {
    data["results"].as_array().into_iter().flatten()
}

fn art(item: &Value, title: &str, tracks: Vec<String>) -> Option<Resource> {
    let url = item["artworkUrl100"].as_str()?;
    let url = url.replace("100x100bb", "600x600bb");
    let source = item["collectionViewUrl"]
        .as_str()
        .or_else(|| item["trackViewUrl"].as_str())?;
    if !url::Url::parse(&url)
        .ok()?
        .host_str()?
        .ends_with(".mzstatic.com")
        || !url.starts_with("https://")
        || !super::valid(source)
    {
        return None;
    }
    Some(Resource::Artwork {
        title: title.to_owned(),
        artist: item["artistName"].as_str()?.to_owned(),
        url,
        source: source.to_owned(),
        tracks,
    })
}

pub(super) async fn catalog(client: &Client, terms: Terms<'_>, artist: &str) -> Option<Value> {
    if !terms.permits(artist) {
        return None;
    }
    let search = get(
        client,
        SEARCH,
        &[("term", artist), ("entity", "musicArtist"), ("limit", "5")],
    )
    .await?;
    let id = records(&search).find(|r| {
        r["artistName"]
            .as_str()
            .is_some_and(|n| key(n) == key(artist))
    })?["artistId"]
        .as_u64()?;
    let data = get(
        client,
        LOOKUP,
        &[
            ("id", &id.to_string()),
            ("entity", "album"),
            ("limit", "200"),
            ("country", "US"),
        ],
    )
    .await?;
    Some(data)
}

pub(super) fn albums<'a>(
    data: &'a Value,
    artist: &'a str,
) -> impl Iterator<Item = (&'a str, &'a Value)> {
    records(data).filter_map(move |r| {
        let name = r["collectionName"].as_str()?;
        ((artist.is_empty() || key(r["artistName"].as_str()?) == key(artist))
            && r["collectionType"] == "Album"
            && !name.ends_with(" - Single"))
        .then_some((name, r))
    })
}

async fn warm_artwork(archive: Archive<'_>, url: &str, deadline: Instant) {
    let Some((photos, ws)) = archive else {
        return;
    };
    if url.is_empty() {
        return;
    }
    let budget = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(2500));
    if !budget.is_zero() {
        let _ = tokio::time::timeout(budget, photos.preview(ws, url)).await;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn lookup(
    archive: Archive<'_>,
    client: &Client,
    terms: Terms<'_>,
    title: &str,
    artist: &str,
    kind: &str,
    catalog: Option<&Value>,
    tracks: bool,
    deadline: Instant,
) -> Option<Resource> {
    if matches!(kind, "movie" | "ebook") && terms.permits(title) {
        let data = get(
            client,
            SEARCH,
            &[("term", title), ("entity", kind), ("limit", "10")],
        )
        .await?;
        let item = records(&data).find(|r| {
            r["trackName"]
                .as_str()
                .is_some_and(|v| key(v) == key(title))
                && (artist.is_empty()
                    || r["artistName"]
                        .as_str()
                        .is_some_and(|v| key(v) == key(artist)))
        })?;
        let result = art(item, title, vec![])?;
        if let Resource::Artwork { url, .. } = &result {
            warm_artwork(archive, url, deadline).await;
        }
        return Some(result);
    }
    let data;
    let catalog = if let Some(c) = catalog {
        c
    } else {
        if !terms.permits(title) {
            return None;
        }
        data = get(
            client,
            SEARCH,
            &[("term", title), ("entity", "album"), ("limit", "50")],
        )
        .await?;
        &data
    };
    let (name, item) = albums(catalog, artist).find(|(name, _)| key(name) == key(title))?;
    let mut result = art(item, name, vec![])?;
    let art_url = match &result {
        Resource::Artwork { url, .. } => url.clone(),
        _ => String::new(),
    };
    let song_budget = deadline.saturating_duration_since(Instant::now());
    let fetch_songs = async {
        if tracks
            && !song_budget.is_zero()
            && let Some(id) = item["collectionId"].as_u64()
        {
            tokio::time::timeout(
                song_budget,
                get(
                    client,
                    LOOKUP,
                    &[
                        ("id", &id.to_string()),
                        ("entity", "song"),
                        ("country", "US"),
                    ],
                ),
            )
            .await
            .ok()
            .flatten()
            .map(|body| (id, body))
        } else {
            None
        }
    };
    // Warm the cover preview concurrently with the track list lookup so the
    // JPEG download is already cached in link_previews before settlement commits.
    let (_, song_body) = tokio::join!(warm_artwork(archive, &art_url, deadline), fetch_songs);
    if let Some((id, body)) = song_body {
        let songs: Vec<_> = records(&body)
            .filter(|r| r["collectionId"] == id && r["kind"] == "song")
            .take(50)
            .filter_map(|r| Some(r["trackName"].as_str()?.chars().take(140).collect()))
            .collect();
        if let Resource::Artwork { tracks, .. } = &mut result {
            *tracks = songs;
        }
    }
    Some(result)
}
