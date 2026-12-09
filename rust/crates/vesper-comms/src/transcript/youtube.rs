//! YouTube transcript fetching, caption XML parsing, and rendering.
//! Ported from `server/internal/transcript/youtube.go`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use url::Url;
use vesper_core::error::AppError;
use vesper_core::youtube::video_id;

use super::cache::Flight;

/// Bounds the rendered transcript a chat receives.
pub const DEFAULT_MAX_CHARS: usize = 60_000;
const MAX_PAGE_BYTES: usize = 4 << 20;
const MAX_TRACK_BYTES: usize = 4 << 20;
/// The Android client's player response still lists caption tracks whose URLs
/// work without a proof-of-origin token; the web client's don't.
const ANDROID_CLIENT_VERSION: &str = "20.10.38";

#[allow(clippy::expect_used)]
static API_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""INNERTUBE_API_KEY":\s*"([A-Za-z0-9_-]+)""#).expect("re"));
#[allow(clippy::expect_used)]
static TAGS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("re"));

/// One caption line, `start` and `dur` in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub start: f64,
    pub dur: f64,
    pub text: String,
}

/// A video's captions in one language.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub length_seconds: i32,
    pub language: String,
    /// YouTube's speech recognition rather than uploaded captions.
    pub auto_generated: bool,
    /// Other caption languages the video has.
    pub languages: Vec<String>,
    pub lines: Vec<Line>,
}

/// Output of [`render`].
#[derive(Debug, Clone, PartialEq)]
pub struct RenderOutput {
    pub text: String,
    pub cut: f64,
    pub truncated: bool,
}

/// Fetches YouTube transcripts with in-flight deduplication and TTL caching.
#[derive(Debug, Clone)]
pub struct YouTube {
    pub(crate) inner: Arc<YouTubeInner>,
}

#[derive(Debug)]
pub(crate) struct YouTubeInner {
    pub(crate) http: Client,
    pub(crate) base_url: String,
    pub(crate) flights: Mutex<HashMap<String, Arc<Flight>>>,
}

impl Default for YouTube {
    fn default() -> Self {
        Self::new()
    }
}

impl YouTube {
    /// Returns a fetcher with a bounded HTTP client.
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self::with_client(http, "https://www.youtube.com")
    }

    /// Returns a fetcher with a custom HTTP client and base URL (e.g. for tests).
    pub fn with_client(http: Client, base_url: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(YouTubeInner {
                http,
                base_url: base_url.into().trim_end_matches('/').to_owned(),
                flights: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Loads a transcript from YouTube. Uploaded captions win over
    /// auto-generated ones in the same language.
    pub(crate) async fn fetch_uncached(
        &self,
        id: &str,
        lang: &str,
    ) -> Result<Transcript, AppError> {
        let id =
            video_id(id).map_err(|_| AppError::invalid("url", "that isn't a YouTube video id"))?;
        let mut out = Transcript {
            video_id: id.clone(),
            ..Default::default()
        };

        // The watch page carries the Innertube key and sets the consent cookie
        // the player endpoint expects; a missing key still gets a best-effort try.
        let watch_url = format!("{}/watch?v={id}", self.inner.base_url);
        let page = self.get(&watch_url, MAX_PAGE_BYTES).await?;
        let page_str = String::from_utf8_lossy(&page);

        let mut endpoint = format!("{}/youtubei/v1/player", self.inner.base_url);
        if let Some(caps) = API_KEY_RE.captures(&page_str)
            && let Some(key) = caps.get(1)
        {
            let encoded: String =
                url::form_urlencoded::byte_serialize(key.as_str().as_bytes()).collect();
            endpoint.push_str(&format!("?key={encoded}"));
        }

        let payload = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "ANDROID",
                    "clientVersion": ANDROID_CLIENT_VERSION,
                    "hl": "en",
                }
            },
            "videoId": id,
        });
        let raw = self.post_json(&endpoint, &payload, MAX_PAGE_BYTES).await?;

        let p: PlayerResponse = serde_json::from_slice(&raw).map_err(|_| {
            AppError::conflict("YouTube sent back something unexpected; try again later")
        })?;

        out.title = p.video_details.title;
        out.channel = p.video_details.author;
        out.length_seconds = p.video_details.length_seconds.parse().unwrap_or(0);

        if !p.playability_status.status.is_empty() && p.playability_status.status != "OK" {
            let reason = if !p.playability_status.reason.is_empty() {
                p.playability_status.reason
            } else {
                p.playability_status
                    .status
                    .to_ascii_lowercase()
                    .replace('_', " ")
            };
            return Err(AppError::conflict(format!(
                "YouTube won't play this video here: {reason}"
            )));
        }

        let tracks = p.captions.renderer.tracks;
        if tracks.is_empty() {
            return Err(AppError::conflict(
                "this video has no captions, so there's no transcript to read",
            ));
        }

        let chosen = pick_track(&tracks, lang).clone();
        out.language = chosen.language_code.clone();
        out.auto_generated = chosen.kind == "asr";
        for other in &tracks {
            if other.language_code != chosen.language_code
                && !out.languages.contains(&other.language_code)
            {
                out.languages.push(other.language_code.clone());
            }
        }

        let track_url = self.track_url(&chosen.base_url)?;
        let xml_body = self.get(&track_url, MAX_TRACK_BYTES).await?;
        let lines = parse_timed_text(&xml_body)
            .map_err(|_| AppError::conflict("couldn't read this video's captions"))?;
        if lines.is_empty() {
            return Err(AppError::conflict("this video's captions are empty"));
        }
        out.lines = lines;
        Ok(out)
    }

    /// Keeps caption downloads on YouTube: the player response names the URL,
    /// but only its path and query are trusted, against our own base.
    fn track_url(&self, raw: &str) -> Result<String, AppError> {
        let parsed = Url::parse(raw)
            .map_err(|_| AppError::conflict("YouTube sent back an unusable caption link"))?;
        if parsed.path().is_empty() {
            return Err(AppError::conflict(
                "YouTube sent back an unusable caption link",
            ));
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in parsed.query_pairs() {
            if k != "fmt" {
                ser.append_pair(&k, &v);
            }
        }
        let query = ser.finish();
        Ok(format!("{}{}?{query}", self.inner.base_url, parsed.path()))
    }

    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, AppError> {
        let req = self
            .inner
            .http
            .get(url)
            .header("Accept-Language", "en-US,en;q=0.9")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36",
            )
            .header("Cookie", "CONSENT=YES+cb");
        self.send(req, limit).await
    }

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        limit: usize,
    ) -> Result<Vec<u8>, AppError> {
        let req = self
            .inner
            .http
            .post(url)
            .header("Accept-Language", "en-US,en;q=0.9")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36",
            )
            .header("Cookie", "CONSENT=YES+cb")
            .json(body);
        self.send(req, limit).await
    }

    async fn send(&self, req: reqwest::RequestBuilder, limit: usize) -> Result<Vec<u8>, AppError> {
        let mut res = req
            .send()
            .await
            .map_err(|_| AppError::conflict("couldn't reach YouTube; try again in a moment"))?;
        let status = res.status().as_u16();
        if status == 429 {
            return Err(AppError::conflict(
                "YouTube is rate limiting transcript requests; try again later",
            ));
        }
        if status >= 300 {
            return Err(AppError::conflict(format!("YouTube answered {status}")));
        }

        let mut buf = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|_| AppError::conflict("couldn't read YouTube's answer; try again"))?
        {
            if buf.len() + chunk.len() > limit {
                return Err(AppError::conflict("YouTube's answer was too large"));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CaptionTrack {
    #[serde(rename = "baseUrl", default)]
    pub(crate) base_url: String,
    #[serde(rename = "languageCode", default)]
    pub(crate) language_code: String,
    #[serde(default)]
    pub(crate) kind: String,
}

#[derive(Debug, Default, Deserialize)]
struct PlayerResponse {
    #[serde(rename = "playabilityStatus", default)]
    playability_status: PlayabilityStatus,
    #[serde(rename = "videoDetails", default)]
    video_details: VideoDetails,
    #[serde(default)]
    captions: Captions,
}

#[derive(Debug, Default, Deserialize)]
struct PlayabilityStatus {
    #[serde(default)]
    status: String,
    #[serde(default)]
    reason: String,
}

#[derive(Debug, Default, Deserialize)]
struct VideoDetails {
    #[serde(default)]
    title: String,
    #[serde(default)]
    author: String,
    #[serde(rename = "lengthSeconds", default)]
    length_seconds: String,
}

#[derive(Debug, Default, Deserialize)]
struct Captions {
    #[serde(rename = "playerCaptionsTracklistRenderer", default)]
    renderer: CaptionTracklistRenderer,
}

#[derive(Debug, Default, Deserialize)]
struct CaptionTracklistRenderer {
    #[serde(rename = "captionTracks", default)]
    tracks: Vec<CaptionTrack>,
}

pub(crate) fn pick_track<'a>(tracks: &'a [CaptionTrack], lang: &str) -> &'a CaptionTrack {
    let lang = lang.trim().to_ascii_lowercase();
    let lang = if lang.is_empty() { "en" } else { lang.as_str() };
    let prefix = format!("{lang}-");
    let matches = |t: &CaptionTrack| -> bool {
        let code = t.language_code.to_ascii_lowercase();
        code == lang || code.starts_with(&prefix)
    };
    if let Some(t) = tracks.iter().find(|t| matches(t) && t.kind != "asr") {
        return t;
    }
    if let Some(t) = tracks.iter().find(|t| matches(t)) {
        return t;
    }
    if let Some(t) = tracks.iter().find(|t| t.kind != "asr") {
        return t;
    }
    &tracks[0]
}

/// Reads both caption XML shapes: `<transcript><text start dur>` (seconds) and
/// srv3's `<timedtext><body><p t d>` (milliseconds, words in `<s>`).
pub(crate) fn parse_timed_text(bytes: &[u8]) -> Result<Vec<Line>, String> {
    let input = String::from_utf8_lossy(bytes);
    let mut reader = Reader::from_str(&input);
    reader.config_mut().check_end_names = false;
    reader.config_mut().trim_text(false);

    let mut out = Vec::new();
    let mut in_body = false;

    // Active caption element state: (is_srv3_p, start, dur, depth, raw_text)
    struct Active {
        is_p: bool,
        start: f64,
        dur: f64,
        depth: usize,
        text: String,
    }
    let mut active: Option<Active> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let name = e.local_name().as_ref().to_owned();
                if let Some(ref mut cur) = active {
                    cur.depth += 1;
                } else if name == "body" {
                    in_body = true;
                } else if name == "text" {
                    let mut start = 0.0;
                    let mut dur = 0.0;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.local_name();
                        let k = k.as_ref();
                        let v = attr.value.as_ref();
                        if k == "start" {
                            start = v.parse().unwrap_or(0.0);
                        } else if k == "dur" {
                            dur = v.parse().unwrap_or(0.0);
                        }
                    }
                    active = Some(Active {
                        is_p: false,
                        start,
                        dur,
                        depth: 1,
                        text: String::new(),
                    });
                } else if name == "p" && in_body {
                    let mut t_ms = 0.0;
                    let mut d_ms = 0.0;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.local_name();
                        let k = k.as_ref();
                        let v = attr.value.as_ref();
                        if k == "t" {
                            t_ms = v.parse().unwrap_or(0.0);
                        } else if k == "d" {
                            d_ms = v.parse().unwrap_or(0.0);
                        }
                    }
                    active = Some(Active {
                        is_p: true,
                        start: t_ms / 1000.0,
                        dur: d_ms / 1000.0,
                        depth: 1,
                        text: String::new(),
                    });
                }
            }
            Ok(Event::End(ref e)) => {
                let name = e.local_name().as_ref().to_owned();
                if let Some(ref mut cur) = active {
                    cur.depth = cur.depth.saturating_sub(1);
                    let closing_tag = (cur.is_p && name == "p") || (!cur.is_p && name == "text");
                    if (cur.depth == 0 || closing_tag)
                        && let Some(done) = active.take()
                    {
                        push_line(&mut out, done.start, done.dur, &done.text);
                    }
                } else if name == "body" {
                    in_body = false;
                }
            }
            Ok(Event::Text(ref e)) => {
                if let Some(ref mut cur) = active {
                    cur.text.push_str(e.as_ref());
                }
            }
            Ok(Event::CData(ref e)) => {
                if let Some(ref mut cur) = active {
                    cur.text.push_str(e.as_ref());
                }
            }
            Ok(Event::GeneralRef(ref e)) => {
                if let Some(ref mut cur) = active {
                    cur.text.push('&');
                    cur.text.push_str(e.as_ref());
                    cur.text.push(';');
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(out)
}

fn push_line(out: &mut Vec<Line>, start: f64, dur: f64, raw: &str) {
    // Captions carry markup and are often double-escaped (&amp;#39;).
    let stripped = TAGS_RE.replace_all(raw, "");
    let unescaped = html_unescape(&html_unescape(&stripped));
    let collapsed: String = unescaped.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        out.push(Line {
            start,
            dur,
            text: collapsed,
        });
    }
}

/// Unescapes standard HTML named and numeric character references.
fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        if let Some(semi) = rest.find(';')
            && semi <= 12
        {
            let entity = &rest[1..semi];
            if let Some(ch) = decode_entity(entity) {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    if let Some(num) = entity.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(code);
    }
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00a0}'),
        "ndash" => Some('\u{2013}'),
        "mdash" => Some('\u{2014}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201c}'),
        "rdquo" => Some('\u{201d}'),
        "hellip" => Some('\u{2026}'),
        _ => None,
    }
}

/// Writes the lines between `from` and `to` seconds (`to <= 0`: the end) as
/// `"[m:ss] text"`, at most `max_chars` Unicode scalar values.
pub fn render(lines: &[Line], from: f64, to: f64, max_chars: usize) -> RenderOutput {
    let max_chars = if max_chars == 0 {
        DEFAULT_MAX_CHARS
    } else {
        max_chars
    };
    let mut out = String::new();
    let mut count = 0usize;
    for l in lines {
        if l.start + l.dur < from || (to > 0.0 && l.start > to) {
            continue;
        }
        let entry = format!("[{}] {}\n", timestamp(l.start), l.text);
        let chars = entry.chars().count();
        if count + chars > max_chars {
            return RenderOutput {
                text: out,
                cut: l.start,
                truncated: true,
            };
        }
        out.push_str(&entry);
        count += chars;
    }
    RenderOutput {
        text: out,
        cut: 0.0,
        truncated: false,
    }
}

/// Formats seconds as `m:ss`, or `h:mm:ss` past an hour.
pub fn timestamp(sec: f64) -> String {
    let s = sec as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
