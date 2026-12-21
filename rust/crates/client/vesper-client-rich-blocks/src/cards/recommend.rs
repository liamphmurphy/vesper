//! `recommend`: link / YouTube recommendation card (`ChatRecommendCard` in `ChatCardsLogic.swift`).

use super::fence::{ParsedHttpUrl, parse_http_url, trim_ws_nl};

const YOUTUBE_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "youtu.be",
    "www.youtu.be",
];

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbRecommendCard {
    pub url: String,
    pub note: String,
    pub youtube_video_id: Option<String>,
    pub youtube_moment_seconds: Option<i64>,
    pub duration_seconds: Option<i64>,
    pub moments: Vec<RbVideoMoment>,
}

#[uniffi::export]
pub fn parse_rb_recommend(source: String) -> Option<RbRecommendCard> {
    let trimmed = trim_ws_nl(&source);
    let mut lines = trimmed.split('\n');
    let first = lines.next()?;
    let url_str = trim_ws_nl(first);
    let parsed = parse_http_url(url_str)?;

    let youtube_video_id = youtube_video_id(&parsed);
    let mut moments = Vec::new();
    let mut duration_seconds = None;
    let mut notes = Vec::new();
    for line in lines {
        let line = line.trim();
        if youtube_video_id.is_some() {
            if let Some(seconds) = line
                .strip_prefix("Duration ")
                .and_then(clock_seconds)
                .filter(|s| *s > 0)
            {
                duration_seconds = Some(seconds);
                continue;
            }
            if moments.len() < 24
                && let Some(moment) = video_moment(line)
            {
                moments.push(moment);
                continue;
            }
        }
        notes.extend(line.split_whitespace());
    }
    moments.retain(|m| duration_seconds.is_none_or(|n| m.seconds < n));
    let note = notes.join(" ");
    let youtube_moment_seconds = youtube_video_id
        .as_deref()
        .and_then(|_| youtube_moment_seconds(&parsed));

    Some(RbRecommendCard {
        url: url_str.to_string(),
        note,
        youtube_video_id,
        youtube_moment_seconds,
        duration_seconds,
        moments,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbVideoMoment {
    pub seconds: i64,
    pub label: String,
}
fn clock_seconds(input: &str) -> Option<i64> {
    let fields = input
        .split(':')
        .map(|x| x.parse::<u32>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let t = match fields.as_slice() {
        [m, s] if *s < 60 => i64::from(*m) * 60 + i64::from(*s),
        [h, m, s] if *s < 60 && *m < 60 => {
            i64::from(*h) * 3600 + i64::from(*m) * 60 + i64::from(*s)
        }
        _ => return None,
    };
    (t <= 604800).then_some(t)
}

pub fn video_moment(line: &str) -> Option<RbVideoMoment> {
    let (stamp, title) = line.trim().split_once(char::is_whitespace)?;
    let seconds = clock_seconds(stamp)?;
    let label: String = title
        .trim_start_matches([' ', '-', '–', '—'])
        .chars()
        .take(48)
        .collect();
    (!label.is_empty()).then_some(RbVideoMoment { seconds, label })
}

fn is_youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn youtube_video_id(parsed: &ParsedHttpUrl<'_>) -> Option<String> {
    let host = parsed.host.to_ascii_lowercase();
    if !YOUTUBE_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let candidate = if host.ends_with("youtu.be") {
        parsed
            .path
            .strip_prefix('/')
            .unwrap_or(parsed.path)
            .split('/')
            .next()
            .unwrap_or("")
    } else {
        query_param(parsed.query, &["v"]).unwrap_or("")
    };
    is_youtube_id(candidate).then(|| candidate.to_string())
}

fn youtube_moment_seconds(parsed: &ParsedHttpUrl<'_>) -> Option<i64> {
    let raw = query_param(parsed.query, &["t", "start"])?;
    parse_timestamp_seconds(raw)
}

fn query_param<'a>(query: Option<&'a str>, names: &[&str]) -> Option<&'a str> {
    for pair in query?.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && names.contains(&k)
        {
            return Some(v);
        }
    }
    None
}

fn parse_timestamp_seconds(raw: &str) -> Option<i64> {
    if raw.is_empty() {
        return None;
    }
    let plain = raw.strip_suffix('s').unwrap_or(raw);
    if !plain.is_empty() && plain.chars().all(char::is_numeric) {
        return plain.parse::<i64>().ok();
    }

    let mut total: i64 = 0;
    let mut num: i64 = 0;
    let mut has_part = false;
    for ch in raw.chars() {
        if let Some(d) = ch.to_digit(10) {
            num = num.checked_mul(10)?.checked_add(i64::from(d))?;
        } else if ch == 'h' {
            total = total.checked_add(num.checked_mul(3600)?)?;
            num = 0;
            has_part = true;
        } else if ch == 'm' {
            total = total.checked_add(num.checked_mul(60)?)?;
            num = 0;
            has_part = true;
        } else if ch == 's' {
            total = total.checked_add(num)?;
            num = 0;
            has_part = true;
        } else {
            return None;
        }
    }
    (has_part && num == 0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_youtube_watch_and_timestamp() {
        let card = parse_rb_recommend(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1m30s\nGreat   walkthrough\nwith  notes"
                .into(),
        )
        .unwrap();
        assert_eq!(
            card.url,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1m30s"
        );
        assert_eq!(card.note, "Great walkthrough with notes");
        assert_eq!(card.youtube_video_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(card.youtube_moment_seconds, Some(90));
    }

    #[test]
    fn parses_short_youtu_be_and_start_param() {
        let card = parse_rb_recommend("https://youtu.be/dQw4w9WgXcQ?start=42".into()).unwrap();
        assert_eq!(card.youtube_video_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(card.youtube_moment_seconds, Some(42));
        assert_eq!(card.note, "");
    }

    #[test]
    fn parses_plain_http_link_and_rejects_bad_urls() {
        let card = parse_rb_recommend("https://example.com/guide\nReference doc".into()).unwrap();
        assert_eq!(card.url, "https://example.com/guide");
        assert_eq!(card.note, "Reference doc");
        assert_eq!(card.youtube_video_id, None);
        assert_eq!(card.youtube_moment_seconds, None);

        assert!(parse_rb_recommend("ftp://example.com/file".into()).is_none());
        assert!(parse_rb_recommend("not a url".into()).is_none());
        assert!(parse_rb_recommend("   ".into()).is_none());
    }

    #[test]
    fn moments_are_bounded_and_only_apply_to_videos() {
        let text = "\nA walkthrough\nDuration 1:10\n0:15 Intro\n1:11 Past the end\n1:77 Bad";
        let card = parse_rb_recommend(format!("https://youtu.be/abcdefghijk{text}")).unwrap();
        assert_eq!(card.duration_seconds, Some(70));
        assert_eq!(card.moments.len(), 1);
        assert_eq!(card.moments[0].seconds, 15);
        assert_eq!(card.note, "A walkthrough 1:77 Bad");
        assert!(
            parse_rb_recommend(format!("https://example.com/{text}"))
                .unwrap()
                .moments
                .is_empty()
        );
    }

    #[test]
    fn timestamp_variants() {
        assert_eq!(parse_timestamp_seconds("1h2m3s"), Some(3723));
        assert_eq!(parse_timestamp_seconds("90s"), Some(90));
        assert_eq!(parse_timestamp_seconds("90"), Some(90));
        assert_eq!(parse_timestamp_seconds("2m"), Some(120));
        assert_eq!(parse_timestamp_seconds("1m30"), None);
        assert_eq!(parse_timestamp_seconds("bad"), None);
        assert_eq!(parse_timestamp_seconds(""), None);
    }
}
