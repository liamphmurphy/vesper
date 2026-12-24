# Composable replies in Vesper

The same Markdown renderer handles personal Chat and Spaces. A reply can mix ordinary paragraphs with a fenced `ui` block containing native controls, short Markdown passages, pictures and data. The [authoring guide](../../../protocol/composable_replies.md) contains the examples used by the instruction builder and desktop fixtures.

## Native Mac captures

These are disposable Spaces conversations at 1280 × 1080. The before column shows a plain Markdown answer in the same build. Both columns use sample data, including an illustrative forecast. The album capture uses artwork from [Future Nostalgia](https://music.apple.com/us/album/1538003494) and [Radical Optimism](https://music.apple.com/us/album/1745741774) supplied to the gallery for the capture. The app fetches artwork through authenticated message previews.

| Question | Plain reply | Composed reply |
| --- | --- | --- |
| When should I take a walk in Portland? | ![Hourly conditions in a list](before-weather-tall.png) | ![Selectable weather graph with the suggested time shaded](weather-tall.png) |
| How do these two albums compare? | ![Comparison table](before-albums-tall.png) | ![Album artwork and separate listening and track list tabs](albums-tall.png) |
| When is a monthly pass cheaper? | ![Example costs for three ride counts](before-fares-tall.png) | ![Stepper bound to a bar chart of ticket and pass costs](fares-tall.png) |

[Compact album comparison](albums-760.png) · [Weather in light mode](weather-light.png) · [Savings in light mode](savings-light.png)

![Changing the contribution, term or return updates the balance and chart](savings-tall.png)

## Composing native visuals

| Timeline with dated milestones | Diagram with selectable connections |
| --- | --- |
| ![Apollo 11 mission timeline](timeline-tall.png) | ![Browser, API and database diagram in light mode](diagram-tall.png) |
| **Map with labeled stops and an offline route** | **Group estimate with local controls** |
| ![Oregon City and Portland with pin details](map-tall.png) | ![Stepper, choice, toggle and reset](controls-tall.png) |

[Compact estimate in light mode](controls-760.png)

- Mix charts, timelines, node diagrams and maps with prose, columns, tabs or conditional sections. Each visual keeps its own inspection state. In the fare example, clicking **Data** opens the values. Changing the ride count updates those values while the table stays open.
- Use `Series` with categories or scatter points. Values can reference local variables. The existing chart JSON also works inside `<Chart>…</Chart>` for specialized datasets such as heatmaps and flows. A failed calculation leaves the controls available so a different input can restore the chart.
- `Stepper`, `Slider`, `Toggle` and `Choice` update numeric state within the reply. `When` reveals an explanation or another component for a selected value. `Reset` restores initial input values. An input that no result references shows “No linked result” in place of an ineffective button. Adjustments are local and temporary.
- Maps use numeric latitude and longitude. The offline view connects supplied points with straight segments and measures their length. These are approximate distances. On macOS the existing **Load Apple Maps** action can request a basemap using coordinates.

## Picture templates

Off-screen captures from `capture_picture_replies` (`rust/vesper-gpui`), with flat sample pictures of known shapes: tall portraits, squares, posters and wide stills. The before column is the previous build drawing the same reply.

| Reply | Before | After |
| --- | --- | --- |
| One portrait, then prose | ![The portrait leaves a tall empty band above the prose](before-lone-portrait.png) | ![A 3:2 photo with the prose right below it](lone-portrait.png) |
| A portrait beside two album covers in a Row | ![The portrait is taller than the square covers](before-portrait-and-covers.png) | ![All three share one frame](portrait-and-covers.png) |

| Subject, Mention, Shelf and List | Gallery, People and a video List | Posters, Compare and artwork (light) |
| --- | --- | --- |
| ![Person card with facts, a linked album name, a shelf of covers and a song list with a glyph tile](templates-artist.png) | ![Four-photo grid with a count badge, round band portraits and 16:9 video thumbnails](templates-band.png) | ![Film posters, product tiles in a comparison and a painting on a backdrop](templates-objects-light.png) |

## Behavior

- The shared turn compiler selects a relevant example before retrieval adds other context. Vesper includes the reference with the request sent to the model so a resumed session gets the current syntax even if it caches the original instructions. Stored messages keep the original question. Simple questions and explicit requests for plain text should stay short.
- The model chooses the layout. Vesper parses a bounded tree and evaluates numeric expressions locally. Controls change only their own card and send no chat message. The grammar has no HTML, script execution, event handlers or general function calls. A malformed final block retains its source for inspection.
- A live fence renders partial components. Vesper strips provider-supplied resource snapshots before previewing a live composition and before storage. The server can bind weather from Open-Meteo, or artwork and track lists from the US Apple catalog. Photos are never searched for by Vesper. Historical answers keep the resolved metadata. Weather is hourly in the place’s local time. Availability, editions and track counts vary by region.
- Narrow recovery rules handle direct weather questions and album comparisons with a named artist when a model answers in prose. An explicit request for adjustable monthly savings can get local controls if the model omits them or invents a component. The illustration uses end-of-month deposits and monthly compounding. The recovery path skips prompts with additional numbers, such as a specified rate or time horizon.
- Pictures go in fixed templates: a Subject card, a Gallery laid out by count, a List with thumbnails, a scrolling Shelf, a People row, a Compare grid and a Mention preview on a name in the prose. The model says what each picture shows (`kind`); the frame and crop follow from that, so a portrait and album covers never sit side by side at different sizes. See [Photos in Chat](../../dev/chat-subject-photos.md#how-pictures-are-drawn).
- Other desktop surfaces using the shared rich Markdown renderer can display self-contained compositions. Chat resolves semantic queries at settlement and loads image URLs through the preview service. Pasting a query alone in a document does not initiate a search.

## Image sources and privacy

The model decides when a visual helps, guided by standing category guidance (named people, places, products, works, weather or trip conditions, quantities worth charting). Phrases in the person's message may only veto visuals (such as "text only" or "private"), never enable them. One image path serves every harness: the harness's own web search finds a page for each subject, and the model writes `<Image url="…" query="Subject">` with that page, a direct image URL, or the search result link exactly as given (search redirect links are allowed). `query` names the subject, such as "Sony WH-1000XM6", and Vesper checks that the picture shows it. An Image with no `url` resolves nothing, except album artwork (`<Image query="Album" artist="Artist">`, `<Tracks>`) and `<Weather>` forecasts. Lookups are off when web is off or the chat is local-only, temporary or hidden, and names that come only from memory, attachments, private notes or repositories stay out of them. The Local harness has no web search and gets text only. Chat and Spaces use the same Image element. The preview service checks destinations and redirects, limits downloads, verifies raster bytes and caches the result in the workspace. Clients request previews by message or live turn ID. A publisher can change the lead image or omit usable metadata, so keep essential descriptions in prose and cite the page.

Automatic searches and composed image previews require web access on the originating turn. They skip local-only, hidden and temporary chats, attachments, context references and recognized opt-outs. A supplied HTTPS page can be previewed without authorizing searches for words in its URL. Semantic lookups have a six-second budget.

For a follow-up like “compare her albums,” Vesper looks back at most ten user questions in the same chat, stopping at an excluded question. It can reuse one recognized subject such as Dua Lipa from “Tell me about Dua Lipa.” Only a full match authorizes reuse. The catalog receives an artist name and public IDs. Unrelated model suggestions can use a researched URL or the photo tool. The server does not send conversation history to a catalog.

Native search and explicit tool calls use their own permissions. Public subject recognition and opt-out matching are heuristics. The image provider sees the requested URL, and a valid public URL alone cannot prove where the model found it. Keep private information out of URLs and queries.

## Rechecking behavior

Run the normal Golden Spine tests with a disposable test database. The opt-in `golden_spine_plain_replies_gain_current_turn_resources` test uses the real API, dispatcher and loopback node with a fake text-only harness and live public lookups. The `composition::tests::public_sources` test checks the two providers directly.

For a live model evaluation use the [isolated trial](../../../spikes/instant-chat/README.md) with `SPIKE_CASES=composition`, `SPIKE_MODE=one-shot`, and the harness and model under test. This sends four fixed, tool-free prompts through a temporary conversation. It checks a forecast, two covers, a plain-text control and a savings slider. The trial records when local recovery supplies controls. It uses the normal account of the selected CLI or the loopback Local provider. Switch to `SPIKE_CASES=visuals` for the fare chart, Apollo 11 timeline, request diagram and two city pins. This trial parses the returned data with the client parsers and changes the ride count to check that the series actually responds. Use `SPIKE_CASES=images` for two supplied-source layouts, a text-only request and a catalog comparison. The test checks exact source URLs and album metadata with tools disabled. These trials are opt-in because they can use provider quota and require network access.

Two opt-in Golden Spine tests use live public providers and scripted model output. Run `cargo nextest run --manifest-path rust/Cargo.toml -p vesper --run-ignored only golden_spine_album_follow_up golden_spine_publisher_page` to exercise a conversational artist reference and to verify that a publisher page produces an image through the authenticated preview route.
