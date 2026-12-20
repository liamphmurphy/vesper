//! Local decisions for personal Chat. Neither the question nor its history
//! is a search query. Only the existing, server-approved subject lookup and
//! public URLs in the answer can supply pixels.
use super::topic_images::{
    MAX_ASPECT_RATIO, MIN_IMAGE_DIMENSION, TopicImageCandidate, is_noisy_source,
};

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

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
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
        let context = q
            .iter()
            .filter(|s| {
                matches!(
                    s.as_str(),
                    "oscars" | "oscar" | "cannes" | "bafta" | "grammys" | "gala" | "emmys"
                ) || (s.len() == 4 && s.parse::<u16>().is_ok())
            })
            .cloned()
            .collect();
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub source: String,
    pub pixels: u64,
    pub hashes: Vec<u64>,
}

impl Seen {
    pub fn matches(&self, other: &Self) -> bool {
        self.pixels == other.pixels
            || self.source == other.source
            || self
                .hashes
                .iter()
                .any(|a| other.hashes.iter().any(|b| (a ^ b).count_ones() <= 5))
    }
}

#[cfg(test)]
mod tests;
