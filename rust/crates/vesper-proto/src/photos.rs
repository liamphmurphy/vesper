//! One copy of the chat photo decisions, shared by the server's photo pass
//! and the clients' fallback. Only recognized subjects and selected context
//! terms go to Commons, never the conversation or the full question.

use serde::{Deserialize, Serialize};

pub const MIN_IMAGE_DIMENSION: u32 = 320;
pub const MAX_ASPECT_RATIO: f32 = 3.0;

/// Developer, package-registry, and local utility hosts whose OpenGraph cards
/// are typically generic text/logo banners rather than topic imagery.
const NOISY_DOMAINS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "stackoverflow.com",
    "stackexchange.com",
    "serverfault.com",
    "superuser.com",
    "docs.rs",
    "crates.io",
    "npmjs.com",
    "pypi.org",
    "pkg.go.dev",
    "localhost",
    "127.0.0.1",
];

/// A cached preview image candidate associated with a cited web source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicImageCandidate {
    /// Original cited page URL.
    pub source_url: String,
    /// Authenticated Vesper preview image path (`/api/v1/link-previews/{id}/image`).
    pub image_path: String,
    /// Optional page title for caption/lightbox display.
    pub title: String,
    /// Optional page site label returned by link previews.
    pub site: String,
    /// Natural image width in pixels, when decoded.
    pub width: Option<u32>,
    /// Natural image height in pixels, when decoded.
    pub height: Option<u32>,
}

impl TopicImageCandidate {
    /// Width / height ratio when both dimensions are valid and non-zero.
    pub fn aspect_ratio(&self) -> Option<f32> {
        let (w, h) = (self.width?, self.height?);
        if w == 0 || h == 0 {
            return None;
        }
        Some(w as f32 / h as f32)
    }

    pub fn is_portrait(&self) -> bool {
        self.aspect_ratio().is_some_and(|r| r < 1.0)
    }

    pub fn pixel_area(&self) -> u64 {
        match (self.width, self.height) {
            (Some(w), Some(h)) => u64::from(w) * u64::from(h),
            _ => 0,
        }
    }

    pub fn domain(&self) -> String {
        display_domain(&self.source_url, &self.site)
    }
}

/// Extracts a clean lowercase hostname from an `http(s)` URL.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let lower = host.trim().to_ascii_lowercase();
    (!lower.is_empty()).then_some(lower)
}

/// Returns a short display domain (`en.wikipedia.org`, `rollingstone.com`).
pub fn display_domain(url: &str, site: &str) -> String {
    if let Some(host) = host_of(url) {
        return host.strip_prefix("www.").unwrap_or(&host).to_owned();
    }
    let trimmed = site.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    String::new()
}

/// Reports whether a cited URL belongs to a noisy developer/utility domain
/// whose OG images should not be auto-promoted into a topic strip.
pub fn is_noisy_source(url: &str, site: &str) -> bool {
    let host = host_of(url).unwrap_or_else(|| site.trim().to_ascii_lowercase());
    if host.is_empty() {
        return false;
    }
    let normalized = host.strip_prefix("www.").unwrap_or(&host);
    NOISY_DOMAINS
        .iter()
        .any(|d| normalized == *d || normalized.ends_with(&format!(".{d}")))
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Plan {
    pub limit: usize,
    veto: bool,
    contextual: bool,
    requested: Option<usize>,
    profile: bool,
    identity: Vec<String>,
    context: Vec<String>,
    fashion: bool,
    artwork: bool,
    supplied: Vec<String>,
}

/// What a caller that already knows the question's intent asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    /// One identity-checked portrait of the subject.
    Portrait,
    /// Clothing and red-carpet appearances: full-length publisher photos.
    Outfits,
    /// A particular event, place or moment the context names.
    Event,
    /// Posters, covers and stills of the subject's work.
    Artwork,
    /// Any clear, distinct photographs of the subject.
    Photos,
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The words of a question that pin a photo to a moment: award shows and
/// years. Anything looser would reject publishers for wording alone.
fn moment_words(q: &[String]) -> Vec<String> {
    q.iter()
        .filter(|s| {
            matches!(
                s.as_str(),
                "oscars"
                    | "oscar"
                    | "cannes"
                    | "bafta"
                    | "grammys"
                    | "grammy"
                    | "gala"
                    | "emmys"
                    | "emmy"
                    | "golden"
                    | "globes"
                    | "coachella"
                    | "glastonbury"
                    | "premiere"
            ) || (s.len() == 4 && s.parse::<u16>().is_ok())
        })
        .cloned()
        .collect()
}

const STYLE: &[&str] = &[
    "outfit", "outfits", "dress", "dresses", "fashion", "looks", "style", "gown", "gowns", "wore",
    "wear", "wearing", "carpet", "couture", "look",
];
const LOOK_PRECEDERS: &[&str] = &[
    "two",
    "three",
    "four",
    "five",
    "2",
    "3",
    "4",
    "5",
    "the",
    "her",
    "his",
    "their",
    "those",
    "these",
    "both",
    "best",
    "top",
    "more",
    "other",
    "new",
    "latest",
    "recent",
    "iconic",
    "favorite",
    "favourite",
    "striking",
    "memorable",
    "signature",
    "different",
    "featured",
    "mentioned",
    "same",
    "carpet",
    "premiere",
    "gala",
    "oscar",
    "oscars",
    "cannes",
    "bafta",
    "grammy",
    "grammys",
    "emmy",
    "emmys",
    "fashion",
    "style",
    "runway",
    "editorial",
    "street",
    "festival",
];
const ART: &[&str] = &[
    "film", "films", "movie", "movies", "poster", "posters", "artwork", "album", "albums", "cover",
    "covers", "still", "stills",
];

impl Plan {
    /// A recognized name is stronger evidence than a pronoun. Only inherit
    /// the previous subject on an actual reference to that subject.
    pub fn new(
        question: &str,
        subject: Option<&str>,
        previous: Option<&str>,
        repeated: bool,
    ) -> Self {
        // URL slugs and dimensions are not part of the question.
        let (links, prose): (Vec<_>, Vec<_>) = question
            .split_whitespace()
            .partition(|w| w.starts_with("https://"));
        let supplied: Vec<_> = links.into_iter().take(12).map(str::to_string).collect();
        let q = words(&prose.join(" "));
        let has = |terms: &[&str]| q.iter().any(|s| terms.contains(&s.as_str()));
        let phrase = |s: &str| {
            !s.trim().is_empty()
                && q.windows(s.split_whitespace().count())
                    .any(|w| w.iter().map(String::as_str).eq(s.split_whitespace()))
        };
        let veto = [
            "text only",
            "no image",
            "no images",
            "no photo",
            "no photos",
            "no pictures",
            "without images",
            "without pictures",
            "without photos",
            "just text",
            "skip the photos",
            "do not show",
            "don t show",
        ]
        .iter()
        .any(|s| phrase(s));
        // Require a noun-phrase preceder so verb uses ("it looks great",
        // "which one looks better") don't trigger visual fetching.
        let looks = q
            .windows(2)
            .any(|w| w[1] == "looks" && LOOK_PRECEDERS.contains(&w[0].as_str()));
        let contextual = [
            "show me both",
            "show me them",
            "show me those",
            "show me these",
            "show me the two",
            "show me the three",
            "show me the four",
            "show me the five",
            "show me all of them",
            "let me see them",
            "let me see both",
            "let me see those",
            "let me see these",
            "let me see the two",
            "can i see them",
            "can i see both",
            "can i see those",
            "can i see these",
        ]
        .iter()
        .any(|s| phrase(s));
        let explicit = has(&[
            "photos",
            "photographs",
            "pictures",
            "images",
            "gallery",
            "portraits",
            "posters",
            "stills",
            "outfits",
            "dresses",
            "gowns",
            "landscapes",
            "screenshots",
        ]) || looks;
        let single = has(&[
            "photo",
            "picture",
            "image",
            "portrait",
            "photograph",
            "poster",
            "outfit",
            "wear",
            "wore",
            "wearing",
            "screenshot",
        ]) || phrase("look like");
        let fashion = has(&[
            "outfit", "outfits", "dress", "dresses", "fashion", "gown", "gowns", "wore", "wear",
            "wearing", "carpet", "couture",
        ]) || phrase("style evolved")
            || phrase("best looks")
            || looks;
        let artwork = has(ART)
            && (has(&[
                "best",
                "favorite",
                "favourite",
                "top",
                "recommend",
                "artwork",
                "posters",
                "poster",
                "covers",
                "stills",
            ]) || explicit
                || single);
        let visual = explicit || single || fashion || artwork || phrase("side by side");
        let profile = subject.is_some() && !visual && !repeated && !veto;
        let requested = q.iter().find_map(|s| match s.as_str() {
            "one" | "1" => Some(1),
            "two" | "2" | "both" => Some(2),
            "three" | "3" => Some(3),
            "four" | "4" => Some(4),
            "five" | "5" => Some(5),
            _ => None,
        });
        let limit = if veto || (!profile && !visual) {
            0
        } else if profile || (single && !explicit) {
            1
        } else {
            requested.unwrap_or(6)
        };
        let identity = subject
            .or_else(|| {
                previous.filter(|name| {
                    has(&[
                        "her", "she", "his", "he", "their", "they", "him", "them", "it", "its",
                    ]) || phrase("more photos")
                        || phrase(&name.to_lowercase())
                })
            })
            .map(words)
            .unwrap_or_default();
        let context = moment_words(&q);
        Self {
            limit,
            veto,
            contextual,
            requested,
            profile,
            identity,
            context,
            fashion,
            artwork,
            supplied,
        }
    }

    /// A plan for a caller that states its intent outright, such as the
    /// `find_photos` tool. `context` names the moment ("Met Gala 2025"); only
    /// its award-show and year words become requirements.
    pub fn requested(subject: &str, intent: Intent, context: &str, limit: usize) -> Self {
        let profile = intent == Intent::Portrait;
        Self {
            limit: if profile { 1 } else { limit.clamp(1, 6) },
            profile,
            veto: false,
            contextual: false,
            requested: None,
            identity: words(subject),
            context: moment_words(&words(context)),
            fashion: intent == Intent::Outfits,
            artwork: intent == Intent::Artwork,
            supplied: vec![],
        }
    }

    /// Whether the question introduces a subject and wants one portrait.
    pub fn is_profile(&self) -> bool {
        self.profile
    }

    pub fn seeks_outfits(&self) -> bool {
        self.fashion
    }

    /// The lowercase words that must name the pictured subject.
    pub fn identity(&self) -> &[String] {
        &self.identity
    }

    /// The words to search a free photo archive with: the subject, the
    /// moment, and the kind of picture. `None` when no subject is known.
    pub fn search_query(&self) -> Option<String> {
        if self.identity.is_empty() || self.limit == 0 {
            return None;
        }
        let mut terms = self.identity.clone();
        terms.extend(self.context.iter().cloned());
        if self.fashion {
            terms.push("dress".into());
        } else if self.artwork {
            terms.push("poster".into());
        }
        Some(terms.join(" "))
    }

    /// Limit for an explicitly authored `gallery` block. Keeps factual
    /// follow-ups and explicit text-only vetoes collapsed, while allowing
    /// contextual deictic follow-ups ("show me both", "let me see them") to
    /// display an authored gallery inline without broadening auto-discovery.
    pub fn gallery_limit(&self) -> usize {
        if self.veto {
            0
        } else if self.limit > 0 {
            self.limit
        } else if self.contextual {
            self.requested.unwrap_or(6)
        } else {
            0
        }
    }

    /// Suppresses both automatic images and authored gallery auto-expansion
    /// (for example when a subject profile photo already answered the turn).
    pub fn suppress(&mut self) {
        self.limit = 0;
        self.contextual = false;
    }

    /// Rank publisher evidence and specific event matches before resolution.
    /// An authored caption can establish the context of an opaque CDN URL.
    pub fn score(
        &self,
        item: &TopicImageCandidate,
        caption: Option<&str>,
        description: &str,
    ) -> Option<(usize, bool, u64)> {
        self.score_with_limit(self.limit, item, caption, description)
    }

    /// Same safety and relevance scoring as [`Self::score`], scoped to an
    /// explicitly authored gallery's [`Self::gallery_limit`].
    pub fn score_for_gallery(
        &self,
        item: &TopicImageCandidate,
        caption: Option<&str>,
        description: &str,
    ) -> Option<(usize, bool, u64)> {
        self.score_with_limit(self.gallery_limit(), item, caption, description)
    }

    fn score_with_limit(
        &self,
        limit: usize,
        item: &TopicImageCandidate,
        caption: Option<&str>,
        description: &str,
    ) -> Option<(usize, bool, u64)> {
        let (w, h) = item.width.zip(item.height)?;
        if limit == 0
            || w.min(h) < MIN_IMAGE_DIMENSION
            || !(1. / MAX_ASPECT_RATIO..=MAX_ASPECT_RATIO).contains(&item.aspect_ratio()?)
            || is_noisy_source(&item.source_url, &item.site)
        {
            return None;
        }
        let path = item
            .source_url
            .split(['?', '#'])
            .next()?
            .split_once("://")?
            .1
            .split_once('/')
            .map_or("", |(_, path)| path);
        let mut evidence = words(&item.title);
        evidence.extend(words(path));
        let publisher_match =
            !self.identity.is_empty() && self.identity.iter().all(|s| evidence.contains(s));
        if let Some(c) = caption {
            evidence.extend(words(c));
        }
        let has = |terms: &[&str]| evidence.iter().any(|s| terms.contains(&s.as_str()));
        if has(&["logo", "favicon", "placeholder", "watermark"])
            || (self.profile && has(&["spouse", "wife", "husband", "boyfriend", "girlfriend"]))
        {
            return None;
        }
        if !self.artwork
            && !self.supplied.contains(&item.source_url)
            && !self.identity.is_empty()
            && !self.identity.iter().all(|s| evidence.contains(s))
        {
            return None;
        }
        if self.fashion
            && (has(&["headshot", "cropped"])
                || !(has(STYLE)
                    || words(description)
                        .iter()
                        .any(|w| STYLE.contains(&w.as_str()))))
        {
            return None;
        }
        if self.artwork && caption.is_none() && !has(ART) {
            return None;
        }
        if !self.supplied.contains(&item.source_url)
            && !self.context.iter().all(|term| {
                evidence
                    .iter()
                    .any(|s| s.trim_end_matches('s') == term.trim_end_matches('s'))
            })
        {
            return None;
        }
        let relevance = usize::from(publisher_match)
            + usize::from(caption.is_some())
            + usize::from(self.fashion && item.is_portrait() || self.artwork && has(ART));
        Some((relevance, w.min(h) >= 480, item.pixel_area()))
    }
}

/// The first fenced block in `markdown` that is itself a visual (`gallery`,
/// `briefing`, `hero` or `recommend`), ignoring fences quoted inside other
/// code blocks. A reply with one gets no automatic photo strip on top.
pub fn visual_fence(markdown: &str) -> Option<&'static str> {
    let mut active_fence: Option<(u8, usize)> = None;
    for raw_line in markdown.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let leading_spaces = line.len().saturating_sub(trimmed.len());
        if leading_spaces > 3 {
            continue;
        }
        if let Some((marker, min_len)) = active_fence {
            let close_len = trimmed.bytes().take_while(|&b| b == marker).count();
            if close_len >= min_len && trimmed[close_len..].trim().is_empty() {
                active_fence = None;
            }
            continue;
        }
        let first = trimmed.as_bytes().first().copied();
        if !matches!(first, Some(b'`' | b'~')) {
            continue;
        }
        let marker = first.unwrap_or(b'`');
        let open_len = trimmed.bytes().take_while(|&b| b == marker).count();
        if open_len < 3 {
            continue;
        }
        let info = trimmed[open_len..]
            .split_whitespace()
            .next()
            .unwrap_or_default();
        match info.to_ascii_lowercase().as_str() {
            "ui" => return Some("ui"),
            "gallery" => return Some("gallery"),
            "briefing" => return Some("briefing"),
            "hero" => return Some("hero"),
            "recommend" => return Some("recommend"),
            _ => {}
        }
        active_fence = Some((marker, open_len));
    }
    None
}

/// A photograph the conversation already showed: its page, its local image id
/// and the brightness-gradient fingerprints that survive re-encoding and
/// modest cropping.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub source: String,
    pub pixels: u64,
    #[serde(default, with = "wire_hashes")]
    pub hashes: Vec<u64>,
}

// The database and OpenAPI clients use signed int64. Preserve all 64
// bits when crossing that boundary, including a set high bit.
mod wire_hashes {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(values: &[u64], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(values.iter().map(|v| *v as i64))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u64>, D::Error> {
        Ok(Vec::<i64>::deserialize(deserializer)?
            .into_iter()
            .map(|v| v as u64)
            .collect())
    }
}

impl Seen {
    pub fn matches(&self, other: &Self) -> bool {
        (self.pixels != 0 && self.pixels == other.pixels)
            || self.source == other.source
            || self
                .hashes
                .iter()
                .any(|a| other.hashes.iter().any(|b| (a ^ b).count_ones() <= 5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introductions_followups_opt_out_and_new_subjects() {
        let previous = Some("Alex Rivera");
        for q in [
            "What was Alex Rivera’s first movie?",
            "What's her first film?",
            "Is she married?",
            "How did she get into acting?",
            "How old is she?",
            "Text only, what did she wear?",
            "Show me more code",
        ] {
            assert_eq!(Plan::new(q, None, previous, false).limit, 0, "{q}");
        }
        assert_eq!(
            Plan::new("Who is Alex Rivera?", previous, None, false).limit,
            1
        );
        assert_eq!(
            Plan::new("Tell me about Alex Rivera", previous, previous, true).limit,
            0
        );
        assert_eq!(
            Plan::new("Who is Sam Reed?", Some("Sam Reed"), previous, false).limit,
            1
        );
        for q in [
            "Show me more photos of her",
            "How has her style evolved?",
            "What are her best films?",
            "Show me Alex Rivera's most striking outfits",
        ] {
            assert_eq!(Plan::new(q, None, previous, false).limit, 6, "{q}");
        }
    }

    fn sample(title: &str) -> TopicImageCandidate {
        TopicImageCandidate {
            source_url: "https://publisher.example/feature".into(),
            image_path: "cached".into(),
            title: title.into(),
            site: "News".into(),
            width: Some(640),
            height: Some(900),
        }
    }

    #[test]
    fn must_match_subject_and_requested_appearance_even_when_intro_is_neutral() {
        let plan = Plan::new(
            "What did she wear to the Oscars in 2024?",
            None,
            Some("Alex Rivera"),
            false,
        );
        assert_eq!(plan.limit, 1);
        for bad in [
            "Alex Rivera portrait",
            "Alex Rivera Oscars dress 2023",
            "Sam Reed Oscars dress 2024",
            "Alex Rivera Cannes dress 2024",
        ] {
            assert!(plan.score(&sample(bad), None, "").is_none(), "{bad}");
        }
        let photo = sample("Alex Rivera Oscars gown 2024");
        assert!(plan.score(&photo, None, "").is_some());
        assert!(plan.score(&sample(""), Some(&photo.title), "").is_some());
        assert!(
            plan.score(
                &TopicImageCandidate {
                    width: Some(80),
                    ..photo
                },
                None,
                ""
            )
            .is_none()
        );
    }

    #[test]
    fn prefer_a_full_length_publisher_photo_to_a_cropped_gallery_pick() {
        let plan = Plan::new(
            "Show three of her red carpet outfits",
            None,
            Some("Alex Rivera"),
            false,
        );
        assert_eq!(plan.limit, 3);
        assert!(
            plan.score(&sample("Alex Rivera cropped"), Some("green dress"), "")
                .is_none()
        );
        assert!(
            plan.score(&sample("Alex Rivera at the premiere"), None, "A green gown")
                .is_some()
        );
    }

    #[test]
    fn fingerprints_round_trip_through_signed_api_integers() {
        let mark = Seen {
            hashes: vec![u64::MAX],
            ..Default::default()
        };
        let json = serde_json::to_value(&mark).unwrap();
        assert_eq!(json["hashes"][0], -1);
        assert_eq!(serde_json::from_value::<Seen>(json).unwrap(), mark);
    }

    #[test]
    fn missing_local_image_ids_do_not_collapse_distinct_photos() {
        let a = Seen {
            source: "one".into(),
            pixels: 0,
            hashes: vec![],
        };
        assert!(!a.matches(&Seen {
            source: "two".into(),
            ..a.clone()
        }));
        assert!(a.matches(&a));
    }

    #[test]
    fn history_recognizes_reencoded_and_center_cropped_copies() {
        let a = Seen {
            source: "a".into(),
            pixels: 1,
            hashes: vec![123456789, 0xfedcba98],
        };
        let b = Seen {
            source: "b".into(),
            pixels: 2,
            hashes: vec![0xfedcba99],
        };
        assert!(a.matches(&b));
        assert!(!a.matches(&Seen {
            hashes: vec![0x8923edac],
            ..b
        }));
    }

    #[test]
    fn requested_plans_follow_the_stated_intent() {
        let portrait = Plan::requested("Alex Rivera", Intent::Portrait, "", 6);
        assert!(portrait.is_profile() && portrait.limit == 1);
        assert_eq!(portrait.search_query().as_deref(), Some("alex rivera"));
        let outfits = Plan::requested("Alex Rivera", Intent::Outfits, "Met Gala 2025", 9);
        assert_eq!(outfits.limit, 6);
        assert_eq!(
            outfits.search_query().as_deref(),
            Some("alex rivera gala 2025 dress")
        );
        assert!(
            outfits
                .score(&sample("Alex Rivera Met Gala 2025 gown"), None, "")
                .is_some()
        );
        assert!(
            outfits
                .score(&sample("Alex Rivera Oscars 2025 gown"), None, "")
                .is_none(),
            "a different event is not the requested moment"
        );
        assert!(
            Plan::requested("Alex Rivera", Intent::Photos, "", 3)
                .score(&sample("Alex Rivera in concert"), None, "")
                .is_some()
        );
        assert_eq!(
            Plan::new("Is she married?", None, None, false).search_query(),
            None
        );
    }

    #[test]
    fn visual_fences_are_found_outside_quoted_code() {
        assert_eq!(visual_fence("Plain text\n\n```json\n{}\n```"), None);
        assert_eq!(
            visual_fence("Intro\n\n```gallery\n{\"items\":[]}\n```"),
            Some("gallery")
        );
        assert_eq!(visual_fence("~~~ hero\n{}\n~~~"), Some("hero"));
        assert_eq!(
            visual_fence("````md\n```gallery\n{}\n```\n````"),
            None,
            "a fence quoted inside another is an example, not a visual"
        );
    }

    #[test]
    fn noisy_hosts_and_display_domains() {
        assert!(is_noisy_source("https://www.github.com/x/y", ""));
        assert!(is_noisy_source("https://gist.github.com/x", ""));
        assert!(!is_noisy_source("https://www.vogue.com/article", ""));
        assert!(is_noisy_source("", "GitHub.com"));
        assert_eq!(display_domain("https://www.vogue.com/a", ""), "vogue.com");
        assert_eq!(display_domain("not a url", " Vogue "), "Vogue");
        assert_eq!(host_of("https://user@[::1]:8080/p"), Some("::1".into()));
    }

    #[test]
    fn contextual_look_requests_and_gallery_followups() {
        let previous = Some("Florence Pugh");
        let two_looks = Plan::new("Show me the two looks", None, previous, false);
        assert_eq!(two_looks.limit, 2);
        assert_eq!(two_looks.gallery_limit(), 2);

        assert_eq!(
            Plan::new("Show me her looks", None, previous, false).limit,
            6
        );
        assert_eq!(
            Plan::new("Show me three red carpet looks", None, previous, false).limit,
            3
        );
        assert_eq!(
            Plan::new("Show me both photos", None, previous, false).limit,
            2
        );

        // Verb uses of "looks" stay non-visual.
        for q in [
            "It looks great",
            "She looks happy",
            "Which one looks better?",
            "That looks broken",
            "All looks good",
        ] {
            let plan = Plan::new(q, None, previous, false);
            assert_eq!(plan.limit, 0, "{q}");
            assert_eq!(plan.gallery_limit(), 0, "{q}");
        }

        // Contextual deictic requests stay conservative for automatic image search
        // while allowing an explicitly authored gallery to open inline.
        for (q, expected) in [
            ("Show me both", 2),
            ("Let me see both", 2),
            ("Show me the two", 2),
            ("Let me see them", 6),
            ("Show me those", 6),
            ("Can I see them?", 6),
        ] {
            let plan = Plan::new(q, None, previous, false);
            assert_eq!(plan.limit, 0, "{q}");
            assert_eq!(plan.gallery_limit(), expected, "{q}");
        }

        // Explicit text-only preferences veto both automatic and authored galleries.
        for q in [
            "Text only, show me the two looks",
            "No photos, show me both",
            "Don't show them",
        ] {
            let plan = Plan::new(q, None, previous, false);
            assert_eq!(plan.limit, 0, "{q}");
            assert_eq!(plan.gallery_limit(), 0, "{q}");
        }

        // Factual follow-ups stay suppressed for both automatic and authored galleries.
        let factual = Plan::new("What was her first movie?", None, previous, false);
        assert_eq!(factual.limit, 0);
        assert_eq!(factual.gallery_limit(), 0);
        assert!(
            factual
                .score_for_gallery(&sample("Florence Pugh debut"), None, "")
                .is_none()
        );

        // score_for_gallery admits valid authored gallery candidates for contextual
        // follow-ups while score keeps auto-discovery suppressed.
        let both = Plan::new("Show me both", None, previous, false);
        let candidate = sample("Florence Pugh premiere");
        assert!(both.score(&candidate, None, "").is_none());
        assert!(both.score_for_gallery(&candidate, None, "").is_some());

        // Text-only veto blocks score_for_gallery too.
        let vetoed = Plan::new("Text only, show me both", None, previous, false);
        assert!(vetoed.score_for_gallery(&candidate, None, "").is_none());

        // suppress() clears both auto-discovery and contextual gallery expansion.
        let mut suppressed = both.clone();
        suppressed.suppress();
        assert_eq!(suppressed.limit, 0);
        assert_eq!(suppressed.gallery_limit(), 0);

        // Looks follow-up sets fashion filtering while keeping valid style evidence.
        let look_photo = sample("Florence Pugh Dune premiere look");
        assert!(two_looks.score(&look_photo, None, "").is_some());
        assert!(two_looks.score_for_gallery(&look_photo, None, "").is_some());
        let cropped = sample("Florence Pugh cropped");
        assert!(
            two_looks
                .score_for_gallery(&cropped, Some("green dress"), "")
                .is_none()
        );
        // Opaque CDN URL passes when authored gallery description/title supplies style context.
        let cdn = TopicImageCandidate {
            source_url: "https://cdn.example.com/uploads/12345.jpg".into(),
            ..sample("")
        };
        assert!(
            two_looks
                .score_for_gallery(&cdn, Some("Custom Valentino"), "")
                .is_none()
        );
        assert!(
            two_looks
                .score_for_gallery(&cdn, Some("Custom Valentino"), "Dune premiere looks")
                .is_some()
        );
    }
}
