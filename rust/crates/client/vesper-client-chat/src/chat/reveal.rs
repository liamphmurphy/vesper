//! Presentation only. The canonical transcript and the rich block parser
//! always get the entire delta, even when a burst spans several frames.
use std::time::{Duration, Instant};

const MAX_WAIT: Duration = Duration::from_millis(105);
const GROUP: Duration = Duration::from_millis(25);
const CODE_GROUP: Duration = Duration::from_millis(42);

#[derive(Default)]
pub struct Reveal {
    source: String,
    shown: usize,
    waiting: Option<Instant>,
    last: Option<Instant>,
    in_code: bool,
}

pub struct Frame {
    pub bytes: usize,
    pub previous: usize,
    pub changed_at: Option<Instant>,
}

impl Reveal {
    /// Show the first word immediately. Larger backlogs drain in larger
    /// groups. New arrivals never push back the oldest outstanding deadline.
    pub fn frame(&mut self, text: &str, now: Instant, animate: bool) -> Frame {
        let previous = self.shown;
        let suffix = text.strip_prefix(&self.source);
        let replaced = suffix.is_none();
        // Check across the delta boundary too. Only rescan for code grouping
        // when the source could have gained or lost a fence.
        if suffix.is_none_or(|delta| delta.contains(['`', '~'])) {
            self.in_code =
                !(text.matches("```").count() + text.matches("~~~").count()).is_multiple_of(2);
        }
        if let Some(delta) = suffix {
            self.source.push_str(delta);
        } else {
            self.source.clear();
            self.source.push_str(text);
        }
        if !animate || replaced {
            self.shown = text.len();
            self.waiting = None;
            self.last = None;
        } else if self.shown < text.len() {
            let tail = &text[self.shown..];
            let age = now.duration_since(*self.waiting.get_or_insert(now));
            let since = self.last.map_or(MAX_WAIT, |t| now.duration_since(t));
            // Commit fences atomically. Never manufacture a partial rich
            // block, a split URL or a half UTF-8 character by pacing a burst.
            let flush = age >= MAX_WAIT
                || tail.len() > 1024
                || tail.contains("```")
                || tail.contains("~~~");
            let group = if self.in_code { CODE_GROUP } else { GROUP };
            let take = if flush {
                tail.len()
            } else if since < group && tail.len() < 96 {
                0
            } else if self.in_code || tail.contains(['|', '[', ']', '`', '~']) {
                tail.len()
            } else {
                // Under a millisecond before the deadline rounds down to zero
                // groups; the frame still gets one.
                let groups =
                    ((MAX_WAIT - age).as_millis().div_ceil(GROUP.as_millis()) as usize).max(1);
                let target = tail.len().div_ceil(groups);
                // Keep paired emphasis in the same burst when it is already
                // available, especially a bold name introducing a portrait.
                let mut emphasis = false;
                let mut marker = false;
                tail.char_indices()
                    .find_map(|(i, c)| {
                        if c == '*' && !marker {
                            emphasis = !emphasis;
                        }
                        marker = c == '*';
                        (i >= target
                            && !emphasis
                            && c.is_whitespace()
                            && !tail[..i].trim().is_empty()
                            && !matches!(tail[..i].trim(), "-" | "*" | ">" | "#" | "##" | "###"))
                        .then_some(i + c.len_utf8())
                    })
                    .unwrap_or(tail.len())
            };
            if take > 0 {
                self.shown += take;
                self.last = Some(now);
                if self.shown == text.len() {
                    self.waiting = None;
                }
            }
        }
        Frame {
            bytes: self.shown,
            previous,
            changed_at: self.last,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bursts_start_now_and_finish_even_with_more_arrivals() {
        let mut reveal = Reveal::default();
        let t = Instant::now();
        let mut s = "Zoë 🎵 makes music in London and New York".to_owned();
        let first = reveal.frame(&s, t, true);
        assert!(first.previous == 0 && first.bytes > 0 && first.bytes < s.len());
        let mut last = first.bytes;
        for ms in [12, 32, 50, 74, 105] {
            s.push_str(" more");
            let f = reveal.frame(&s, t + Duration::from_millis(ms), true);
            assert!(f.previous == last && f.bytes >= last && s.is_char_boundary(f.bytes));
            last = f.bytes;
        }
        assert_eq!(last, s.len());
        s.push_str(" later");
        assert_eq!(
            reveal.frame(&s, t + Duration::from_secs(3), true).bytes,
            s.len()
        );
    }
    #[test]
    fn flush_on_stop_replacement_and_completed_fences() {
        let mut reveal = Reveal::default();
        let t = Instant::now();
        for s in [
            "## Heading for a new section",
            "Different replacement",
            "Different replacement\n```stats\n{}\n```",
        ] {
            let f = reveal.frame(s, t, true);
            if f.previous != 0 {
                assert_eq!(f.bytes, s.len());
            }
            assert_eq!(reveal.frame(s, t, false).bytes, s.len());
        }
        let s = "long enough to pace another group of words";
        assert_eq!(Reveal::default().frame(s, t, false).bytes, s.len());
    }
    #[test]
    fn complete_intro_and_link_are_not_split_by_pacing() {
        let text = "**Florence Pugh** is an English actor.";
        let frame = Reveal::default().frame(text, Instant::now(), true);
        assert_eq!(&text[..frame.bytes], "**Florence Pugh** ");
        let link = "Read [the article](https://example.org)";
        assert_eq!(
            Reveal::default().frame(link, Instant::now(), true).bytes,
            link.len()
        );
    }
    #[test]
    fn frame_under_a_millisecond_before_the_deadline_does_not_panic() {
        // 104.6ms rounds down to no whole milliseconds left before
        // MAX_WAIT, which used to divide the backlog by zero groups.
        let mut r = Reveal::default();
        let t = Instant::now();
        let s = "Plain words arriving in one steady stream of prose";
        let first = r.frame(s, t, true).bytes;
        assert!(first < s.len());
        let f = r.frame(s, t + Duration::from_micros(104_600), true);
        assert!(f.bytes > first && s.is_char_boundary(f.bytes));
    }
    #[test]
    fn code_is_coalesced_without_word_splitting() {
        let mut r = Reveal::default();
        let t = Instant::now();
        let start = "```rust\n";
        let s = "```rust\nlet x = 2;";
        r.frame(start, t, true);
        assert_eq!(
            r.frame(s, t + Duration::from_millis(30), true).bytes,
            start.len()
        );
        assert_eq!(
            r.frame(s, t + Duration::from_millis(45), true).bytes,
            s.len()
        );
    }
}
