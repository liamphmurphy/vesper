# Composable replies in Vesper

The same Markdown renderer handles personal Chat and Spaces. A reply can mix ordinary paragraphs with a fenced `ui` block containing native controls, short Markdown passages, pictures and data. The [authoring guide](../../../protocol/composable_replies.md) contains the examples used by the instruction builder and desktop fixtures.

## Native Mac captures

These are disposable Spaces conversations at 1280 × 1080. The before column shows a plain Markdown answer in the same build. Both columns use sample data, including an illustrative forecast. The album capture uses artwork from [Future Nostalgia](https://music.apple.com/us/album/1538003494) and [Radical Optimism](https://music.apple.com/us/album/1745741774) supplied to the gallery for the capture. The app fetches artwork through authenticated message previews.

| Question | Plain reply | Composed reply |
| --- | --- | --- |
| When should I take a walk in Portland? | ![Hourly conditions in a list](before-weather-tall.png) | ![Selectable weather graph with the suggested time shaded](weather-tall.png) |
| How do these two albums compare? | ![Comparison table](before-albums-tall.png) | ![Album artwork and separate listening and track list tabs](albums-tall.png) |

[Compact album comparison](albums-760.png) · [Weather in light mode](weather-light.png) · [Savings in light mode](savings-light.png)

![Changing the contribution, term or return updates the balance and chart](savings-tall.png)

## Behavior

- The shared turn compiler selects a relevant example before retrieval adds other context. File-based instructions and system instructions carry the same grammar. An adapter can request the current example inline. Simple questions and explicit requests for plain text should stay short.
- The model chooses the layout. Vesper parses a bounded tree and evaluates numeric expressions locally. Controls change only their own card and send no chat message. The grammar has no HTML, script execution, event handlers or general function calls. A malformed final block retains its source for inspection.
- A live fence renders partial components. At settlement the server removes provider-supplied resource metadata. On eligible web-enabled turns it can resolve an explicitly named public subject against Open-Meteo, the US Apple catalog or the existing Commons service. The client loads images through the existing preview pipeline. Historical answers keep the resolved forecast and catalog metadata.
- The public lookup pass skips local-only, hidden and temporary chats and messages with attachments or context references. It checks opt-outs and limits network time to six seconds. Searches use short terms matched against the current question, such as a city or artist name. The lookup code has no access to chat history or repository files. When matching fails the prose remains available. Weather is an hourly forecast in the place’s local time. Availability, editions and track counts vary by region.
- Narrow recovery rules handle direct weather questions and album comparisons with a named artist when a model answers in prose. An explicit request for adjustable monthly savings can get local controls if the model omits them or invents a component. The illustration uses end-of-month deposits and monthly compounding. The recovery path skips prompts with additional numbers, such as a specified rate or time horizon.
- Other desktop surfaces using the shared rich Markdown renderer can display self-contained compositions. Web resolution happens during chat settlement. Pasting a query alone in a document does not initiate a search.

## Rechecking behavior

Run the normal Golden Spine tests with a disposable test database. The opt-in `golden_spine_plain_replies_gain_current_turn_resources` test uses the real API, dispatcher and loopback node with a fake text-only harness and live public lookups. The `composition::tests::public_sources` test checks the two providers directly.

For a live model evaluation use the [isolated trial](../../../spikes/instant-chat/README.md) with `SPIKE_CASES=composition`, `SPIKE_MODE=one-shot`, and the harness and model under test. This sends four fixed, tool-free prompts through a temporary conversation. It checks a forecast, two covers, a plain-text control and a savings slider. The trial records when local recovery supplies controls. It uses the normal account of the selected CLI or the loopback Local provider. These tests are opt-in because they can use provider quota and require network access.
