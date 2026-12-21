//! Discover explicitly free photographs: one lead portrait for a subject, or
//! a full-text search of Commons for an event or appearance. No search-engine
//! snippets, redirects, fair-use posters, arbitrary file hosts, cookies or
//! browser retries.
use super::{Fetcher, MAX_IMAGE_BYTES, detect_image_type, image_dimensions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use vesper_proto::subject::Subject;

pub const COMMONS_API: &str = "https://commons.wikimedia.org/w/api.php";

/// Results a search may return; the caller keeps the few that match.
pub const MAX_SEARCH_RESULTS: usize = 12;

/// A search Commons could not answer: no response, an unreadable body, or
/// an API error in a 200 reply such as `cirrussearch-too-busy-error`. An
/// empty result list is a verdict that nothing matched; this is not.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Commons search unavailable: {0}")]
pub struct SearchUnavailable(pub String);

/// The API error CirrusSearch returns when it sheds load for a client.
const SEARCH_BUSY: &str = "cirrussearch-too-busy-error";

/// One short pause usually clears a busy rejection; a second one is an
/// outage to report rather than wait out.
const SEARCH_BUSY_RETRY: std::time::Duration = std::time::Duration::from_millis(750);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Credit {
    pub entity: String,
    pub source: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<(u32, u32)>,
}

/// A licensed Commons file a search matched. Nothing is downloaded yet:
/// [`Fetcher::commons_thumbnail`] fetches the chosen ones.
#[derive(Debug, Clone, PartialEq)]
pub struct CommonsPhoto {
    /// The file name without its `File:` prefix.
    pub file: String,
    /// The uploader's description, as plain text.
    pub description: String,
    /// Categories can document clothing omitted from the event caption.
    pub categories: String,
    pub credit: Credit,
    pub thumb_url: String,
    /// The thumbnail's pixel size as reported by Commons.
    pub width: u32,
    pub height: u32,
}

fn plain_text(html: &str) -> String {
    scraper::Html::parse_fragment(html)
        .root_element()
        .text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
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
    let author = plain_text(raw);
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
        let page = self.wiki_page(&format!("{}?action=query&format=json&formatversion=2&prop=imageinfo&iiprop=url%7Csize%7Cextmetadata&iiurlwidth=800&iiextmetadatafilter=Artist%7CAttribution%7CLicenseShortName%7CLicenseUrl", self.commons_api), &format!("File:{file}")).await?;
        let info = &page["imageinfo"][0];
        let mut credit = credit(info, entity)?;
        let (bytes, dimensions) = self.commons_thumbnail(info["thumburl"].as_str()?).await?;
        credit.dimensions = Some(dimensions);
        Some((credit, bytes))
    }

    /// Full-text search of Commons for licensed JPEG photographs matching
    /// `query`, in the order Commons ranks them. Each result still has to pass
    /// the caller's identity and context checks before it is shown. A busy
    /// rejection is retried once; any other failure is reported as such so
    /// the caller doesn't mistake an outage for "nothing matched".
    pub async fn commons_search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<CommonsPhoto>, SearchUnavailable> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            return Ok(vec![]);
        }
        let Ok(mut url) = Url::parse(&self.commons_api) else {
            return Err(SearchUnavailable("invalid API URL".into()));
        };
        url.query_pairs_mut()
            .append_pair("action", "query")
            .append_pair("format", "json")
            .append_pair("formatversion", "2")
            .append_pair("generator", "search")
            .append_pair("gsrsearch", &format!("{query} filetype:bitmap"))
            .append_pair("gsrnamespace", "6")
            .append_pair("gsrlimit", &limit.clamp(1, MAX_SEARCH_RESULTS).to_string())
            .append_pair("prop", "imageinfo")
            .append_pair("iiprop", "url|size|mime|extmetadata")
            .append_pair("iiurlwidth", "1280")
            .append_pair(
                "iiextmetadatafilter",
                "Artist|Attribution|LicenseShortName|LicenseUrl|ImageDescription|Categories",
            );
        let mut doc = self.search_document(url.clone()).await;
        if matches!(&doc, Err(SearchUnavailable(code)) if code == SEARCH_BUSY) {
            tokio::time::sleep(SEARCH_BUSY_RETRY).await;
            doc = self.search_document(url).await;
        }
        let doc = doc?;
        let mut pages: Vec<&Value> = doc["query"]["pages"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        // formatversion=2 returns pages in id order; `index` is the search rank.
        pages.sort_by_key(|p| p["index"].as_u64().unwrap_or(u64::MAX));
        Ok(pages
            .into_iter()
            .filter_map(|page| {
                let file = page["title"].as_str()?.strip_prefix("File:")?;
                let info = &page["imageinfo"][0];
                if info["mime"] != "image/jpeg" {
                    return None;
                }
                let credit = credit(info, String::new())?;
                let thumb_url = info["thumburl"].as_str()?;
                self.commons_thumb_url(thumb_url)?;
                let width = u32::try_from(info["thumbwidth"].as_u64()?).ok()?;
                let height = u32::try_from(info["thumbheight"].as_u64()?).ok()?;
                let description = info["extmetadata"]["ImageDescription"]["value"]
                    .as_str()
                    .map(plain_text)
                    .unwrap_or_default();
                Some(CommonsPhoto {
                    file: file.to_owned(),
                    description: description.chars().take(300).collect(),
                    categories: info["extmetadata"]["Categories"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(1024)
                        .collect(),
                    credit,
                    thumb_url: thumb_url.to_owned(),
                    width,
                    height,
                })
            })
            .collect())
    }

    /// One search request. MediaWiki reports API errors in a 200 body, so a
    /// parsed document is only a result when it carries no `error`.
    async fn search_document(&self, url: Url) -> Result<Value, SearchUnavailable> {
        let bytes = self
            .commons_bytes(url, 1024 * 1024)
            .await
            .ok_or_else(|| SearchUnavailable("no response".into()))?;
        let doc: Value = serde_json::from_slice(&bytes)
            .map_err(|_| SearchUnavailable("unreadable response".into()))?;
        match doc["error"]["code"].as_str() {
            Some(code) => Err(SearchUnavailable(code.to_owned())),
            None => Ok(doc),
        }
    }

    /// Accepts only Commons' own upload hosts. Tests run against a local
    /// server, which the unguarded fetcher allows.
    fn commons_thumb_url(&self, raw: &str) -> Option<Url> {
        let url = Url::parse(raw).ok()?;
        if !self.guard {
            return Some(url);
        }
        (url.scheme() == "https"
            && matches!(
                url.host_str()?,
                "upload.wikimedia.org" | "thumb.wikimedia.org"
            )
            && url.path().starts_with("/wikipedia/commons/")
            && url.port().is_none())
        .then_some(url)
    }

    /// Downloads a Commons thumbnail: a decodable JPEG of a usable size.
    pub async fn commons_thumbnail(&self, thumb_url: &str) -> Option<(Vec<u8>, (u32, u32))> {
        let url = self.commons_thumb_url(thumb_url)?;
        let bytes = self.commons_bytes(url, MAX_IMAGE_BYTES).await?;
        if detect_image_type(&bytes) != Some("image/jpeg") {
            return None;
        }
        let (w, h) = image_dimensions(&bytes)?;
        if w.min(h) < 360 || w.max(h) > 2400 || w.max(h) > w.min(h) * 3 {
            return None;
        }
        // A valid JPEG header alone doesn't guarantee a decodable thumbnail.
        let bytes = tokio::task::spawn_blocking(move || {
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
            Some(bytes)
        })
        .await
        .ok()??;
        Some((bytes, (w, h)))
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
