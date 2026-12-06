import XCTest
@testable import VesperCore

final class ChatRichBlocksPlanningTests: XCTestCase {
    private func error<T>(_ result: Result<T, ChatVisualizationError>) -> String? {
        if case .failure(let e) = result { return e.message }
        return nil
    }

    // MARK: - estimate

    private let estimateExample = """
    {"title":"Rich blocks","items":[{"task":"Spec parsers and tests","agentMinutes":[8,12],"tokens":150000,"risk":"low","reviewMinutes":5},{"task":"SwiftUI cards, light and dark","agentMinutes":[15,25],"tokens":300000,"costUsd":4.5,"risk":"medium","reviewMinutes":15,"note":"visual QA in the app"}],"notes":"Assumes the macOS VM is warm."}
    """

    func testEstimateParsesPlaybookExampleAndTotals() throws {
        let spec = try ChatEstimateSpec.parse(estimateExample).get()
        XCTAssertEqual(spec.title, "Rich blocks")
        XCTAssertEqual(spec.items.count, 2)
        XCTAssertEqual(spec.items[1].note, "visual QA in the app")
        XCTAssertEqual(spec.items[0].risk, .low)
        XCTAssertEqual(spec.notes, "Assumes the macOS VM is warm.")

        let totals = spec.totals
        XCTAssertEqual(totals.agentMinutes, ChatEstimateRange(low: 23, high: 37))
        XCTAssertEqual(totals.reviewMinutes, ChatEstimateRange(20))
        XCTAssertEqual(totals.tokens, 450_000)
        XCTAssertEqual(totals.costUsd, 4.5)
        XCTAssertEqual(totals.risk, .medium)
        XCTAssertEqual(spec.columns, ChatEstimateColumns(agentTime: true, tokens: true, cost: true, risk: true, review: true))

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("| Task | Agent time | Tokens | Cost | Risk | Your review |"))
        // Only the second task gives a cost, so its total is marked as a lower bound.
        XCTAssertEqual(totals.partial, ChatEstimateColumns(agentTime: false, tokens: false, cost: true, risk: false, review: false))
        XCTAssertTrue(md.contains("| **Total** | 23–37 min | 450k | ≥ $4.50 | Medium | 20 min |"))
        XCTAssertTrue(md.contains("Spec parsers and tests"))
        XCTAssertTrue(md.contains("Assumes the macOS VM is warm."))
    }

    func testEstimateMixesNumbersAndRangesAndHidesEmptyColumns() throws {
        let spec = try ChatEstimateSpec.parse("""
        {"items":[{"task":"A","agentMinutes":10,"risk":"HIGH"},{"task":"B","agentMinutes":[20,5]},{"task":"C","agentMinutes":"7"},{"note":"no task"},"junk"]}
        """).get()
        XCTAssertEqual(spec.items.map(\.task), ["A", "B", "C"])
        XCTAssertEqual(spec.items[1].agentMinutes, ChatEstimateRange(low: 5, high: 20))
        XCTAssertEqual(spec.totals.agentMinutes, ChatEstimateRange(low: 22, high: 37))
        XCTAssertEqual(spec.totals.risk, .high)
        XCTAssertNil(spec.totals.tokens)
        XCTAssertNil(spec.totals.reviewMinutes)
        XCTAssertEqual(spec.columns, ChatEstimateColumns(agentTime: true, tokens: false, cost: false, risk: true, review: false))
        XCTAssertTrue(spec.markdownFallback.contains("| Task | Agent time | Risk |"))
        XCTAssertFalse(spec.markdownFallback.contains("Tokens"))
    }

    func testEstimateFormatting() {
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(ChatEstimateRange(low: 8, high: 12)), "8–12 min")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(ChatEstimateRange(5)), "5 min")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(80), "1 h 20 min")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(120), "2 h")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(0.2), "<1 min")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(ChatEstimateRange(low: 60, high: 120)), "1–2 h")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(ChatEstimateRange(low: 90, high: 180)), "1.5–3 h")
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(ChatEstimateRange(low: 45, high: 90)), "45 min–1 h 30 min")

        XCTAssertEqual(ChatEstimateSpec.formatTokens(850), "850")
        XCTAssertEqual(ChatEstimateSpec.formatTokens(1500), "1.5k")
        XCTAssertEqual(ChatEstimateSpec.formatTokens(150_000), "150k")
        XCTAssertEqual(ChatEstimateSpec.formatTokens(1_200_000), "1.2M")
        XCTAssertEqual(ChatEstimateSpec.formatTokens(999_999), "1M")

        XCTAssertEqual(ChatEstimateSpec.formatCost(4.5), "$4.50")
        XCTAssertEqual(ChatEstimateSpec.formatCost(1234), "$1,234.00")
        XCTAssertEqual(ChatEstimateSpec.formatCost(0.001), "<$0.01")
    }

    func testEstimatePartialTotalsAreMarked() throws {
        let spec = try ChatEstimateSpec.parse("""
        {"items":[{"task":"A","agentMinutes":10,"tokens":1000,"reviewMinutes":5},{"task":"B","tokens":500}]}
        """).get()
        let totals = spec.totals
        XCTAssertEqual(totals.partial, ChatEstimateColumns(agentTime: true, tokens: false, cost: false, risk: false, review: true))
        XCTAssertEqual(ChatEstimateTotals.text("10 min", partial: totals.partial.agentTime), "≥ 10 min")
        XCTAssertEqual(ChatEstimateTotals.text("1.5k", partial: totals.partial.tokens), "1.5k")
        XCTAssertNil(ChatEstimateTotals.text(nil, partial: true))
        XCTAssertTrue(spec.markdownFallback.contains("| **Total** | ≥ 10 min | 1.5k | ≥ 5 min |"))
    }

    func testEstimateDropsNonFiniteAndHugeNumbers() throws {
        let spec = try ChatEstimateSpec.parse("""
        {"items":[{"task":"x","tokens":1e30,"costUsd":"inf","agentMinutes":"1e999","reviewMinutes":[60,1e25]},{"task":"y","agentMinutes":["nan",5],"tokens":"-inf"}]}
        """).get()
        XCTAssertNil(spec.items[0].tokens)
        XCTAssertNil(spec.items[0].costUsd)
        XCTAssertNil(spec.items[0].agentMinutes)
        XCTAssertEqual(spec.items[0].reviewMinutes, ChatEstimateRange(60))
        XCTAssertEqual(spec.items[1].agentMinutes, ChatEstimateRange(5))
        XCTAssertNil(spec.items[1].tokens)
        XCTAssertFalse(spec.markdownFallback.isEmpty)

        // Ranges built in code skip the parser; formatting still mustn't trap.
        XCTAssertEqual(ChatEstimateSpec.formatMinutes(.nan), "0 min")
        XCTAssertFalse(ChatEstimateSpec.formatMinutes(ChatEstimateRange(low: 60, high: .infinity)).isEmpty)
        XCTAssertFalse(ChatEstimateSpec.formatTokens(1e30).isEmpty)
        XCTAssertFalse(ChatEstimateSpec.formatTokens(.infinity).isEmpty)
    }

    func testEstimateErrors() {
        XCTAssertEqual(error(ChatEstimateSpec.parse("{}")), "An estimate block needs an items list.")
        XCTAssertEqual(error(ChatEstimateSpec.parse(#"{"items":[{"note":"x"}]}"#)), "Each estimate item needs a task.")
    }

    // MARK: - decision

    private let decisionExample = """
    {"title":"Rich blocks share one transcript segment","question":"How should 23 new block kinds reach the transcript?","options":[{"name":"One .richBlock segment","chosen":true,"pros":["Each platform's switch changes once","New kinds touch three files"],"cons":["One more level of dispatch"]},{"name":"A segment per kind","pros":["Mirrors the older blocks"],"cons":["23 new cases in every exhaustive switch, iOS included"]}],"rationale":"Keeps iOS compiling with a single fallback while the Mac gets native cards.","confidence":80,"reviewInDays":30,"killCriteria":"A kind needs segment-level behavior the shared case can't express."}
    """

    private let savedOn = Date(timeIntervalSince1970: 1_796_083_200) // 2026-12-01T00:00:00Z
    private let utc = TimeZone(identifier: "UTC")!

    func testDecisionParsesPlaybookExample() throws {
        let spec = try ChatDecisionSpec.parse(decisionExample).get()
        XCTAssertEqual(spec.options.count, 2)
        XCTAssertEqual(spec.chosenIndex, 0)
        XCTAssertEqual(spec.options[0].pros.count, 2)
        XCTAssertEqual(spec.options[1].cons, ["23 new cases in every exhaustive switch, iOS included"])
        XCTAssertEqual(spec.confidence, 80)
        XCTAssertEqual(spec.reviewInDays, 30)
        XCTAssertEqual(spec.reviewLabel, "Review in 30 days")
        XCTAssertEqual(spec.knowledgePath, "Decisions/Rich blocks share one transcript segment")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("**One .richBlock segment** — chosen"))
        XCTAssertTrue(md.contains("  - + Mirrors the older blocks"))
        XCTAssertTrue(md.contains("  - − One more level of dispatch"))
        XCTAssertTrue(md.contains("**Confidence:** 80%"))
        XCTAssertTrue(md.contains("**Kill criteria:** A kind needs"))
    }

    func testDecisionKnowledgePage() throws {
        let spec = try ChatDecisionSpec.parse(decisionExample).get()
        let page = spec.knowledgePageMarkdown(savedOn: savedOn, timeZone: utc)
        XCTAssertTrue(page.hasPrefix("- **Status:** Decided\n- **Date:** 2026-12-01\n- **Confidence:** 80%\n- **Review by:** 2026-12-31\n\n```decision\n"))
        let doc = KnowledgeEditorDocument(markdown: page)
        XCTAssertEqual(doc.richBlockSegmentIndices.count, 1)
        if case .richBlock(.decision(let roundTripped))? = doc.richBlockSegmentIndices.first.flatMap({ doc.richBlock(at: $0)?.payload }) {
            XCTAssertEqual(roundTripped.title, "Rich blocks share one transcript segment")
            XCTAssertEqual(roundTripped.chosenOption?.name, "One .richBlock segment")
        } else {
            XCTFail("saved decision page must parse back into a richBlock segment in KnowledgeEditorDocument")
        }

        // Programmatically constructed specs without rawSource fall back to ADR prose.
        let proseOnly = ChatDecisionSpec(
            title: spec.title,
            question: spec.question,
            options: spec.options,
            rationale: spec.rationale,
            confidence: spec.confidence,
            reviewInDays: spec.reviewInDays,
            killCriteria: spec.killCriteria
        ).knowledgePageMarkdown(savedOn: savedOn, timeZone: utc)
        XCTAssertTrue(proseOnly.contains("## Question\n\nHow should 23 new block kinds reach the transcript?"))
        XCTAssertTrue(proseOnly.contains("### One .richBlock segment (chosen)"))
        XCTAssertTrue(proseOnly.contains("## Decision\n\nWe chose **One .richBlock segment**."))

        let input = spec.knowledgePageInput(savedOn: savedOn, timeZone: utc)
        XCTAssertEqual(input.title, "Rich blocks share one transcript segment")
        XCTAssertEqual(input.path, "Decisions/Rich blocks share one transcript segment")
        XCTAssertEqual(input.properties?["type"], .string("decision"))
        XCTAssertEqual(input.properties?["confidence"], .int(80))
        XCTAssertEqual(input.properties?["review_date"], .string("2026-12-31"))
        XCTAssertEqual(input.properties?["chosen"], .string("One .richBlock segment"))
    }

    func testDecisionLedgerRequest() throws {
        let spec = try ChatDecisionSpec.parse(decisionExample).get()
        let request = try XCTUnwrap(spec.ledgerRequest)
        XCTAssertEqual(request.title, "Rich blocks share one transcript segment")
        XCTAssertEqual(request.chosenOption, "One .richBlock segment")
        XCTAssertEqual(request.decisionSummary, "Keeps iOS compiling with a single fallback while the Mac gets native cards.")
        XCTAssertEqual(request.confidencePct, 80)
        XCTAssertEqual(request.reviewIntervalDays, 30)
        XCTAssertEqual(request.alternatives?.map(\.option), ["A segment per kind"])
        XCTAssertEqual(request.killCriteria, spec.killCriteria)
    }

    func testDecisionChosenSelectionAndPaths() throws {
        let undecided = try ChatDecisionSpec.parse(#"{"question":"Which?","options":[{"name":"A"},{"name":"B"},{"nope":1}]}"#).get()
        XCTAssertEqual(undecided.options.count, 2)
        XCTAssertNil(undecided.chosenIndex)
        XCTAssertNil(undecided.ledgerRequest)
        XCTAssertEqual(undecided.recordTitle, "Which?")
        XCTAssertTrue(undecided.markdownFallback.contains("**Decision:** Undecided"))
        XCTAssertTrue(undecided.knowledgePageMarkdown(savedOn: savedOn, timeZone: utc).contains("- **Status:** Undecided"))
        XCTAssertTrue(undecided.knowledgePageMarkdown(savedOn: savedOn, timeZone: utc).contains("```decision"))

        let several = try ChatDecisionSpec.parse(#"{"title":"A/B","options":[{"name":"A"},{"name":"B","chosen":true},{"name":"C","chosen":true}],"confidence":100,"path":"Team/ADRs/"}"#).get()
        XCTAssertEqual(several.chosenIndex, 1)
        XCTAssertEqual(several.confidence, 99)
        XCTAssertEqual(several.ledgerRequest?.confidencePct, 99)
        XCTAssertEqual(several.ledgerRequest?.reviewIntervalDays, 90)
        XCTAssertEqual(several.knowledgePath, "Team/ADRs/A B")

        let explicit = try ChatDecisionSpec.parse(#"{"title":"T","options":[{"name":"A"},{"name":"B"}],"path":"/Notes/Mine"}"#).get()
        XCTAssertEqual(explicit.knowledgePath, "Notes/Mine")
    }

    func testDecisionPathIsSafeForTheServer() throws {
        func path(_ title: String) throws -> String {
            let json = #"{"title":""# + title + #"","options":[{"name":"A"},{"name":"B"}]}"#
            return try ChatDecisionSpec.parse(json).get().knowledgePath
        }
        XCTAssertEqual(try path("Adopt C# for the bridge"), "Decisions/Adopt C for the bridge")
        XCTAssertEqual(try path("Use [[links]] in ADRs"), "Decisions/Use links in ADRs")
        XCTAssertEqual(try path(#"a|b^c\\d"#), "Decisions/a b c d")

        let untitled = try ChatDecisionSpec.parse(#"{"options":[{"name":"A"},{"name":"B"}]}"#).get()
        XCTAssertEqual(untitled.knowledgePath, "Decisions/Decision")
        let input = untitled.knowledgePageInput(path: "Decisions/Decision 2", savedOn: savedOn, timeZone: utc)
        XCTAssertEqual(input.path, "Decisions/Decision 2")
    }

    func testDecisionReviewIntervalAndConfidenceMatchTheLedger() throws {
        let defaulted = try ChatDecisionSpec.parse(#"{"title":"T","options":[{"name":"A","chosen":true},{"name":"B"}],"confidence":0}"#).get()
        XCTAssertEqual(defaulted.confidence, 1)
        XCTAssertEqual(defaulted.reviewDays, 90)
        XCTAssertEqual(defaulted.reviewLabel, "Review in 90 days")
        XCTAssertEqual(defaulted.ledgerRequest?.reviewIntervalDays, 90)
        XCTAssertTrue(defaulted.knowledgePageMarkdown(savedOn: savedOn, timeZone: utc).contains("- **Review by:** 2027-03-01"))
        XCTAssertEqual(defaulted.knowledgeProperties(savedOn: savedOn, timeZone: utc)["review_date"], .string("2027-03-01"))

        let long = try ChatDecisionSpec.parse(#"{"title":"T","options":[{"name":"A","chosen":true},{"name":"B"}],"reviewInDays":5000}"#).get()
        XCTAssertEqual(long.reviewDays, 3650)
        XCTAssertEqual(long.ledgerRequest?.reviewIntervalDays, 3650)
        XCTAssertEqual(long.reviewLabel, "Review in 3650 days")
        XCTAssertEqual(long.knowledgeProperties(savedOn: savedOn, timeZone: utc)["review_date"], .string("2036-11-28"))
    }

    func testDecisionErrors() {
        XCTAssertEqual(error(ChatDecisionSpec.parse(#"{"question":"q"}"#)), "A decision block needs an options list.")
        XCTAssertEqual(error(ChatDecisionSpec.parse(#"{"options":[{"name":"Only"}]}"#)), "A decision block needs at least two named options.")
    }

    // MARK: - positions

    func testPositionsParsesPlaybookExample() throws {
        let spec = try ChatPositionsSpec.parse("""
        {"title":"Persist block state on the server?","question":"Should interactive cards save their state per message?","positions":[{"who":"Judy","stance":"against","summary":"Not yet: it needs a migration and an API, and in-memory state covers a session.","confidence":70},{"who":"Tech Lead","stance":"for","summary":"Workout ticks lost on restart will annoy people.","confidence":60},{"who":"Iris","stance":"mixed","summary":"Persist only workout and initiative.","confidence":50}],"verdict":"Ship in-memory first; persist workout and initiative next."}
        """).get()
        XCTAssertEqual(spec.positions.count, 3)
        XCTAssertEqual(spec.positions[0].stance, ChatStance(label: "against", side: .against))
        XCTAssertEqual(spec.positions[1].initials, "TL")
        XCTAssertEqual(spec.positions[2].confidence, 50)
        XCTAssertEqual(spec.tallyText, "for 1 · against 1 · mixed 1")
        XCTAssertEqual(spec.verdict, "Ship in-memory first; persist workout and initiative next.")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("- **Judy** — against (70%): Not yet"))
        XCTAssertTrue(md.contains("**Verdict:** Ship in-memory first"))
    }

    func testStanceNormalization() {
        XCTAssertEqual(ChatStance.normalize("Support").side, .forSide)
        XCTAssertEqual(ChatStance.normalize("yes").label, "for")
        XCTAssertEqual(ChatStance.normalize(" Oppose ").side, .against)
        XCTAssertEqual(ChatStance.normalize("no").label, "against")
        XCTAssertEqual(ChatStance.normalize("MIXED").side, .mixed)
        XCTAssertEqual(ChatStance.normalize("neutral").side, .neutral)
        XCTAssertEqual(ChatStance.normalize("for, with a budget cap"), ChatStance(label: "for, with a budget cap", side: .other))
    }

    func testPositionsTallyGroupsOtherPhrasesLast() throws {
        let spec = try ChatPositionsSpec.parse(#"{"positions":[{"who":"A","stance":"later"},{"who":"B","stance":"no"},{"who":"C","stance":"yes"},{"who":"D","stance":"Later"},{"who":"E"}]}"#).get()
        XCTAssertEqual(spec.positions.count, 4)
        XCTAssertEqual(spec.tallyText, "for 1 · against 1 · later 2")
    }

    func testPositionsErrors() {
        XCTAssertEqual(error(ChatPositionsSpec.parse("{}")), "A positions block needs a positions list.")
        XCTAssertEqual(error(ChatPositionsSpec.parse(#"{"positions":[{"who":"A"}]}"#)), "Each position needs who and stance.")
    }

    // MARK: - palette

    func testPaletteParsesPlaybookExample() throws {
        let spec = try ChatPaletteSpec.parse("""
        {"title":"Accent set","colors":[{"name":"Accent","hex":"#6B4EFF","dark":"#8F7BFF","role":"accent"},{"name":"Ink","hex":"#1D1D1F","dark":"#F5F5F7","role":"text"},{"name":"Paper","hex":"#FFFFFF","dark":"#1C1C1E","role":"background"},{"name":"Warning","hex":"#9A6700"}],"pairs":[["Ink","Paper"],["Accent","Paper"],["Warning","Paper"]]}
        """).get()
        XCTAssertEqual(spec.colors.count, 4)
        XCTAssertEqual(spec.colors[0].dark?.hex, "#8F7BFF")
        XCTAssertNil(spec.colors[3].dark)
        XCTAssertEqual(spec.colors[3].rgb(.dark), spec.colors[3].light)
        XCTAssertEqual(spec.pairs, [
            ChatPalettePair(foreground: 1, background: 2),
            ChatPalettePair(foreground: 0, background: 2),
            ChatPalettePair(foreground: 3, background: 2),
        ])
        let inkOnPaper = spec.contrast(spec.pairs[0], mode: .light)
        XCTAssertGreaterThan(inkOnPaper, 16)
        XCTAssertEqual(ChatContrastLevel(ratio: inkOnPaper), .aaa)
        // Dark mode swaps to the dark hexes: #F5F5F7 on #1C1C1E is still AAA.
        XCTAssertEqual(ChatContrastLevel(ratio: spec.contrast(spec.pairs[0], mode: .dark)), .aaa)

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("| Ink | text | `#1D1D1F` |"))
        XCTAssertTrue(md.contains("- Ink on Paper: 16"))
        XCTAssertTrue(md.contains("Dark hex"))
    }

    func testContrastRatiosAndLevels() throws {
        let grey = try XCTUnwrap(ChatPaletteRGB(hex: "#767676"))
        XCTAssertEqual(grey.contrast(with: .white), 4.54, accuracy: 0.01)
        XCTAssertEqual(ChatPaletteRGB.black.contrast(with: .white), 21, accuracy: 0.0001)
        XCTAssertEqual(ChatPaletteRGB.white.contrast(with: .white), 1, accuracy: 0.0001)
        XCTAssertEqual(ChatPaletteRGB.white.relativeLuminance, 1, accuracy: 0.0001)

        XCTAssertEqual(ChatContrastLevel(ratio: 7), .aaa)
        XCTAssertEqual(ChatContrastLevel(ratio: 4.54), .aa)
        XCTAssertEqual(ChatContrastLevel(ratio: 4.49), .aaLarge)
        XCTAssertEqual(ChatContrastLevel(ratio: 3), .aaLarge)
        XCTAssertEqual(ChatContrastLevel(ratio: 2.9), .fail)
        XCTAssertEqual(ChatContrastLevel.formatRatio(21), "21")
        XCTAssertEqual(ChatContrastLevel.formatRatio(4.54), "4.5")
        XCTAssertEqual(ChatContrastLevel.formatRatio(4.49), "4.4")
    }

    func testHexNormalization() {
        XCTAssertEqual(ChatPaletteRGB(hex: "#fff")?.hex, "#FFFFFF")
        XCTAssertEqual(ChatPaletteRGB(hex: "a1b")?.hex, "#AA11BB")
        XCTAssertEqual(ChatPaletteRGB(hex: " 6b4eff ")?.hex, "#6B4EFF")
        XCTAssertNil(ChatPaletteRGB(hex: "#12345"))
        XCTAssertNil(ChatPaletteRGB(hex: "#GGGGGG"))
        XCTAssertNil(ChatPaletteRGB(hex: "red"))
    }

    func testPaletteDropsInvalidColorsAndUnknownPairs() throws {
        let spec = try ChatPaletteSpec.parse(##"{"colors":[{"name":"Bad","hex":"#12"},{"name":"Fg","hex":"000"},"#fff",{"name":"Odd","hex":"#123456","dark":"nope"}],"pairs":[["Fg","Missing"],["fg","#FFFFFF"],{"fg":"Odd","bg":"Fg"},["Fg"]]}"##).get()
        XCTAssertEqual(spec.colors.map(\.displayName), ["Fg", "#FFFFFF", "Odd"])
        XCTAssertNil(spec.colors[2].dark)
        XCTAssertEqual(spec.pairs, [ChatPalettePair(foreground: 0, background: 1), ChatPalettePair(foreground: 2, background: 0)])
    }

    func testPaletteErrors() {
        XCTAssertEqual(error(ChatPaletteSpec.parse("{}")), "A palette block needs a colors list.")
        XCTAssertEqual(error(ChatPaletteSpec.parse(#"{"colors":[{"hex":"zz"}]}"#)), "None of the palette's colors has a valid hex (#RGB or #RRGGBB).")
    }

    // MARK: - gauge

    func testGaugeParsesPlaybookExample() throws {
        let spec = try ChatGaugeSpec.parse("""
        {"title":"Goals","items":[{"label":"Emergency fund","value":18500,"target":24000,"format":"currency","unit":"USD"},{"label":"Body fat","value":18.5,"target":15,"start":22,"lowerIsBetter":true,"unit":"%"},{"label":"Chapters drafted","value":2,"target":24}]}
        """).get()
        XCTAssertEqual(spec.items.count, 3)

        let fund = spec.items[0]
        XCTAssertEqual(fund.format, .currency)
        XCTAssertEqual(fund.fraction, 18500.0 / 24000.0, accuracy: 1e-9)
        XCTAssertFalse(fund.met)
        XCTAssertEqual(fund.progressText, "$18,500 / $24,000")
        XCTAssertEqual(fund.percentText, "77% complete")

        let fat = spec.items[1]
        XCTAssertTrue(fat.lowerIsBetter)
        XCTAssertEqual(fat.fraction, 0.5, accuracy: 1e-9)
        XCTAssertEqual(fat.progressText, "18.5% → 15%")

        let chapters = spec.items[2]
        XCTAssertEqual(chapters.progressText, "2 / 24")
        XCTAssertEqual(chapters.fraction, 2.0 / 24.0, accuracy: 1e-9)

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("**Emergency fund**: $18,500 / $24,000 (77% complete)"))
        XCTAssertTrue(md.contains("**Body fat**: 18.5% → 15%"))
    }

    func testGaugeFractionsClampingAndMet() {
        // Higher is better, with and without a start.
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 30, target: 24).fraction, 1)
        XCTAssertTrue(ChatGaugeItem(label: "x", value: 24, target: 24).met)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 15, target: 20, start: 10).fraction, 0.5, accuracy: 1e-9)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 5, target: 20, start: 10).fraction, 0)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: -5, target: 20).fraction, 0)

        // Lower is better: from the start down; without one, target ÷ value.
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 25, target: 15, start: 22, lowerIsBetter: true).fraction, 0)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 12, target: 15, start: 22, lowerIsBetter: true).fraction, 1)
        XCTAssertTrue(ChatGaugeItem(label: "x", value: 12, target: 15, start: 22, lowerIsBetter: true).met)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 20, target: 15, lowerIsBetter: true).fraction, 0.75, accuracy: 1e-9)
        XCTAssertFalse(ChatGaugeItem(label: "x", value: 20, target: 15, lowerIsBetter: true).met)
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 10, target: 15, lowerIsBetter: true).fraction, 1)
    }

    func testGaugeInfersLowerIsBetterAndFormats() throws {
        let spec = try ChatGaugeSpec.parse(#"{"items":[{"label":"Weight","value":"80","target":75,"start":90,"unit":"kg"},{"label":"Rate","value":12.5,"target":20,"format":"percent"},{"label":"Budget","value":1200.5,"target":5000,"format":"currency","unit":"eur"},{"label":"broken"}]}"#).get()
        XCTAssertEqual(spec.items.count, 3)
        XCTAssertTrue(spec.items[0].lowerIsBetter)
        XCTAssertEqual(spec.items[0].progressText, "80 kg → 75 kg")
        XCTAssertEqual(spec.items[1].progressText, "12.5% / 20%")
        XCTAssertEqual(spec.items[2].currencyCode, "EUR")
        XCTAssertEqual(spec.items[2].formatted(1200.5), "€1,200.50")
        XCTAssertEqual(ChatGaugeItem(label: "x", value: 12_345, target: 20_000).formatted(12_345), "12,345")
    }

    func testGaugeErrors() {
        XCTAssertEqual(error(ChatGaugeSpec.parse("{}")), "A gauge block needs an items list.")
        XCTAssertEqual(error(ChatGaugeSpec.parse(#"{"items":[{"label":"x","value":1}]}"#)), "Each gauge item needs a label, a value and a target.")
    }

    // MARK: - annotate

    func testAnnotateParsesPlaybookExample() throws {
        let spec = try ChatAnnotateSpec.parse("""
        {"title":"Sidebar review","image":"<library-or-attachment-id>","marks":[{"x":0.12,"y":0.31,"note":"This row is 2 pt taller than the others."},{"x":0.42,"y":0.06,"w":0.3,"h":0.07,"note":"The title wraps below 1280 pt wide."},{"x":0.88,"y":0.9,"label":"!","note":"The badge loses contrast in dark mode."}]}
        """).get()
        XCTAssertEqual(spec.image, "<library-or-attachment-id>")
        XCTAssertNil(spec.imageRef)
        XCTAssertEqual(spec.marks.count, 3)
        XCTAssertFalse(spec.marks[0].isBox)
        XCTAssertTrue(spec.marks[1].isBox)
        XCTAssertEqual(spec.marks[1].w ?? 0, 0.3, accuracy: 1e-9)
        XCTAssertEqual(spec.marks[0].tag(at: 0), "1")
        XCTAssertEqual(spec.marks[2].tag(at: 2), "!")

        let md = spec.markdownFallback
        XCTAssertTrue(md.contains("1. This row is 2 pt taller than the others. _(at 12%, 31%)_"))
        XCTAssertTrue(md.contains("3. **!** The badge loses contrast"))
    }

    func testAnnotateClampsAndResolvesImages() throws {
        let id = "3F2504E0-4F89-11D3-9A0C-0305E82C3301"
        let spec = try ChatAnnotateSpec.parse("""
        {"image":"\(id)","marks":[{"x":1.4,"y":-0.2,"note":"off the edge"},{"x":0.9,"y":0.95,"w":0.3,"h":0.2,"note":"box past the edge"},{"x":0.5,"y":0.5,"w":0.2,"note":"half a box is a pin"},{"x":0.1,"y":0.1}]}
        """).get()
        XCTAssertEqual(spec.imageRef?.primaryPath, "/api/v1/library/\(id.lowercased())/content")
        XCTAssertEqual(spec.marks.count, 3)
        XCTAssertEqual(spec.marks[0].x, 1)
        XCTAssertEqual(spec.marks[0].y, 0)
        XCTAssertEqual(spec.marks[1].w ?? 0, 0.1, accuracy: 1e-9)
        XCTAssertEqual(spec.marks[1].h ?? 0, 0.05, accuracy: 1e-9)
        XCTAssertFalse(spec.marks[2].isBox)
    }

    func testAnnotateErrors() {
        XCTAssertEqual(error(ChatAnnotateSpec.parse(#"{"marks":[{"x":0,"y":0,"note":"n"}]}"#)), "An annotate block needs an image (a Library item or attachment id).")
        XCTAssertEqual(error(ChatAnnotateSpec.parse(#"{"image":"x"}"#)), "An annotate block needs a marks list.")
        XCTAssertEqual(error(ChatAnnotateSpec.parse(#"{"image":"x","marks":[{"x":0.1,"y":0.1}]}"#)), "Each mark needs x, y and a note.")
    }

    // MARK: - Dispatch

    func testEveryPlanningKindDispatches() {
        let sources: [ChatRichBlockKind: String] = [
            .estimate: estimateExample,
            .decision: decisionExample,
            .positions: #"{"positions":[{"who":"A","stance":"for"}]}"#,
            .palette: ##"{"colors":[{"hex":"#000"}]}"##,
            .gauge: #"{"items":[{"label":"a","value":1,"target":2}]}"#,
            .annotate: #"{"image":"x","marks":[{"x":0,"y":0,"note":"n"}]}"#,
        ]
        for (kind, source) in sources {
            let block = try? ChatRichBlock.parse(kind: kind, source: source).get()
            XCTAssertEqual(block?.kind, kind)
            XCTAssertFalse(block?.markdownFallback.isEmpty ?? true, "\(kind) fallback is empty")
        }
    }
}
