//! Discover one explicitly free lead photograph. No search-engine snippets,
//! redirects, fair-use posters, arbitrary file hosts, cookies or browser retries.
use super::{Fetcher, MAX_IMAGE_BYTES, detect_image_type};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use vesper_proto::subject::Subject;

#[derive(Debug, Serialize, Deserialize)]
pub struct Credit {
    pub entity: String,
    pub source: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<(u32, u32)>,
}

fn lead(page: &Value, title: &str) -> Option<(String, String)> {
    if page["title"] != title
        || page["ns"] != 0
        || page["pageprops"].get("disambiguation").is_some()
    {
        return None;
    }
    let file = page["pageimage"].as_str()?;
    let id = page["pageprops"]["wikibase_item"].as_str()?;
    named_photo(title, file).then(|| (id.to_owned(), file.to_owned()))
}

fn named_photo(title: &str, file: &str) -> bool {
    let lower = file.to_lowercase().replace('_', " ");
    let compact = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    (lower.ends_with(".jpg") || lower.ends_with(".jpeg"))
        && !["logo", "collage", "montage", " and ", " with "]
            .iter()
            .any(|word| lower.contains(word))
        && compact(&lower).contains(&compact(&title.to_lowercase()))
}

// An exact name is insufficient when the question specifies a group. Check
// human status, membership or employment and a unique match before reading P18.
fn affiliated<'a>(entities: &'a Value, title: &str, group: &str) -> Option<(&'a str, &'a Value)> {
    let mut people = entities.as_object()?.iter().filter(|(_, e)| {
        let has = |prop: &str, id: &str| {
            e["claims"][prop].as_array().is_some_and(|claims| {
                claims.iter().any(|c| {
                    c["rank"] != "deprecated" && c["mainsnak"]["datavalue"]["value"]["id"] == id
                })
            })
        };
        e["labels"]["en"]["value"] == title
            && has("P31", "Q5")
            && (has("P108", group) || has("P463", group))
    });
    let (id, person) = people.next()?;
    people.next().is_none().then_some((id, person))
}

fn credit(info: &Value, entity: String) -> Option<Credit> {
    let meta = &info["extmetadata"];
    let value = |key: &str| meta[key]["value"].as_str();
    let license = value("LicenseShortName")?;
    let license_url = match license {
        "CC0" => "https://creativecommons.org/publicdomain/zero/1.0/".to_owned(),
        "Public domain" => "https://creativecommons.org/publicdomain/mark/1.0/".to_owned(),
        _ => {
            let (family, version) = license.rsplit_once(' ')?;
            let kind = match family {
                "CC BY" => "by",
                "CC BY-SA" => "by-sa",
                _ => return None,
            };
            if !matches!(version, "1.0" | "2.0" | "2.5" | "3.0" | "4.0") {
                return None;
            }
            let url = format!("https://creativecommons.org/licenses/{kind}/{version}/");
            if value("LicenseUrl")?
                .replacen("http://", "https://", 1)
                .trim_end_matches('/')
                != url.trim_end_matches('/')
            {
                return None;
            }
            url
        }
    };
    let raw = value("Attribution")
        .filter(|s| !s.is_empty())
        .or_else(|| value("Artist"))?;
    let fragment = scraper::Html::parse_fragment(raw);
    let author = fragment
        .root_element()
        .text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    let source = info["descriptionurl"].as_str()?;
    if author.is_empty()
        || author.len() > 180
        || !source.starts_with("https://commons.wikimedia.org/wiki/File:")
    {
        return None;
    }
    Some(Credit {
        entity,
        source: source.into(),
        author,
        license: license.into(),
        license_url,
        dimensions: None,
    })
}

impl Fetcher {
    async fn commons_bytes(&self, url: Url, limit: usize) -> Option<Vec<u8>> {
        let mut res = self
            .client
            .get(url)
            .header(
                "User-Agent",
                "Vesper/1.0 (https://github.com/liamphmurphy/vesper; chat photographs)",
            )
            .send()
            .await
            .ok()?;
        if res.status() != reqwest::StatusCode::OK
            || res.content_length().is_some_and(|n| n > limit as u64)
        {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.ok()? {
            if body.len() + chunk.len() > limit {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        Some(body)
    }

    async fn wiki_page(&self, api: &str, title: &str) -> Option<Value> {
        let mut url = Url::parse(api).ok()?;
        url.query_pairs_mut().append_pair("titles", title);
        let bytes = self.commons_bytes(url, 256 * 1024).await?;
        let mut doc: Value = serde_json::from_slice(&bytes).ok()?;
        Some(doc["query"]["pages"].get_mut(0)?.take())
    }

    async fn wikidata(&self, action: &str, key: &str, value: &str) -> Option<Value> {
        let mut url = Url::parse("https://www.wikidata.org/w/api.php?format=json").ok()?;
        url.query_pairs_mut()
            .append_pair("action", action)
            .append_pair(key, value);
        if action == "wbsearchentities" {
            url.query_pairs_mut()
                .append_pair("language", "en")
                .append_pair("limit", "6");
        } else {
            url.query_pairs_mut()
                .append_pair("languages", "en")
                .append_pair("props", "labels|claims");
        }
        serde_json::from_slice(&self.commons_bytes(url, 1024 * 1024).await?).ok()
    }

    async fn qualified_photo(&self, title: &str, group: &str) -> Option<(String, String)> {
        let (page, candidates) = tokio::join!(
            self.wiki_page("https://en.wikipedia.org/w/api.php?action=query&format=json&formatversion=2&prop=pageprops&ppprop=wikibase_item%7Cdisambiguation",group),
            self.wikidata("wbsearchentities","search",title)
        );
        let page = page?;
        if page["title"] != group
            || page["ns"] != 0
            || page["pageprops"].get("disambiguation").is_some()
        {
            return None;
        }
        let id = page["pageprops"]["wikibase_item"].as_str()?;
        let ids = candidates?["search"]
            .as_array()?
            .iter()
            .filter(|c| c["label"] == title)
            .filter_map(|c| c["id"].as_str())
            .take(6)
            .collect::<Vec<_>>()
            .join("|");
        if ids.is_empty() {
            return None;
        }
        let data = self.wikidata("wbgetentities", "ids", &ids).await?;
        let (person, item) = affiliated(&data["entities"], title, id)?;
        let file = item["claims"]["P18"]
            .as_array()?
            .iter()
            .filter(|c| c["rank"] != "deprecated")
            .filter_map(|c| c["mainsnak"]["datavalue"]["value"].as_str())
            .find(|f| named_photo(title, f))?;
        Some((person.to_owned(), file.to_owned()))
    }

    pub async fn subject_photo(&self, subject: &Subject) -> Option<(Credit, Vec<u8>)> {
        let title = subject.title.as_str();
        let (entity, file) = if let Some(group) = &subject.affiliation {
            self.qualified_photo(title, group).await?
        } else {
            let page = self.wiki_page("https://en.wikipedia.org/w/api.php?action=query&format=json&formatversion=2&prop=pageimages%7Cpageprops&piprop=name&pilicense=free&ppprop=wikibase_item%7Cdisambiguation", title).await?;
            lead(&page, title)?
        };
        let page = self.wiki_page("https://commons.wikimedia.org/w/api.php?action=query&format=json&formatversion=2&prop=imageinfo&iiprop=url%7Csize%7Cextmetadata&iiurlwidth=800&iiextmetadatafilter=Artist%7CAttribution%7CLicenseShortName%7CLicenseUrl", &format!("File:{file}")).await?;
        let info = &page["imageinfo"][0];
        let mut credit = credit(info, entity)?;
        let url = Url::parse(info["thumburl"].as_str()?).ok()?;
        if url.scheme() != "https"
            || !matches!(
                url.host_str()?,
                "upload.wikimedia.org" | "thumb.wikimedia.org"
            )
            || !url.path().starts_with("/wikipedia/commons/")
            || url.port().is_some()
        {
            return None;
        }
        let bytes = self.commons_bytes(url, MAX_IMAGE_BYTES).await?;
        if detect_image_type(&bytes) != Some("image/jpeg") {
            return None;
        }
        let (w, h) = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        if w.min(h) < 360 || w.max(h) > 2400 || w.max(h) > w.min(h) * 3 {
            return None;
        }
        credit.dimensions = Some((w, h));
        // A valid JPEG header alone doesn't guarantee a decodable thumbnail.
        let bytes = tokio::task::spawn_blocking(move || {
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
            Some(bytes)
        })
        .await
        .ok()??;
        Some((credit, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reject_wrong_people_and_ambiguous_or_nonfree_images() {
        let mut page = json!({"ns":0,"title":"Florence Pugh","pageprops":{"wikibase_item":"Q1"},"pageimage":"Florence_Pugh_2026.jpg"});
        assert!(lead(&page, "Florence Pugh").is_some());
        assert!(lead(&page, "Courtney Miller").is_none());
        for file in [
            "Zach_Braff.jpg",
            "Florence_Pugh_and_other.jpg",
            "Florence_Pugh.svg",
        ] {
            page["pageimage"] = json!(file);
            assert!(lead(&page, "Florence Pugh").is_none());
        }
        let mut info = json!({"descriptionurl":"https://commons.wikimedia.org/wiki/File:Photo.jpg","extmetadata":{
            "LicenseShortName":{"value":"CC BY-SA 4.0"},"LicenseUrl":{"value":"https://creativecommons.org/licenses/by-sa/4.0/"},"Artist":{"value":"<a>Photo &amp; Co</a>"}
        }});
        assert_eq!(credit(&info, "Q1".into()).unwrap().author, "Photo & Co");
        info["extmetadata"]["LicenseUrl"]["value"] =
            json!("http://creativecommons.org/licenses/by-sa/4.0/");
        assert!(
            credit(&info, "Q1".into())
                .unwrap()
                .license_url
                .starts_with("https://")
        );
        info["extmetadata"]["LicenseShortName"]["value"] = json!("Fair use");
        assert!(credit(&info, "Q1".into()).is_none());
    }
}

#[test]
fn membership_must_disambiguate_exactly_one_person() {
    use serde_json::json;
    let claim = |id: &str| json!([{"mainsnak":{"datavalue":{"value":{"id":id}}}}]);
    let person = |id: &str| json!({"labels":{"en":{"value":"Courtney Miller"}},"claims":{"P31":claim("Q5"),"P463":claim(id)}});
    let mut data = json!({"Q1":person("Q7"),"Q2":person("Q621606")});
    assert_eq!(
        affiliated(&data, "Courtney Miller", "Q621606").unwrap().0,
        "Q2"
    );
    assert!(affiliated(&data, "Courtney Miller", "Q9").is_none());
    data["Q1"] = person("Q621606");
    assert!(affiliated(&data, "Courtney Miller", "Q621606").is_none());
}
