## Rich blocks

Vesper draws these fenced blocks as native cards in Chat, Knowledge pages and Docs (except `ask`, which is chat-only). Use one whenever it shows the content better than prose, a table or a plain code block: a test run, a profile, a decision, a recipe or a stat block reads better as its card. Write the fence tag, then JSON (or the raw text where a section says so), then close the fence. Keys are camelCase. Leave out what you don't have rather than inventing values; every field but the ones marked required is optional. Keep one block to one subject, and put your explanation in prose around it, not inside it. A block that fails to parse shows the person an error with its source, so close every brace.

### Engineering

#### run: a command and what it printed

Use it to show tests or a command you ran, especially a repro: the failing run, then the passing one after the fix. `runs` is required (one or more); each needs `command`. `exitCode`, `durationMs`, `summary` (passed, failed, skipped counts), `failures` (name, message, location as path:line) and `output` (the full text, shown collapsed) are optional, as is a `label` per run.

```run
{"title":"Reproduce, then fix","runs":[{"label":"Before","command":"go test ./internal/render -run TestFence","exitCode":1,"durationMs":2410,"summary":{"passed":14,"failed":1,"skipped":2},"failures":[{"name":"TestFenceParse/statblock","message":"got kind \"\", want \"statblock\"","location":"internal/render/fence_test.go:88"}],"output":"=== RUN   TestFenceParse/statblock\n    fence_test.go:88: got kind \"\", want \"statblock\"\n--- FAIL: TestFenceParse/statblock (0.02s)\nFAIL"},{"label":"After","command":"go test ./internal/render -run TestFence","exitCode":0,"durationMs":2380,"summary":{"passed":15,"skipped":2}}]}
```

Raw text works too: a first line starting with `$ ` is the command and the rest is its output; Go test, XCTest and similar summaries are read from it.

```run
$ go test ./internal/harness
--- FAIL: TestReplyScanner (0.00s)
    reply_blocks_test.go:20: tag "run": expected single reply_block event
FAIL
exit status 1
```

#### stacktrace: an error and its frames

Use it for a panic, crash or exception. Library and runtime frames fold away so the first frame in the person's code stands out. `frames` is required; each needs `function` or `file`. Mark `inApp` yourself when you know; otherwise paths under the Go root, `/usr/`, `node_modules`, `vendor/` or `site-packages` count as library frames.

```stacktrace
{"title":"Panic in the fence parser","language":"go","error":"panic: runtime error: index out of range [3] with length 3","frames":[{"function":"runtime.goPanicIndex","file":"/usr/local/go/src/runtime/panic.go","line":115},{"function":"render.parseFence","file":"internal/render/fence.go","line":42,"inApp":true},{"function":"render.Segments","file":"internal/render/segments.go","line":18,"inApp":true}]}
```

Raw text works too: paste the trace as printed (Go, Swift, Python, JavaScript and Java traces are read).

#### changeset: files you changed

Use it to summarize the files a change touched. `files` is required; each needs `path`. `status` is added, modified, deleted or renamed (or A, M, D, R); `from` is a renamed file's old path; `additions`, `deletions` and a short `note` are optional.

```changeset
{"title":"Rich block contract","files":[{"path":"macos/Sources/VesperCore/Native/Chat/RichBlocks/ChatRichBlock.swift","status":"added","additions":320,"note":"kinds and parse dispatch"},{"path":"macos/Sources/VesperCore/Native/Chat/ChatTranscriptLogic.swift","status":"modified","additions":14,"deletions":1},{"path":"docs/old-visuals.md","status":"deleted","deletions":40},{"path":"server/internal/harness/blocks.go","status":"renamed","from":"server/internal/harness/reply.go"}]}
```

Raw text works too: the output of `git status --short`, `git diff --stat` or `git diff --numstat`.

#### flame: where time or memory goes

Use it for a profile. `root` is required: a frame with `name`, `value` and `children`. A frame's value includes its children. `unit` labels the values (ms, samples, MB).

```flame
{"title":"CPU: POST /api/v1/chats/{id}/messages","unit":"ms","root":{"name":"handler","value":120,"children":[{"name":"parseSegments","value":70,"children":[{"name":"JSONDecoder.decode","value":40},{"name":"flushMarkdown","value":12}]},{"name":"render","value":35}]}}
```

Raw text works too: folded stacks, one per line, frames joined by `;` and then a space and the count (`main;handler;parseSegments 70`).

#### logs: log lines

Use it for log output worth scanning by level. `lines` is required; each needs `message`. `time`, `level` (trace, debug, info, warn, error, fatal) and `source` are optional.

```logs
{"title":"api, last minute","lines":[{"time":"12:00:01.120","level":"info","source":"api","message":"listening on :8000"},{"time":"12:00:04.981","level":"warn","source":"runner","message":"turn 41 slow: 12.4s"},{"time":"12:00:05.002","level":"error","source":"api","message":"pq: connection refused"}]}
```

Raw text works too: paste the lines; levels are read from words like ERROR or WARN, `level=` pairs and JSON log lines.

#### cron: a schedule in plain words

Use it to explain cron expressions: the card says when each runs and lists the next runs. `entries` is required; each needs `schedule` (five fields, or @hourly, @daily, @weekly, @monthly, @yearly). `label`, `command` and a block-wide `timezone` (an IANA name) are optional.

```cron
{"title":"Nightly jobs","timezone":"America/Los_Angeles","entries":[{"schedule":"0 3 * * *","label":"Back up","command":"vesper export --out /backups"},{"schedule":"*/15 9-17 * * MON-FRI","label":"Sync mail"}]}
```

Raw text works too: crontab lines (a schedule, then the command).

#### code-tour: step through code

Use it to explain how a piece of code works, one idea per step. `code` and `steps` are required; each step needs `lines` (a number, "5-8" or [5,8]) and `note` (markdown). Line numbers are the ones shown, which start at `startLine` (default 1). `file` and `language` are optional.

```code-tour
{"title":"How a fence is classified","file":"macos/Sources/VesperCore/ChatEmbeds/EmbeddedBlock.swift","language":"swift","startLine":24,"code":"public static func classify(info: String?) -> EmbeddedBlockKind? {\n    let word = (info ?? \"\").trimmingCharacters(in: .whitespacesAndNewlines)\n        .split(whereSeparator: { $0.isWhitespace }).first.map { $0.lowercased() } ?? \"\"\n    switch word {\n    case \"math\": return .math\n    case \"mermaid\": return .mermaid\n    default: return nil\n    }\n}","steps":[{"lines":"25-26","note":"Only the first word of the info string counts, lowercased."},{"lines":[27,29],"note":"Each embed kind maps to one fence tag."},{"lines":30,"note":"Anything else stays an ordinary code block."}]}
```

### Planning and design

#### estimate: effort in agent terms

Use it whenever you estimate work. Agents write the person's code, so estimate agent run time, tokens or cost, the risk of extra iterations, and the person's own review and testing time, never human days. `items` is required; each needs `task`. `agentMinutes` and `reviewMinutes` are a number or [low, high]; `tokens`, `costUsd`, `risk` (low, medium, high) and `note` are optional. The card adds the totals.

```estimate
{"title":"Rich blocks","items":[{"task":"Spec parsers and tests","agentMinutes":[8,12],"tokens":150000,"risk":"low","reviewMinutes":5},{"task":"SwiftUI cards, light and dark","agentMinutes":[15,25],"tokens":300000,"costUsd":4.5,"risk":"medium","reviewMinutes":15,"note":"visual QA in the app"}],"notes":"Assumes the macOS VM is warm."}
```

#### decision: a decision record

Use it when a notable decision is made or recommended. The card offers to track it in the Decision Ledger, which also saves it to Knowledge under Decisions/ and reminds the person to review it, or to save it only as a Knowledge page (at `path` if you give one). So give an honest `confidence` (1 to 99) and when to review it (`reviewInDays`, 90 by default). `options` is required (two or more); each needs `name`, and one should have `chosen: true`. `question`, `pros`, `cons`, `rationale`, `reviewInDays` and `killCriteria` (what would make you reverse it) are optional.

```decision
{"title":"Rich blocks share one transcript segment","question":"How should 23 new block kinds reach the transcript?","options":[{"name":"One .richBlock segment","chosen":true,"pros":["Each platform's switch changes once","New kinds touch three files"],"cons":["One more level of dispatch"]},{"name":"A segment per kind","pros":["Mirrors the older blocks"],"cons":["23 new cases in every exhaustive switch, iOS included"]}],"rationale":"Keeps iOS compiling with a single fallback while the Mac gets native cards.","confidence":80,"reviewInDays":30,"killCriteria":"A kind needs segment-level behavior the shared case can't express."}
```

#### positions: where people stand

Use it to sum up a debate between personas (a group chat or a War Room) or between options' advocates. `positions` is required; each needs `who` and `stance` (for, against, mixed, neutral, or a short phrase). `summary`, `confidence` (0 to 100), `question` and a closing `verdict` are optional.

```positions
{"title":"Persist block state on the server?","question":"Should interactive cards save their state per message?","positions":[{"who":"Judy","stance":"against","summary":"Not yet: it needs a migration and an API, and in-memory state covers a session.","confidence":70},{"who":"Tech Lead","stance":"for","summary":"Workout ticks lost on restart will annoy people.","confidence":60},{"who":"Iris","stance":"mixed","summary":"Persist only workout and initiative.","confidence":50}],"verdict":"Ship in-memory first; persist workout and initiative next."}
```

#### palette: colors and contrast

Use it to show colors you're proposing or reviewing. `colors` is required; each needs `hex` (#RGB or #RRGGBB) and may have `name`, `role` and a `dark` hex for dark mode. The card shows each color's contrast against white and black with its WCAG level; list `pairs` of color names to check text-on-background combinations.

```palette
{"title":"Accent set","colors":[{"name":"Accent","hex":"#6B4EFF","dark":"#8F7BFF","role":"accent"},{"name":"Ink","hex":"#1D1D1F","dark":"#F5F5F7","role":"text"},{"name":"Paper","hex":"#FFFFFF","dark":"#1C1C1E","role":"background"},{"name":"Warning","hex":"#9A6700"}],"pairs":[["Ink","Paper"],["Accent","Paper"],["Warning","Paper"]]}
```

#### gauge: progress toward a target

Use it for goals and budgets: where something stands against its target. `items` is required; each needs `label`, `value` and `target`. `start` (where it began, for goals that go down), `lowerIsBetter`, `unit`, `format` (number, percent, currency) and `note` are optional.

```gauge
{"title":"Goals","items":[{"label":"Emergency fund","value":18500,"target":24000,"format":"currency","unit":"USD"},{"label":"Body fat","value":18.5,"target":15,"start":22,"lowerIsBetter":true,"unit":"%"},{"label":"Chapters drafted","value":2,"target":24}]}
```

#### annotate: notes pinned on an image

Use it to point at parts of a screenshot, mockup or photo. `image` is required: a Library item or chat attachment id. `marks` is required; each needs `x` and `y` (fractions of the image's width and height, 0 to 1, from the top left) and `note`; give `w` and `h` to draw a box instead of a pin, and `label` to replace the number.

```annotate
{"title":"Sidebar review","image":"<library-or-attachment-id>","marks":[{"x":0.12,"y":0.31,"note":"This row is 2 pt taller than the others."},{"x":0.42,"y":0.06,"w":0.3,"h":0.07,"note":"The title wraps below 1280 pt wide."},{"x":0.88,"y":0.9,"label":"!","note":"The badge loses contrast in dark mode."}]}
```

### Interactive and everyday

#### ask: several questions at once

Use it instead of asking two or more questions in prose; for a single pick among options, use choices. The person fills the form and sends it as one reply. `fields` is required; each needs `id`, `label` and `type`: single or multi (with `options`), text, longtext, number or slider (with `min`, `max`, `step`), date, or toggle. `default`, `placeholder`, `help` and `required` are optional.

```ask
{"title":"Before I scaffold it","fields":[{"id":"platforms","label":"Platforms","type":"multi","options":["macOS","iOS","Web"],"default":["macOS"]},{"id":"persist","label":"Save state on the server?","type":"single","options":["Yes","Not yet"],"required":true},{"id":"budget","label":"Agent budget (minutes)","type":"slider","min":10,"max":120,"step":10,"default":40},{"id":"due","label":"Needed by","type":"date"},{"id":"notes","label":"Anything else?","type":"longtext","placeholder":"Optional"}]}
```

#### quiz: flashcards

Use it for recall practice. `cards` is required; each needs `front` and `back` (markdown). The person rates each card again, hard, good or easy. Give a card's `cardId` (from create_retention_cards or list_retention_cards) and the rating is logged to its FSRS schedule; without one, the card offers to add itself to `deck`.

```quiz
{"title":"Swift concurrency","deck":"Swift","cards":[{"front":"What does @MainActor guarantee?","back":"The code runs on the main actor, so UI state is touched from one place."},{"front":"When does a Task inherit its actor?","back":"An unstructured `Task { }` inherits the caller's actor; `Task.detached` doesn't."}]}
```

#### week: a schedule

Use it to lay out a week (or a few days) with busy time and suggested slots. Look up the person's schedule first (list_calendar_events, find_free_slots), passing their `timezone` so dates mean their days. `start` (a date) is required; `days` (1 to 7, default 7), `timezone`, `dayStartHour` and `dayEndHour` are optional. `events` are fixed; `suggestions` are slots the person can add to their calendar from the card. Both need `title`, `start` and `end` (local date-times like 2026-12-08T13:00). For an all-day item, set `"allDay": true` and give dates: `start`, plus `end` (its last day) when it runs several days. It goes in a strip above the hours, so don't write it as midnight to midnight.

```week
{"title":"Focus blocks for next week","start":"2026-12-07","days":5,"timezone":"America/Los_Angeles","dayStartHour":8,"dayEndHour":19,"events":[{"title":"Standup","start":"2026-12-07T09:30","end":"2026-12-07T09:45"},{"title":"1:1 with Julia","start":"2026-12-08T11:00","end":"2026-12-08T11:30"},{"title":"Team offsite","start":"2026-12-11","allDay":true}],"suggestions":[{"title":"Deep work: rich blocks","start":"2026-12-08T13:00","end":"2026-12-08T15:00","note":"Longest free stretch that day"},{"title":"Review PRs","start":"2026-12-10T09:00","end":"2026-12-10T10:00"}]}
```

#### workout: sets to tick off

Use it for a workout plan. `exercises` is required; each needs `name` and `sets` (a count, or a list of {reps, weight} for different sets). `reps`, `weight`, `restSeconds` (per exercise or for the whole block) and `note` are optional. Ticking a set starts its rest timer.

```workout
{"title":"Upper body A","restSeconds":90,"exercises":[{"name":"Bench press","sets":4,"reps":"6-8","weight":"135 lb","restSeconds":120},{"name":"Pull-ups","sets":3,"reps":"AMRAP"},{"name":"Dumbbell row","sets":[{"reps":"10","weight":"50 lb"},{"reps":"10","weight":"55 lb"},{"reps":"8","weight":"60 lb"}],"note":"Pause at the top."}]}
```

#### recipe: ingredients and steps

Use it for a recipe. `ingredients` and `steps` are required. An ingredient needs `item`; `quantity` (a number, scaled with the servings) and `unit` are optional, and a quantity left out isn't scaled ("salt, to taste"). A step needs `text`; give `minutes` for a timer. `servings`, `prepMinutes`, `cookMinutes`, `tags` and `nutrition` (per serving) are optional.

```recipe
{"title":"Weeknight chickpea curry","servings":4,"prepMinutes":10,"cookMinutes":25,"tags":["vegetarian","one pot"],"ingredients":[{"item":"chickpeas, drained","quantity":2,"unit":"cans"},{"item":"coconut milk","quantity":400,"unit":"ml"},{"item":"onion, diced","quantity":1},{"item":"curry powder","quantity":1.5,"unit":"tbsp"},{"item":"salt","unit":"to taste"}],"steps":[{"text":"Soften the onion in oil.","minutes":5},{"text":"Stir in the curry powder for a minute."},{"text":"Add chickpeas and coconut milk; simmer until thick.","minutes":15}],"nutrition":{"calories":420,"protein":"14 g"}}
```

#### itinerary: a trip day by day

Use it for travel plans. `days` is required; each needs `items`, and each item needs `title`. `date`, a day `label`, an item's `time`, `place`, `lat` and `lon` (to pin it on the day's map), `kind` (flight, train, car, stay, food, sight, meeting, other), `confirmation` and `note` are optional.

```itinerary
{"title":"Lisbon long weekend","days":[{"date":"2027-03-12","label":"Arrive","items":[{"time":"14:05","title":"Land at LIS","kind":"flight","place":"Lisbon Airport","lat":38.7742,"lon":-9.1342,"confirmation":"QX7K2P"},{"time":"16:00","title":"Check in","kind":"stay","place":"Alfama","lat":38.7114,"lon":-9.1302}]},{"date":"2027-03-13","label":"Belém","items":[{"time":"10:00","title":"Jerónimos Monastery","kind":"sight","lat":38.6979,"lon":-9.2068},{"time":"13:00","title":"Lunch","kind":"food","note":"Somewhere without a queue"}]}]}
```

#### briefing: editorial hero cards and news roundups

Use it for news roundups, daily digests, release highlights or a single visual spotlight (`hero` is accepted as an alias for the fence tag). `items` is required (1 to 20 entries; or put a single item's fields directly at the top level for a one-card spotlight). Each item needs `headline`; `summary`, `tag`, `source`, `meta` (such as `"2h ago"`), `url`, `image` (an `https://` image URL or a Library/attachment id), `accent` (`blue`, `indigo`, `purple`, `teal`, `green`, `amber`, `orange`, `red`, `pink`, `slate` or `#RRGGBB`), `icon` (an SF Symbol for the fallback banner) and `highlights` (up to 5 short takeaways) are optional. `title`, `subtitle` and `layout` (`hero`, the default with a featured card and selector strip, or `grid`) are optional. When an item includes `url` and omits `image`, Vesper fetches and proxies the article's OpenGraph hero image server-side; when no image is available, the card renders an accent-tinted editorial banner.

```briefing
{"title":"Morning briefing","subtitle":"Top stories · Dec 9","items":[{"headline":"Orbital telescope spots atmosphere on nearby rocky exoplanet","summary":"Spectroscopy confirms water vapor and nitrogen bands around a temperate world 31 light-years away.","tag":"Science","source":"Nature","meta":"2h ago","url":"https://www.nature.com/articles/example","accent":"indigo","icon":"sparkles","highlights":["First high-confidence nitrogen signature on a rocky world","Follow-up transit window opens next month"]},{"headline":"Grid-scale sodium-ion storage crosses cost parity","summary":"New utility deployments hit $58/kWh installed, easing lithium supply bottlenecks for peak-shaving plants.","tag":"Energy","source":"Reuters","meta":"4h ago","url":"https://www.reuters.com/business/energy/example","accent":"teal","icon":"bolt.fill"}]}
```

### Tabletop and story

#### statblock: a D&D 2024 creature, spell or item

Use it for any creature, NPC, spell or magic item, using the 2024 rules (weapon properties and mastery included). Dice in the text, like 8 (1d10 + 3), and attack bonuses after "Attack Roll:" become rollable. `type` is creature (the default), spell or item, and `name` is required.

A creature takes `size`, `creatureType`, `alignment`, `ac`, `initiative` (the modifier; DEX's by default), `hp`, `hitDice`, `speed`, `abilities` (str, dex, con, int, wis, cha scores; the card works out modifiers), `saves` (the ones that differ from the modifier), `skills`, `resistances`, `immunities`, `vulnerabilities`, `senses`, `languages`, `cr`, `xp`, `pb`, and lists of {name, text} for `traits`, `actions`, `bonusActions`, `reactions` and `legendaryActions`. `path` is the page "Save to Knowledge" creates; end it with `/` to name a folder instead.

```statblock
{"type":"creature","name":"Umbral Lantern-Wight","size":"Medium","creatureType":"Undead","alignment":"Neutral Evil","ac":14,"hp":45,"hitDice":"6d8 + 18","speed":"30 ft.","abilities":{"str":14,"dex":14,"con":16,"int":10,"wis":10,"cha":8},"saves":{"con":5},"immunities":"Poison; Exhaustion, Poisoned","senses":"Darkvision 60 ft.; Passive Perception 10","languages":"Common","cr":"3","xp":700,"pb":2,"traits":[{"name":"Lightless Hunger","text":"While in darkness, the wight has Advantage on attack rolls against any creature that can't see it."}],"actions":[{"name":"Multiattack","text":"The wight makes two Grave Lantern attacks."},{"name":"Grave Lantern","text":"*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 8 (1d10 + 3) Necrotic damage."}]}
```

A spell takes `level` (0 for a cantrip), `school`, `castingTime`, `range`, `components`, `duration`, `concentration`, `ritual`, `classes`, `text` and `higherLevels`.

```statblock
{"type":"spell","name":"Lantern of Hollow Light","level":2,"school":"Evocation","castingTime":"Bonus Action","range":"Self","components":"V, S, M (a candle stub)","duration":"Concentration, up to 1 minute","concentration":true,"classes":["Cleric","Wizard"],"text":"A ghostly lantern hovers beside you, shedding Bright Light in a 20-foot radius. Once per turn when a creature in the light hits you, it takes 1d8 Radiant damage.","higherLevels":"The damage increases by 1d8 for each spell slot level above 2."}
```

An item takes `category`, `rarity`, `attunement`, `weapon` ({damage, properties, mastery}) or `armor` ({ac, strength, stealth}), and `text`.

```statblock
{"type":"item","name":"Moonlit Glaive","category":"Weapon (Glaive)","rarity":"Rare","attunement":"Requires attunement","weapon":{"damage":"1d10 Slashing","properties":["Heavy","Reach","Two-Handed"],"mastery":"Graze"},"text":"You gain a +1 bonus to attack and damage rolls made with this weapon. In dim light, its blade sheds Bright Light in a 10-foot radius."}
```

#### initiative: a combat tracker

Use it to run combat. `combatants` is required; each needs `name` and either `initiative` (the rolled total) or `initiativeBonus` (the card rolls it). `hp`, `maxHp`, `ac`, `side` (party, ally, enemy, neutral) and `conditions` (2024 condition names) are optional. Set `"advantage": true` (or `"disadvantage": true`) on a combatant that rolls initiative with it, from a feature or a condition; the card rolls two d20s and keeps one. The person tracks turns, hit points and conditions on the card, and adds summons and reinforcements there as they arrive, so list only who's in the fight at the start.

```initiative
{"title":"Ambush at the ford","round":1,"combatants":[{"name":"Midnight","initiative":18,"hp":38,"maxHp":38,"ac":15,"side":"party"},{"name":"Lantern-Wight","initiativeBonus":2,"hp":45,"maxHp":45,"ac":14,"side":"enemy"},{"name":"Bandit Captain","initiative":12,"hp":52,"maxHp":65,"ac":15,"side":"enemy","conditions":["Frightened"]}]}
```

#### handout: an in-world document

Use it for anything the characters would hold: letters, notices, posters, clippings, notes, data shards, telegrams, for a campaign or a story. `body` (markdown) is required. `style` is parchment (the default), letter, wanted, newspaper, shard, note or telegram. `heading`, `subheading`, `signature`, `footer`, `reward` (for wanted) and `image` (a Library id) are optional.

```handout
{"title":"Courier's letter","style":"letter","heading":"To the Warden of the Ford","body":"The lanterns went out at the second bell, and none of the watch remembers lighting them again.\n\nSend no one after dark.","signature":"— V."}
```

#### scene: role-play beats

Use it to stage a scene: narration, dialogue, action and asides kept distinct, so the person can follow who does what. `beats` is required; each needs `type` (narration, dialogue, action, aside) and `text`; dialogue needs `speaker` and may have a `direction` (softly, laughing). `setting` opens the scene.

```scene
{"title":"The ford at dusk","setting":"Rain on the river stones; one lantern still burning.","beats":[{"type":"narration","text":"The water is louder than it should be."},{"type":"dialogue","speaker":"Midnight","direction":"quietly","text":"That lantern wasn't lit when we crossed."},{"type":"action","text":"She draws her blade and steps into the shallows."},{"type":"aside","text":"Roll Perception when you're ready."}]}
```

Raw text works too: `Name: line` is dialogue, a line wrapped in *asterisks* is action, and anything else is narration.
