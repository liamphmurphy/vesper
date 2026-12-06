import XCTest
@testable import VesperCore

/// The interactive and everyday rich blocks: each kind parses the playbook's own example, and the
/// logic its card leans on (answer replies, week layout, set expansion, scaling) holds at its edges.
final class ChatRichBlocksInteractiveTests: XCTestCase {
    // MARK: - ask

    private let askExample = #"{"title":"Before I scaffold it","fields":[{"id":"platforms","label":"Platforms","type":"multi","options":["macOS","iOS","Web"],"default":["macOS"]},{"id":"persist","label":"Save state on the server?","type":"single","options":["Yes","Not yet"],"required":true},{"id":"budget","label":"Agent budget (minutes)","type":"slider","min":10,"max":120,"step":10,"default":40},{"id":"due","label":"Needed by","type":"date"},{"id":"notes","label":"Anything else?","type":"longtext","placeholder":"Optional"}]}"#

    private func ask(_ code: String) throws -> ChatAskSpec {
        try ChatAskSpec.parse(code).get()
    }

    func testAskParsesThePlaybookExample() throws {
        let spec = try ask(askExample)
        XCTAssertEqual(spec.title, "Before I scaffold it")
        XCTAssertEqual(spec.fields.map(\.id), ["platforms", "persist", "budget", "due", "notes"])
        XCTAssertEqual(spec.fields.map(\.type), [.multi, .single, .slider, .date, .longtext])
        XCTAssertEqual(spec.fields[0].defaultAnswer, .choices(["macOS"]))
        XCTAssertTrue(spec.fields[1].required)
        XCTAssertEqual(spec.fields[2].sliderRange, 10...120)
        XCTAssertEqual(spec.fields[2].sliderStep, 10)
        XCTAssertEqual(spec.fields[2].defaultAnswer, .number(40))
        XCTAssertEqual(spec.fields[4].placeholder, "Optional")
        XCTAssertTrue(spec.markdownFallback.contains("Save state on the server?"))
        XCTAssertTrue(spec.markdownFallback.contains("(required)"))
        XCTAssertTrue(spec.markdownFallback.contains("macOS, iOS, Web"))
    }

    func testAskRequiresItsRequiredFieldsBeforeSending() throws {
        let spec = try ask(askExample)
        let initial = spec.effectiveAnswers(drafts: [:])
        XCTAssertFalse(spec.canSend(initial))
        XCTAssertEqual(spec.missingRequired(initial), ["Save state on the server?"])
        let answered = spec.effectiveAnswers(drafts: ["persist": .choices(["Yes"])])
        XCTAssertTrue(spec.canSend(answered))
        XCTAssertEqual(spec.missingRequired(answered), [])
    }

    func testAskReplyRoundTripsThroughTheAnswerParser() throws {
        let spec = try ask(askExample)
        let answers = spec.effectiveAnswers(drafts: [
            "platforms": .choices(["macOS", "Web"]),
            "persist": .choices(["Not yet"]),
            "notes": .text("First line\nSecond line"),
        ])
        let reply = spec.replyMessage(answers: answers)
        XCTAssertEqual(reply, """
        **Platforms:** macOS, Web
        **Save state on the server?:** Not yet
        **Agent budget (minutes):** 40
        **Needed by:** —
        **Anything else?:** First line
        Second line
        """)
        let read = try XCTUnwrap(spec.submittedAnswers(nextMessageBody: reply))
        XCTAssertEqual(read["platforms"], "macOS, Web")
        XCTAssertEqual(read["persist"], "Not yet")
        XCTAssertEqual(read["budget"], "40")
        XCTAssertEqual(read["due"], "—")
        XCTAssertEqual(read["notes"], "First line\nSecond line")
        for field in spec.fields where field.id != "notes" {
            XCTAssertEqual(read[field.id], ChatAskSpec.displayValue(answers[field.id]))
        }
        XCTAssertNil(spec.submittedAnswers(nextMessageBody: "Sounds good, go ahead"))
        XCTAssertNil(spec.submittedAnswers(nextMessageBody: nil))
    }

    func testAskFormatsDatesTogglesAndNumbers() throws {
        let spec = try ask(#"{"fields":[{"id":"d","label":"When","type":"date","default":"2026-12-24"},{"id":"t","label":"Remote","type":"toggle","default":true},{"id":"n","label":"Seats","type":"number","min":1,"max":10}]}"#)
        var answers = spec.effectiveAnswers(drafts: ["n": .text("4")])
        XCTAssertEqual(answers["n"], .number(4))
        XCTAssertEqual(spec.replyMessage(answers: answers), "**When:** 2026-12-24\n**Remote:** Yes\n**Seats:** 4")
        XCTAssertEqual(spec.submittedAnswers(nextMessageBody: spec.replyMessage(answers: answers))?["t"], "Yes")

        answers = spec.effectiveAnswers(drafts: ["n": .text("lots"), "t": .toggle(false)])
        XCTAssertEqual(ChatAskSpec.problem(for: spec.fields[2], answer: answers["n"]), "Enter a number")
        XCTAssertFalse(spec.canSend(answers))
        XCTAssertEqual(ChatAskSpec.problem(for: spec.fields[2], answer: .number(11)), "At most 10")
        XCTAssertEqual(ChatAskSpec.displayValue(answers["t"]), "No")

        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC")!
        let date = try XCTUnwrap(ChatAskSpec.date(from: "2026-12-24", calendar: utc))
        XCTAssertEqual(ChatAskSpec.dateString(from: date, calendar: utc), "2026-12-24")
        XCTAssertEqual(ChatAskSpec.Answer(json: ChatAskSpec.Answer.choices(["a", "b"]).json), .choices(["a", "b"]))
    }

    func testAskTreatsUnknownTypesAsTextAndDropsUnusableFields() throws {
        let spec = try ask(#"{"fields":[{"id":"a","label":"A","type":"colour"},{"id":"b","label":"B","type":"single"},{"id":"a","label":"Again","type":"text"},{"label":"No id","type":"text"}]}"#)
        XCTAssertEqual(spec.fields.map(\.id), ["a"])
        XCTAssertEqual(spec.fields[0].type, .text)

        XCTAssertEqual(ChatAskSpec.parse(#"{"title":"x"}"#).failureMessage, "An ask block needs a fields list.")
        XCTAssertNotNil(ChatAskSpec.parse(#"{"fields":[{"id":"b","label":"B","type":"multi"}]}"#).failureMessage)
    }

    func testAskClearedFieldStaysEmptyOverItsDefault() throws {
        let spec = try ask(#"{"fields":[{"id":"pick","label":"Pick","type":"single","options":["A","A","B"],"default":"A"},{"id":"when","label":"When","type":"date","default":"2026-12-24"}]}"#)
        XCTAssertEqual(spec.fields[0].options, ["A", "B"], "duplicate options are dropped")
        // The card stores a cleared pick or date as an empty answer, which must survive the state
        // store and win over the field's default.
        let cleared: [String: ChatAskSpec.Answer] = [
            "pick": try XCTUnwrap(ChatAskSpec.Answer(json: ChatAskSpec.Answer.choices([]).json)),
            "when": try XCTUnwrap(ChatAskSpec.Answer(json: ChatAskSpec.Answer.date("").json)),
        ]
        let answers = spec.effectiveAnswers(drafts: cleared)
        XCTAssertTrue(spec.canSend(answers))
        XCTAssertEqual(spec.replyMessage(answers: answers), "**Pick:** —\n**When:** —")
    }

    func testAskReplyLabelsDropAsterisksAndLineBreaks() throws {
        let spec = try ask(#"{"fields":[{"id":"a","label":"**Bold** name","type":"text"},{"id":"b","label":"Two\nlines","type":"text"}]}"#)
        let reply = spec.replyMessage(answers: ["a": .text("x"), "b": .text("y")])
        XCTAssertEqual(reply, "**Bold name:** x\n**Two lines:** y")
        XCTAssertEqual(spec.submittedAnswers(nextMessageBody: reply), ["a": "x", "b": "y"])
    }

    func testAskKeyboardFieldNavigationAndDigitSelection() throws {
        let spec = try ask(askExample)
        XCTAssertEqual(spec.keyboardSelectableFieldIds, ["platforms", "persist"])

        // Defaults to the first unanswered required selectable field ("persist"), not "platforms".
        let initial = spec.effectiveAnswers(drafts: [:])
        XCTAssertEqual(spec.resolveActiveFieldId(nil, answers: initial), "persist")
        XCTAssertEqual(spec.stepActiveFieldId(from: "persist", delta: -1, answers: initial), "platforms")
        XCTAssertEqual(spec.stepActiveFieldId(from: "platforms", delta: -1, answers: initial), "platforms")
        XCTAssertEqual(spec.stepActiveFieldId(from: "platforms", delta: 1, answers: initial), "persist")

        // Single-select digit picking selects and toggles cleanly.
        let singleField = spec.fields[1]
        XCTAssertEqual(ChatAskSpec.applyingDigitKey("1", to: singleField, current: nil), .choices(["Yes"]))
        XCTAssertEqual(ChatAskSpec.applyingDigitKey("1", to: singleField, current: .choices(["Yes"])), .choices([]))
        XCTAssertNil(ChatAskSpec.applyingDigitKey("3", to: singleField, current: nil))

        // Multi-select digit picking toggles while preserving option order.
        let multiField = spec.fields[0]
        XCTAssertEqual(
            ChatAskSpec.applyingDigitKey("3", to: multiField, current: .choices(["macOS"])),
            .choices(["macOS", "Web"])
        )
        XCTAssertEqual(
            ChatAskSpec.applyingDigitKey("1", to: multiField, current: .choices(["macOS", "Web"])),
            .choices(["Web"])
        )
        XCTAssertNil(ChatAskSpec.applyingDigitKey("0", to: multiField, current: nil))

        // Non-choice fields ignore digits.
        XCTAssertNil(ChatAskSpec.applyingDigitKey("1", to: spec.fields[4], current: nil))
    }

    // MARK: - quiz

    private let quizExample = #"{"title":"Swift concurrency","deck":"Swift","cards":[{"front":"What does @MainActor guarantee?","back":"The code runs on the main actor, so UI state is touched from one place."},{"front":"When does a Task inherit its actor?","back":"An unstructured `Task { }` inherits the caller's actor; `Task.detached` doesn't."}]}"#

    func testQuizParsesThePlaybookExample() throws {
        let spec = try ChatQuizSpec.parse(quizExample).get()
        XCTAssertEqual(spec.title, "Swift concurrency")
        XCTAssertEqual(spec.deckName, "Swift")
        XCTAssertEqual(spec.cards.count, 2)
        XCTAssertEqual(spec.unsavedCards.count, 2)
        XCTAssertEqual(spec.progressLabel(index: 0), "1 / 2")
        XCTAssertTrue(spec.markdownFallback.contains("What does @MainActor guarantee?"))
        XCTAssertTrue(spec.markdownFallback.contains("`Task.detached` doesn't"))
    }

    func testQuizKeepsCardIdsSkipsHalfCardsAndTallies() throws {
        let spec = try ChatQuizSpec.parse(#"{"cards":[{"front":"Q","back":"A","cardId":"c1"},{"front":"Only a front"}]}"#).get()
        XCTAssertEqual(spec.cards, [ChatQuizSpec.Card(front: "Q", back: "A", cardId: "c1")])
        XCTAssertEqual(spec.unsavedCards, [])
        XCTAssertEqual(spec.deckName, "General")

        let tally = ChatQuizSpec.tally([.good, .again, .good, .easy])
        XCTAssertEqual(tally.map(\.rating), [.again, .hard, .good, .easy])
        XCTAssertEqual(tally.map(\.count), [1, 0, 2, 1])

        // A bare `id` is the persona's own numbering, not a retention card.
        let numbered = try ChatQuizSpec.parse(#"{"cards":[{"id":"q1","front":"Q","back":"A"}]}"#).get()
        XCTAssertNil(numbered.cards[0].cardId)
        XCTAssertEqual(numbered.unsavedCards.count, 1)

        XCTAssertEqual(ChatQuizSpec.parse(#"{"deck":"x"}"#).failureMessage, "A quiz block needs a cards list.")
        XCTAssertNotNil(ChatQuizSpec.parse(#"{"cards":[{"front":"Q"}]}"#).failureMessage)
    }

    // MARK: - week

    private let weekExample = #"{"title":"Focus blocks for next week","start":"2026-12-07","days":5,"timezone":"America/Los_Angeles","dayStartHour":8,"dayEndHour":19,"events":[{"title":"Standup","start":"2026-12-07T09:30","end":"2026-12-07T09:45"},{"title":"1:1 with Julia","start":"2026-12-08T11:00","end":"2026-12-08T11:30"},{"title":"Team offsite","start":"2026-12-11","allDay":true}],"suggestions":[{"title":"Deep work: rich blocks","start":"2026-12-08T13:00","end":"2026-12-08T15:00","note":"Longest free stretch that day"},{"title":"Review PRs","start":"2026-12-10T09:00","end":"2026-12-10T10:00"}]}"#

    private func utc(_ text: String) -> Date {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: text)!
    }

    func testWeekParsesThePlaybookExampleInItsTimeZone() throws {
        let spec = try ChatWeekSpec.parse(weekExample).get()
        XCTAssertEqual(spec.days, 5)
        XCTAssertEqual(spec.timeZoneID, "America/Los_Angeles")
        XCTAssertEqual(spec.items.map(\.title), ["Standup", "1:1 with Julia", "Team offsite", "Deep work: rich blocks", "Review PRs"])
        XCTAssertEqual(spec.items.map(\.isSuggestion), [false, false, false, true, true])
        XCTAssertEqual(spec.items.map(\.allDay), [false, false, true, false, false])
        XCTAssertEqual(spec.allDayBars.map(\.firstDay), [4])
        // 09:30 in Los Angeles in December is 17:30 UTC.
        XCTAssertEqual(spec.items[0].start, utc("2026-12-07T17:30:00Z"))
        XCTAssertEqual(spec.items[3].end, utc("2026-12-08T23:00:00Z"))
        XCTAssertEqual(spec.items[3].note, "Longest free stretch that day")
        XCTAssertEqual(spec.dayBlocks.count, 5)
        XCTAssertEqual(spec.dayBlocks[0].first?.startMinute, 570)
        XCTAssertEqual(spec.dayBlocks[0].first?.endMinute, 585)
        XCTAssertEqual(spec.dayBlocks[1].count, 2)
        XCTAssertEqual(spec.dayBlocks[3].first?.itemIndex, 4)
        XCTAssertEqual(spec.visibleHours.start, 8)
        XCTAssertEqual(spec.visibleHours.end, 19)
        XCTAssertEqual(spec.dayLabel(0), "Mon 7")
        XCTAssertEqual(spec.dayIndex(containing: utc("2026-12-08T20:00:00Z")), 1)
        XCTAssertNil(spec.dayIndex(containing: utc("2026-12-20T20:00:00Z")))
        XCTAssertEqual(spec.timeRange(spec.items[3]), "1:00 PM – 3:00 PM")
        XCTAssertTrue(spec.markdownFallback.contains("Standup"))
        XCTAssertTrue(spec.markdownFallback.contains("_Suggested:_ Deep work: rich blocks"))
        XCTAssertTrue(spec.markdownFallback.contains("Tue 8 Dec"))
    }

    func testWeekClipsAcrossMidnightDropsOutOfRangeAndWidensHours() throws {
        let spec = try ChatWeekSpec.parse(#"{"start":"2026-12-07","days":2,"timezone":"America/Los_Angeles","events":[{"title":"Late deploy","start":"2026-12-07T23:00","end":"2026-12-08T01:00"},{"title":"Early","start":"2026-12-08T06:30","end":"2026-12-08T07:00"},{"title":"Backwards","start":"2026-12-08T10:00","end":"2026-12-08T09:00"},{"title":"Next week","start":"2026-12-14T10:00","end":"2026-12-14T11:00"},{"title":"Before","start":"2026-12-06T10:00","end":"2026-12-06T11:00"},{"start":"2026-12-08T10:00","end":"2026-12-08T11:00"}]}"#).get()
        XCTAssertEqual(spec.items.map(\.title), ["Late deploy", "Early"])
        XCTAssertEqual(spec.dayBlocks[0].map(\.startMinute), [1380])
        XCTAssertEqual(spec.dayBlocks[0].map(\.endMinute), [1440])
        XCTAssertEqual(spec.dayBlocks[1].map(\.startMinute), [0, 390])
        XCTAssertEqual(spec.visibleHours.start, 0)
        XCTAssertEqual(spec.visibleHours.end, 24)
        // Unknown zones fall back; a missing start fails.
        let fallback = try ChatWeekSpec.parse(#"{"start":"2026-12-07","timezone":"Nowhere/City"}"#, defaultTimeZone: TimeZone(identifier: "Europe/Lisbon")!).get()
        XCTAssertEqual(fallback.timeZoneID, "Europe/Lisbon")
        XCTAssertEqual(fallback.days, 7)
        XCTAssertEqual(fallback.visibleHours.start, 8)
        XCTAssertEqual(fallback.visibleHours.end, 18)
        XCTAssertTrue(fallback.markdownFallback.contains("Nothing scheduled"))
        XCTAssertEqual(ChatWeekSpec.parse(#"{"days":3}"#).failureMessage, "A week block needs a start date (yyyy-MM-dd).")
        XCTAssertNotNil(ChatWeekSpec.parse(#"{"start":"next monday"}"#).failureMessage)
    }

    func testWeekSetsOverlappingBlocksSideBySide() throws {
        let spec = try ChatWeekSpec.parse(#"{"start":"2026-12-07","days":1,"timezone":"UTC","events":[{"title":"A","start":"2026-12-07T09:00","end":"2026-12-07T10:00"},{"title":"B","start":"2026-12-07T09:30","end":"2026-12-07T10:30"},{"title":"C","start":"2026-12-07T10:00","end":"2026-12-07T11:00"},{"title":"D","start":"2026-12-07T13:00","end":"2026-12-07T14:00"}]}"#).get()
        let byTitle = Dictionary(uniqueKeysWithValues: spec.dayBlocks[0].map { (spec.items[$0.itemIndex].title, $0) })
        XCTAssertEqual(byTitle["A"]?.column, 0)
        XCTAssertEqual(byTitle["B"]?.column, 1)
        XCTAssertEqual(byTitle["C"]?.column, 0, "C starts when A ends, so it reuses A's column")
        XCTAssertEqual(["A", "B", "C"].map { byTitle[$0]?.columnCount }, [2, 2, 2])
        XCTAssertEqual(byTitle["D"]?.column, 0)
        XCTAssertEqual(byTitle["D"]?.columnCount, 1)
    }

    func testWeekPlacesBlocksByWallClockOnDSTChangeDays() throws {
        // 2027-03-14 is 23 hours long in Los Angeles, 2026-11-01 is 25.
        let spring = try ChatWeekSpec.parse(#"{"start":"2027-03-14","days":1,"timezone":"America/Los_Angeles","events":[{"title":"X","start":"2027-03-14T09:00","end":"2027-03-14T10:00"},{"title":"Late","start":"2027-03-14T22:00","end":"2027-03-15T01:00"}]}"#).get()
        XCTAssertEqual(spring.dayBlocks[0].map(\.startMinute), [540, 1320])
        XCTAssertEqual(spring.dayBlocks[0].map(\.endMinute), [600, 1440])
        XCTAssertEqual(spring.visibleHours.end, 24)

        let fall = try ChatWeekSpec.parse(#"{"start":"2026-11-01","days":1,"timezone":"America/Los_Angeles","events":[{"title":"X","start":"2026-11-01T09:00","end":"2026-11-01T10:30"}]}"#).get()
        XCTAssertEqual(fall.dayBlocks[0].first?.startMinute, 540)
        XCTAssertEqual(fall.dayBlocks[0].first?.endMinute, 630)
    }

    func testWeekKeepsAllDayEventsOffTheHourGrid() throws {
        // An all-day event written as midnight to midnight used to stretch these evening hours to
        // 0–24, so the card opened scrolled to midnight.
        let spec = try ChatWeekSpec.parse(#"{"start":"2026-12-07","days":5,"timezone":"America/Los_Angeles","dayStartHour":16,"dayEndHour":22,"events":[{"title":"Birthday","start":"2026-12-11T00:00","end":"2026-12-12T00:00"},{"title":"Offsite","start":"2026-12-09","end":"2026-12-10"},{"title":"Flagged","allDay":true,"start":"2026-12-08T09:00"}],"suggestions":[{"title":"Strength","start":"2026-12-08T17:30","end":"2026-12-08T18:30"},{"title":"Day off","start":"2026-12-07","allDay":true}]}"#).get()
        XCTAssertEqual(spec.items.map(\.title), ["Birthday", "Offsite", "Flagged", "Strength", "Day off"])
        XCTAssertEqual(spec.items.map(\.allDay), [true, true, true, false, true])
        XCTAssertEqual(spec.visibleHours.start, 16)
        XCTAssertEqual(spec.visibleHours.end, 22)
        XCTAssertEqual(spec.dayBlocks.flatMap { $0 }.map(\.itemIndex), [3])

        // A flagged item with a time covers its whole day; with no end, that day alone.
        XCTAssertEqual(spec.items[2].start, utc("2026-12-08T08:00:00Z"))
        XCTAssertEqual(spec.items[2].end, utc("2026-12-09T08:00:00Z"))
        // A bare end date includes that day.
        XCTAssertEqual(spec.items[1].end, utc("2026-12-11T08:00:00Z"))

        let bars = Dictionary(uniqueKeysWithValues: spec.allDayBars.map { (spec.items[$0.itemIndex].title, $0) })
        XCTAssertEqual(bars["Birthday"].map { [$0.firstDay, $0.lastDay] }, [4, 4])
        XCTAssertEqual(bars["Offsite"].map { [$0.firstDay, $0.lastDay] }, [2, 3])
        XCTAssertEqual(bars["Flagged"].map { [$0.firstDay, $0.lastDay] }, [1, 1])
        XCTAssertEqual(bars["Day off"].map { [$0.firstDay, $0.lastDay] }, [0, 0])
        XCTAssertEqual(spec.allDayLaneCount, 1)

        XCTAssertEqual(spec.timeRange(spec.items[0]), "All day")
        XCTAssertEqual(spec.timeRange(spec.items[1]), "All day, Wed 9 – Thu 10")
        XCTAssertTrue(spec.markdownFallback.contains("**Fri 11 Dec**\n- All day · Birthday"))
        XCTAssertTrue(spec.markdownFallback.contains("**Tue 8 Dec**\n- All day · Flagged\n- 5:30 PM – 6:30 PM · _Suggested:_ Strength"))
        XCTAssertTrue(spec.markdownFallback.contains("- All day · _Suggested:_ Day off"))
    }

    func testWeekStacksOverlappingAllDayBarsAndClipsThemToTheRange() throws {
        let spec = try ChatWeekSpec.parse(#"{"start":"2026-12-07","days":4,"timezone":"UTC","events":[{"title":"A","start":"2026-12-07","end":"2026-12-09"},{"title":"B","start":"2026-12-08"},{"title":"C","start":"2026-12-10","end":"2026-12-10T12:00","allDay":true},{"title":"D","start":"2026-12-05","end":"2026-12-07"},{"title":"Gone","start":"2026-12-01","end":"2026-12-03"},{"title":"Backwards","start":"2026-12-09","end":"2026-12-08"}]}"#).get()
        XCTAssertEqual(spec.items.map(\.title), ["A", "B", "C", "D"])
        let bars = Dictionary(uniqueKeysWithValues: spec.allDayBars.map { (spec.items[$0.itemIndex].title, $0) })
        XCTAssertEqual(bars["A"].map { [$0.firstDay, $0.lastDay, $0.lane] }, [0, 2, 0])
        XCTAssertEqual(bars["D"].map { [$0.firstDay, $0.lastDay, $0.lane] }, [0, 0, 1], "D started before the range, so it's clipped to Monday")
        XCTAssertEqual(bars["B"].map { [$0.firstDay, $0.lastDay, $0.lane] }, [1, 1, 1], "Tuesday is free in D's lane")
        XCTAssertEqual(bars["C"].map { [$0.firstDay, $0.lastDay, $0.lane] }, [3, 3, 0], "an end partway through a day rounds up to its midnight")
        XCTAssertEqual(spec.allDayLaneCount, 2)
    }

    // MARK: - workout

    private let workoutExample = #"{"title":"Upper body A","restSeconds":90,"exercises":[{"name":"Bench press","sets":4,"reps":"6-8","weight":"135 lb","restSeconds":120},{"name":"Pull-ups","sets":3,"reps":"AMRAP"},{"name":"Dumbbell row","sets":[{"reps":"10","weight":"50 lb"},{"reps":"10","weight":"55 lb"},{"reps":"8","weight":"60 lb"}],"note":"Pause at the top."}]}"#

    func testWorkoutExpandsSetsAndFallsBackToTheBlocksRest() throws {
        let spec = try ChatWorkoutSpec.parse(workoutExample).get()
        XCTAssertEqual(spec.title, "Upper body A")
        XCTAssertEqual(spec.exercises.map(\.sets.count), [4, 3, 3])
        XCTAssertEqual(spec.totalSets, 10)
        XCTAssertEqual(spec.allSetIDs.count, 10)
        XCTAssertEqual(spec.exercises[0].sets[3], ChatWorkoutSpec.SetRow(reps: "6–8", weight: "135 lb"))
        XCTAssertEqual(spec.exercises[2].sets.map(\.weight), ["50 lb", "55 lb", "60 lb"])
        XCTAssertEqual(spec.rest(forExercise: 0), 120)
        XCTAssertEqual(spec.rest(forExercise: 1), 90)
        XCTAssertEqual(ChatWorkoutSpec.summary(of: spec.exercises[0]), "4 × 6–8 @ 135 lb")
        XCTAssertEqual(ChatWorkoutSpec.summary(of: spec.exercises[1]), "3 × AMRAP")
        XCTAssertEqual(ChatWorkoutSpec.summary(of: spec.exercises[2]), "10 @ 50 lb · 10 @ 55 lb · 8 @ 60 lb")
        XCTAssertEqual(ChatWorkoutSpec.chipLabel(of: spec.exercises[0], set: 1), "6–8")
        XCTAssertEqual(ChatWorkoutSpec.chipLabel(of: spec.exercises[2], set: 2), "8 @ 60 lb")
        XCTAssertTrue(spec.markdownFallback.contains("**Bench press**: 4 × 6–8 @ 135 lb, rest 2:00"))
        XCTAssertTrue(spec.markdownFallback.contains("Pause at the top."))
    }

    func testWorkoutDefaultsAndErrors() throws {
        let spec = try ChatWorkoutSpec.parse(#"{"exercises":[{"name":"Plank","reps":"60 s"},{"sets":3},{"name":"Squat","sets":"5","reps":5}]}"#).get()
        XCTAssertEqual(spec.exercises.map(\.name), ["Plank", "Squat"])
        XCTAssertEqual(spec.exercises.map(\.sets.count), [1, 5])
        XCTAssertEqual(spec.rest(forExercise: 0), ChatWorkoutSpec.defaultRestSeconds)
        XCTAssertEqual(ChatWorkoutSpec.summary(of: spec.exercises[1]), "5 × 5")
        XCTAssertEqual(ChatWorkoutSpec.parse(#"{"title":"x"}"#).failureMessage, "A workout block needs an exercises list.")
        XCTAssertNotNil(ChatWorkoutSpec.parse(#"{"exercises":[{"sets":3}]}"#).failureMessage)
    }

    func testTimersCountDownFromTheirEndDate() {
        let now = Date(timeIntervalSince1970: 1_000)
        let end = now.addingTimeInterval(90)
        XCTAssertEqual(ActClock.remaining(until: end, now: now), 90)
        XCTAssertEqual(ActClock.remaining(until: end, now: now.addingTimeInterval(200)), 0)
        XCTAssertEqual(ActClock.progress(until: end, duration: 90, now: now.addingTimeInterval(45)), 0.5, accuracy: 0.0001)
        XCTAssertEqual(ActClock.format(seconds: 90), "1:30")
        XCTAssertEqual(ActClock.format(seconds: 0.2), "0:01")
        XCTAssertEqual(ActClock.format(seconds: 0), "0:00")
        XCTAssertEqual(ActClock.minutesLabel(65), "1 h 5 min")
    }

    // MARK: - recipe

    private let recipeExample = #"{"title":"Weeknight chickpea curry","servings":4,"prepMinutes":10,"cookMinutes":25,"tags":["vegetarian","one pot"],"ingredients":[{"item":"chickpeas, drained","quantity":2,"unit":"cans"},{"item":"coconut milk","quantity":400,"unit":"ml"},{"item":"onion, diced","quantity":1},{"item":"curry powder","quantity":1.5,"unit":"tbsp"},{"item":"salt","unit":"to taste"}],"steps":[{"text":"Soften the onion in oil.","minutes":5},{"text":"Stir in the curry powder for a minute."},{"text":"Add chickpeas and coconut milk; simmer until thick.","minutes":15}],"nutrition":{"calories":420,"protein":"14 g"}}"#

    func testRecipeParsesAndScalesThePlaybookExample() throws {
        let spec = try ChatRecipeSpec.parse(recipeExample).get()
        XCTAssertEqual(spec.servings, 4)
        XCTAssertEqual(spec.totalMinutes, 35)
        XCTAssertEqual(spec.tags, ["vegetarian", "one pot"])
        XCTAssertEqual(spec.steps.map(\.timerSeconds), [300, nil, 900])
        XCTAssertEqual(spec.nutritionLine, "Calories 420 · Protein 14 g")

        XCTAssertEqual(spec.ingredients.map { spec.line($0) }, [
            "2 cans chickpeas, drained", "400 ml coconut milk", "1 onion, diced", "1½ tbsp curry powder", "salt, to taste",
        ])
        XCTAssertEqual(spec.line(spec.ingredients[3], servings: 8), "3 tbsp curry powder")
        XCTAssertEqual(spec.line(spec.ingredients[1], servings: 2), "200 ml coconut milk")
        XCTAssertEqual(spec.line(spec.ingredients[2], servings: 6), "1½ onion, diced")
        XCTAssertEqual(spec.line(spec.ingredients[4], servings: 8), "salt, to taste")
        XCTAssertTrue(spec.shoppingList(servings: 2).contains("- [ ] 1 cans chickpeas, drained"))

        let fallback = spec.markdownFallback
        XCTAssertTrue(fallback.contains("4 servings · Prep 10 min · Cook 25 min"))
        XCTAssertTrue(fallback.contains("- 1½ tbsp curry powder"))
        XCTAssertTrue(fallback.contains("3. Add chickpeas and coconut milk; simmer until thick. (15 min)"))
        XCTAssertTrue(fallback.contains("**Per serving:** Calories 420"))
    }

    func testRecipeFormatsQuantitiesTheWayCooksWrite() {
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(3), "3")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(1.5), "1½")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.25), "¼")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(1.0 / 3), "⅓")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(2.0 / 3 * 2), "1⅓")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.74), "¾")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(1.99), "2")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.1), "0.1")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.125), "⅛")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(1.375), "1⅜")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.625), "⅝")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.875), "⅞")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.6), "0.6")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.04), "0.04")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.03125), "0.031")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(0.004), "0.004")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(2.4), "2.4")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(12.5), "12.5")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(200), "200")
        XCTAssertEqual(ChatRecipeSpec.formatQuantity(133.333), "133.3")
        XCTAssertEqual(ChatRecipeSpec.parseQuantity("1 1/2"), 1.5)
    }

    func testRecipeErrorsAndLenience() throws {
        XCTAssertEqual(ChatRecipeSpec.parse(#"{"steps":["Cook"]}"#).failureMessage, "A recipe block needs an ingredients list.")
        XCTAssertEqual(ChatRecipeSpec.parse(#"{"ingredients":["Rice"]}"#).failureMessage, "A recipe block needs a steps list.")
        let spec = try ChatRecipeSpec.parse(#"{"ingredients":[{"item":"flour","quantity":"1/2","unit":"cup"},{"item":"pepper","quantity":"a pinch"},{"quantity":2}],"steps":["Mix."]}"#).get()
        XCTAssertEqual(spec.ingredients.count, 2)
        XCTAssertEqual(spec.line(spec.ingredients[0]), "½ cup flour")
        XCTAssertEqual(spec.line(spec.ingredients[1]), "pepper, a pinch")
        XCTAssertEqual(spec.scale(for: 3), 1, "without servings nothing scales")

        let pinch = try ChatRecipeSpec.parse(#"{"servings":4,"tags":["vegetarian","Quick","vegetarian"],"ingredients":[{"item":"cayenne","quantity":0.125,"unit":"tsp"}],"steps":["Mix."]}"#).get()
        XCTAssertEqual(pinch.tags, ["vegetarian", "Quick"], "a repeated tag would give the chips duplicate ids")
        XCTAssertEqual(pinch.line(pinch.ingredients[0]), "⅛ tsp cayenne")
        XCTAssertEqual(pinch.line(pinch.ingredients[0], servings: 1), "0.031 tsp cayenne")
    }

    // MARK: - itinerary

    private let itineraryExample = #"{"title":"Lisbon long weekend","days":[{"date":"2027-03-12","label":"Arrive","items":[{"time":"14:05","title":"Land at LIS","kind":"flight","place":"Lisbon Airport","lat":38.7742,"lon":-9.1342,"confirmation":"QX7K2P"},{"time":"16:00","title":"Check in","kind":"stay","place":"Alfama","lat":38.7114,"lon":-9.1302}]},{"date":"2027-03-13","label":"Belém","items":[{"time":"10:00","title":"Jerónimos Monastery","kind":"sight","lat":38.6979,"lon":-9.2068},{"time":"13:00","title":"Lunch","kind":"food","note":"Somewhere without a queue"}]}]}"#

    func testItineraryParsesThePlaybookExample() throws {
        let spec = try ChatItinerarySpec.parse(itineraryExample).get()
        XCTAssertEqual(spec.days.count, 2)
        XCTAssertEqual(spec.heading(0), "Fri 12 Mar · Arrive")
        XCTAssertEqual(spec.heading(1), "Sat 13 Mar · Belém")
        XCTAssertEqual(spec.days[0].items.map(\.kind), [.flight, .stay])
        XCTAssertEqual(spec.days[0].items[0].confirmation, "QX7K2P")
        XCTAssertEqual(spec.days[0].pinned.count, 2)
        XCTAssertEqual(spec.days[1].pinned.map(\.title), ["Jerónimos Monastery"])
        XCTAssertEqual(ChatItinerarySpec.Kind.food.symbol, "fork.knife")
        XCTAssertTrue(spec.markdownFallback.contains("**Fri 12 Mar · Arrive**"))
        XCTAssertTrue(spec.markdownFallback.contains("`QX7K2P`"))
        XCTAssertTrue(spec.markdownFallback.contains("_Somewhere without a queue_"))
    }

    func testItineraryDropsUntitledItemsAndEmptyDays() throws {
        let spec = try ChatItinerarySpec.parse(#"{"days":[{"label":"Empty","items":[{"time":"9:00"}]},{"items":[{"title":"Walk","kind":"hike","lat":999,"lon":0}]}]}"#).get()
        XCTAssertEqual(spec.days.count, 1)
        XCTAssertEqual(spec.days[0].items[0].kind, .other)
        XCTAssertEqual(spec.days[0].pinned.count, 0, "an out-of-range coordinate isn't pinned")
        XCTAssertEqual(spec.heading(0), "Day 2", "the dropped first day keeps the second its own number")
        XCTAssertEqual(ChatItinerarySpec.parse(#"{"title":"Trip"}"#).failureMessage, "An itinerary block needs a days list.")
        XCTAssertNotNil(ChatItinerarySpec.parse(#"{"days":[{"items":[]}]}"#).failureMessage)
    }
}

private extension Result where Failure == ChatVisualizationError {
    var failureMessage: String? {
        if case .failure(let e) = self { return e.message }
        return nil
    }
}
