//! Match the requested edition in the artist's catalog. A title search
//! alone often ranks singles, covers and tribute albums ahead of the album.
use super::{get, key, public_term};
use reqwest::Client;
use serde_json::Value;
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

pub(super) async fn catalog(client: &Client, question: &str, artist: &str) -> Option<Value> {
    if !public_term(question, artist) {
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

pub(super) async fn lookup(
    client: &Client,
    question: &str,
    title: &str,
    artist: &str,
    kind: &str,
    catalog: Option<&Value>,
    tracks: bool,
) -> Option<Resource> {
    if matches!(kind, "movie" | "ebook") && public_term(question, title) {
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
        return art(item, title, vec![]);
    }
    let data;
    let catalog = if let Some(c) = catalog {
        c
    } else {
        if !public_term(question, title) {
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
    if tracks
        && let Some(id) = item["collectionId"].as_u64()
        && let Some(body) = get(
            client,
            LOOKUP,
            &[
                ("id", &id.to_string()),
                ("entity", "song"),
                ("country", "US"),
            ],
        )
        .await
    {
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
