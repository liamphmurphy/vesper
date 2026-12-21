# Subject photos in personal Chat

For short questions such as “Tell me about Florence Pugh”, the desktop client
uses the accepted user message to start a photo lookup while the assistant is
working. Text streams independently. A progress note can precede the answer.
The photo appears when the introduction starts with the subject's name and
the image is ready. A gallery, hero, briefing or recommendation takes precedence.
Portraits sit beside simple introductions. Wide images, enlarged text and
complex Markdown keep the full reading width.

## Choosing photos across turns

Claude Code, Codex, Antigravity and Local share the same `find_photos` chat
tool. With web access enabled, the assistant can supply a public subject,
intent, event and publisher pages. The tool returns a gallery with preview
IDs and source pages. Each ID must match the workspace and the page. The
assistant can cite the page without copying a CDN link or inspecting pixels.

After the reply commits, Vesper independently checks eligible personal chats.
The question for that turn and up to 11 preceding questions inform the plan.
A factual follow-up stays text-only. A visual follow-up can use a subject
from an earlier question. Vesper considers the gallery, standalone Markdown
photos, numbered sources and licensed Commons results. It reuses a complete
tool gallery without starting another search. A result with no matches leaves
the text and sources available.

The Rust service fetches candidates concurrently, with eight shared slots,
a 12-second tool budget and a 10-second background budget. Slow sources drop
out individually. The assistant waits for a tool it calls. The background
work runs independently of text delivery and turn completion.

Commons answers API errors in a 200 reply. Its `cirrussearch-too-busy-error`
rejection is retried once after a short pause. A search that still fails,
times out or returns an unreadable body marks the result `unavailable`
rather than empty: the tool tells the assistant the photo search is down so
it can say so and offer to retry, and the pass logs the outage.

The messages API returns the chosen photos in `photos.items`. An empty list
records a decision to show none. An absent field allows the desktop's existing
streaming and legacy behavior. The desktop refreshes when a late result arrives.
Stored source URLs and image fingerprints let subsequent turns detect repeats
after reopening or forking the chat.

## Streaming and motion

The Mac app reads the full reply for subject matching, rich blocks and saving.
Only the displayed text is paced. The first words start immediately. The app
groups short bursts at whitespace and drains longer backlogs in larger groups.
A pending group is flushed on the first frame at or after 105 ms. Code uses
larger groups. A pending rich block or completed fence bypasses the queue.

New words fade over 220 ms. The stagger shortens as more words arrive together.
The cursor dims when writing pauses. Complete statistics and sample data rows
fade in as the parser accepts them. The server reports thumbnail dimensions so
the profile can reserve space while the client loads the image. A cached photo
keeps its first display time across tab changes. Reduce Motion in Vesper or
macOS disables pacing and fades.

## What leaves Vesper

For a streaming portrait, the desktop sends a message ID to the control plane.
The control plane checks ownership, the run's web permission and the stored question. It skips temporary,
local-only, hidden, repository and Space chats, attachments and context references.
The English Wikipedia API receives the extracted title, which can include a
person's name. A name alone cannot establish whether someone is a public figure.
Wikimedia Commons receives a filename and a request for the thumbnail. Use a
temporary chat to keep this automatic lookup off.

For a visual follow-up, Commons can receive the subject, recognized event
terms, year and a search term such as “dress”. Publisher sites receive page
and image requests through the guarded preview fetcher. The tool can also
send the public subject the assistant supplies. It checks the chat's web
permission and local-only restrictions. Publisher previews carry a source
link. They do not carry a grant to reuse the photo elsewhere.

Portrait discovery uses an exact English Wikipedia title, a Wikidata identifier and
a free lead image from Commons. The filename must contain the subject. The
server checks the creator, license metadata, JPEG decoding, size and shape.
This is a metadata filter. It cannot identify faces or rule out every bad crop.
Unclear matches and unavailable photos leave the answer readable. Film posters
hosted only under Wikipedia's non-free content policy are ineligible.

For a question like “Tell me about Courtney Miller from Smosh”, Wikipedia
receives the group name and Wikidata receives the person's name. Vesper looks
for a single exact English name with a membership or employment claim for
that group. Only a photo linked to the matching person can qualify. When
there is no eligible photo the app also skips the automatic article thumbnail
strip. The assistant can still provide an explicit gallery.

The authenticated workspace preview cache stores the JPEG and attribution by
subject title and optional affiliation. Portrait misses can retry after five
minutes. The preview sweep can remove pixels after 90 days. A stored selection
keeps its attribution and history, but the original preview may be unavailable.
There is no permanent media attachment to the message.

## Verification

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

The same question and reply excerpt were rendered in a 1280 × 825 pt macOS
GPUI window, with lookup disabled and enabled. Both captures show the reading
column. The separate streaming capture comes from a real Codex turn through a
disposable Vesper server and the Mac composer.

| Lookup disabled | Lookup enabled |
| --- | --- |
| ![Plain biography](../design-system/shots/subject-before.png) | ![Portrait with linked source and license](../design-system/shots/subject-after.png) |

![A live Codex reply with the portrait already visible while the first paragraph is being written](../design-system/shots/subject-streaming.png)

[Florence Pugh 2026](https://commons.wikimedia.org/wiki/File:Florence_Pugh_2026.jpg)
by Marlene Landu, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
The screenshots show the photo scaled to fit the conversation.

For a live check, repeat the question in fresh personal chats, then compare
against a temporary chat. Observe the photo request, first text, first visible
photo and settlement separately. Open the photo while text is streaming, press
Escape, switch tabs and return. Check an ambiguous name, an unavailable image
and a text-only explanation. Use the registry fixture to repeat the acceptance,
streaming, viewer and settlement checks across harnesses without provider logins.
