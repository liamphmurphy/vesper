//! Photographs a reply's Markdown names on their own line. The reply-preview
//! route fetches and checks them; Vesper never derives a subject from the
//! question or looks one up itself.

/// Only standalone, captioned HTTPS photographs. Never turn a code example,
/// inline tracking pixel, relative path or incomplete streaming line into a URL.
pub fn markdown_photos(markdown: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut fence = None;
    markdown
        .lines()
        .filter_map(move |line| {
            let trimmed = line.trim();
            if let Some((marker, n)) = fence {
                if trimmed.len() >= n && trimmed.bytes().all(|b| b == marker) {
                    fence = None;
                }
                return None;
            }
            if let Some(marker @ (b'~' | b'`')) = trimmed.bytes().next() {
                let n = trimmed.bytes().take_while(|&b| b == marker).count();
                if n >= 3 {
                    fence = Some((marker, n));
                }
                return None;
            }
            let (caption, url) = line
                .trim_end()
                .strip_prefix("![")?
                .strip_suffix(')')?
                .split_once("](")?;
            let path = url.split(['?', '#']).next()?;
            let ext = path.rsplit_once('.')?.1;
            (!caption.trim().is_empty()
                && !caption.contains(['[', ']'])
                && caption.len() <= 300
                && url.starts_with("https://")
                && url.len() <= 2048
                && !url.contains(['(', ')', ' ', '\t', '\\'])
                && matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "webp" | "avif"
                ))
            .then_some((url, caption))
        })
        .take(12)
}

#[test]
fn only_complete_standalone_photos_outside_code() {
    let md = "~~~md\n![Sample](https://example.org/photo.jpg)\n~~~\n![A](https://example.org/p.jpg?width=960)\n    ![B](https://example.org/b.jpg)\n![](https://example.org/c.jpg)\n![C](https://example.org/c.jpg";
    assert_eq!(
        markdown_photos(md).collect::<Vec<_>>(),
        [("https://example.org/p.jpg?width=960", "A")]
    );
}
