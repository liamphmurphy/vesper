# Photos in Chat

The model decides when a picture helps, and it authors every photo a reply
shows. There is one image path on every harness (Claude Code, Codex,
Antigravity and Local): the harness's own web search finds a page or image,
and the reply names it in `<Image url="…" query="Subject" />` inside a `ui`
block, or in a gallery or Markdown image it writes. Phrases in the person's
message can only veto a visual (text-only, no images, no web); they never add
one. See the Knowledge decision "Decisions/2026-12-22 — Chat visuals: the
model decides, phrases only veto".

Vesper never searches for images or chooses them itself. It only fetches,
checks and caches what the reply names:

- The reply-preview routes fetch each named page or image once per workspace
  through the guarded preview fetcher and keep the picture in the
  link-preview cache. The client loads it from the authenticated
  `/api/v1/link-previews/{id}/image` route.
- A composed `<Image url query>` must pass the shared safety check (at least
  320 pixels on the short side, aspect at most 3, not a developer site's
  card, no logo, favicon, placeholder or watermark), and a page must name at
  least half of the query's significant words. The fetcher tries other images
  declared by that page before site icons and recognizable publisher artwork.
  Link cards can still use these fallbacks. The cache records declared icons
  even when the file has an opaque name. Composed photos also check the image
  filename on cached previews. A rejected picture keeps its slot without an image.
- The composition binder fills in only what the model declared: weather,
  album artwork and track lists. It warms the cache for the direct image URLs
  the reply composed.

Older replies may carry a stored `photos` payload from a retired server pass
that chose photos when a reply settled. The messages API still returns it
and clients still render it; nothing writes it any more, and a client makes
no selection of its own when it is absent.

The guidance the model gets is in
[protocol/composable_replies.md](../../protocol/composable_replies.md); the
product description is in
[docs/product/composable-replies/README.md](../product/composable-replies/README.md).

## Streaming and motion

The Mac app reads the full reply for rich blocks and saving. Only the
displayed text is paced. The first words start immediately. The app groups
short bursts at whitespace and drains longer backlogs in larger groups.
A pending group is flushed on the first frame at or after 105 ms. Code uses
larger groups. A pending rich block or completed fence bypasses the queue.

New words fade over 220 ms. The stagger shortens as more words arrive together.
The cursor dims when writing pauses. Complete statistics and sample data rows
fade in as the parser accepts them. The server reports thumbnail dimensions so
a photo can reserve space while the client loads the image. A cached photo
keeps its first display time across tab changes. Reduce Motion in Vesper or
macOS disables pacing and fades.

The initial tuning replayed eight recorded Codex conversations through a
simulated 60 Hz display loop. Each update counts newly released characters.
The replay uses raw delta timestamps and the display pacing function. It
doesn't measure GPU frame time or include Markdown layout and network costs.

| Display policy | Updates over 30 characters | 95th percentile characters per update | 95th percentile added wait |
| --- | ---: | ---: | ---: |
| Original | 201 | 44 | 0 ms |
| Longer fade alone | 201 | 44 | 0 ms |
| Longer fade and adaptive pacing | 89 | 29 | 83 ms |

When tuning, check that each reply starts on the first available frame and
drains to exactly the source text. Check a large burst while the next one
arrives. A long per-word stagger can leave gaps between visible words.
