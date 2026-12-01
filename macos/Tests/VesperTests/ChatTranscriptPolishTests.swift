import AppKit
import Observation
import os
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("ChatTranscriptPolish")
struct ChatTranscriptPolishTests {
    @Test("inline code uses rounded pill attribute instead of raw selection background color")
    func inlineCodeUsesPillAttributeAndDrawsInsideBulletIndent() throws {
        let theme = ThemeTokens(mode: .dark)
        let doc = MarkdownParser.parse("- Update `ActivitySceneView.swift` and `origin/main`.", chat: true)
        let rendering = MarkdownRenderer.render(doc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat))

        let ns = rendering.text.string as NSString
        let range = ns.range(of: "ActivitySceneView.swift")
        #expect(range.location != NSNotFound)

        // Must carry MarkdownInlineCodeStyle and NOT raw .backgroundColor (which looked like selection blue).
        let style = rendering.text.attribute(.markdownInlineCode, at: range.location, effectiveRange: nil) as? MarkdownInlineCodeStyle
        #expect(style != nil)
        #expect(rendering.text.attribute(.backgroundColor, at: range.location, effectiveRange: nil) == nil)

        // Verify TextKit 2 creates a MarkdownLayoutFragment and computes positive, in-bounds pill rects.
        let view = MarkdownTextView()
        view.show(rendering)
        _ = view.fittingHeight(width: 560)

        var pillRects: [CGRect] = []
        view.textLayoutManager?.enumerateTextLayoutFragments(
            from: view.textLayoutManager!.documentRange.location,
            options: [.ensuresLayout]
        ) { fragment in
            if let md = fragment as? MarkdownLayoutFragment {
                pillRects.append(contentsOf: md.inlineCodePillSpecs(at: .zero).map(\.rect))
            }
            return true
        }
        #expect(pillRects.count == 2)
        for rect in pillRects {
            #expect(rect.width > 20)
            #expect(rect.height > 10)
            #expect(rect.minX >= 0)
            #expect(rect.maxX <= 565)
        }
        // Second pill sits cleanly to the right of the first on this 560pt line.
        #expect(pillRects[1].minX > pillRects[0].maxX)
    }

    @Test("short user messages hug intrinsic width instead of stretching to maxWidth")
    func shortUserMessageHugsWidth() {
        let theme = ThemeTokens(mode: .dark)
        let shortDoc = MarkdownParser.parse("Yes, it's merged so a new PR please.", chat: true)
        let shortRendering = MarkdownRenderer.render(shortDoc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat))

        let view = MarkdownTextView()
        view.show(shortRendering)
        let hugged = view.fittingSize(maxWidth: 640)
        #expect(hugged.width > 120)
        #expect(hugged.width < 380)
        #expect(hugged.height > 14)

        let longDoc = MarkdownParser.parse(
            "This is a deliberately long user message that should wrap across multiple lines and expand close to the 640pt maximum bubble width so multi-line prompts still use the full reading column comfortably.",
            chat: true
        )
        let longRendering = MarkdownRenderer.render(longDoc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat))
        view.show(longRendering)
        let wrapped = view.fittingSize(maxWidth: 640)
        #expect(wrapped.width > 500)
        #expect(wrapped.width <= 640)
        #expect(wrapped.height > hugged.height)
    }

    @Test("width changes on prose and code-block messages reuse rendered text and adjust code-header tab stops in place")
    func proseAndCodeResizeAvoidFullRerender() throws {
        let theme = ThemeTokens(mode: .dark)
        let options = MarkdownRenderOptions(textStyle: .chat, codeBlocks: true)

        // Prose + inline code should render exactly once across an entire split-view resize sweep.
        let proseDoc = MarkdownParser.parse("Here is a reply referencing `MarkdownView.swift` and `ChatScreen.swift`.", chat: true)
        let proseView = MarkdownTextView()
        let proseCoordinator = MarkdownRenderCoordinator()
        proseCoordinator.latest = (proseDoc, theme, options)
        for width: CGFloat in stride(from: 860, through: 500, by: -20) {
            proseCoordinator.render(proseView, width: width)
        }
        #expect(proseCoordinator.fullRenderCount == 1)

        // Code-block message also avoids full rebuilds while keeping the header "Copy" tab stop aligned to width - 12.
        let codeDoc = MarkdownParser.parse("```swift\nlet answer = 42\n```", chat: true)
        let codeView = MarkdownTextView()
        let codeCoordinator = MarkdownRenderCoordinator()
        codeCoordinator.latest = (codeDoc, theme, options)
        for width: CGFloat in stride(from: 860, through: 500, by: -20) {
            codeCoordinator.render(codeView, width: width)
        }
        #expect(codeCoordinator.fullRenderCount == 1)
        let headerStyle = try #require(
            codeView.textStorage?.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        )
        #expect(headerStyle.tabStops.first?.location == 488)

        // Tables genuinely depend on width and still re-render when container width changes.
        let tableDoc = MarkdownParser.parse("| Col A | Col B |\n| --- | --- |\n| one | two |", chat: true)
        let tableView = MarkdownTextView()
        let tableCoordinator = MarkdownRenderCoordinator()
        tableCoordinator.latest = (tableDoc, theme, options)
        tableCoordinator.render(tableView, width: 800)
        tableCoordinator.render(tableView, width: 520)
        #expect(tableCoordinator.fullRenderCount == 2)
    }

    @Test("hugWidth double probes and single-line resizes reuse cached TextKit layout without thrashing")
    func hugWidthAndSingleLineReuseLayoutCache() {
        let theme = ThemeTokens(mode: .dark)
        let shortDoc = MarkdownParser.parse("Sounds great, ship it!", chat: true)
        let rendering = MarkdownRenderer.render(shortDoc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat))

        let view = MarkdownTextView()
        view.show(rendering)
        let atMax = view.fittingSize(maxWidth: 640)
        let atHugged = view.fittingSize(maxWidth: atMax.width)
        let atMid = view.fittingSize(maxWidth: 480)
        let backAtMax = view.fittingSize(maxWidth: 640)
        #expect(atHugged == atMax)
        #expect(atMid == atMax)
        #expect(backAtMax == atMax)
        #expect(view.layoutPassCount == 1)

        // Shrinking narrower than natural width forces a single fresh layout that wraps cleanly.
        let narrowed = view.fittingSize(maxWidth: 90)
        #expect(view.layoutPassCount == 2)
        #expect(narrowed.height > atMax.height)

        // Single-line full-width assistant messages also skip TextKit layout across wider resize widths.
        let replyView = MarkdownTextView()
        replyView.show(rendering)
        let h1 = replyView.fittingHeight(width: 860)
        let h2 = replyView.fittingHeight(width: 720)
        let h3 = replyView.fittingHeight(width: 560)
        #expect(h1 == h2)
        #expect(h2 == h3)
        #expect(replyView.layoutPassCount == 1)
    }

    @Test("inline code pill geometry caches across repeated draws and skips code-fence fragments")
    func inlineCodePillGeometryCachesPerFragmentLayout() throws {
        let theme = ThemeTokens(mode: .dark)
        let doc = MarkdownParser.parse(
            """
            Check `ActivitySceneView.swift` and `MarkdownTextView.swift`.

            ```swift
            let x = 1
            ```
            """,
            chat: true
        )
        let rendering = MarkdownRenderer.render(doc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat, codeBlocks: true))
        let view = MarkdownTextView()
        view.show(rendering)
        _ = view.fittingHeight(width: 600)

        var inlineFragments: [MarkdownLayoutFragment] = []
        var fenceFragments: [MarkdownLayoutFragment] = []
        view.textLayoutManager?.enumerateTextLayoutFragments(
            from: view.textLayoutManager!.documentRange.location,
            options: [.ensuresLayout]
        ) { fragment in
            if let md = fragment as? MarkdownLayoutFragment {
                if md.hasInlineCode {
                    inlineFragments.append(md)
                } else {
                    fenceFragments.append(md)
                }
            }
            return true
        }

        let inlineFrag = try #require(inlineFragments.first)
        let first = inlineFrag.inlineCodePillSpecs(at: .zero)
        let second = inlineFrag.inlineCodePillSpecs(at: .zero)
        let shifted = inlineFrag.inlineCodePillSpecs(at: CGPoint(x: 10, y: 20))
        #expect(first.count == 2)
        #expect(second.count == 2)
        #expect(inlineFrag.inlineCodePillComputationCount == 1)
        #expect(shifted[0].rect.minX == first[0].rect.minX + 10)
        #expect(shifted[0].rect.minY == first[0].rect.minY + 20)

        inlineFrag.invalidateLayout()
        _ = inlineFrag.inlineCodePillSpecs(at: .zero)
        #expect(inlineFrag.inlineCodePillComputationCount == 2)

        #expect(!fenceFragments.isEmpty)
        for fence in fenceFragments {
            #expect(fence.inlineCodePillSpecs(at: .zero).isEmpty)
            #expect(fence.inlineCodePillComputationCount == 0)
        }
    }

    @Test("row hover state changes update ChatHoverRevealSlot without re-evaluating parent row body")
    func hoverRevealIsolatesParentBodyEvaluations() {
        final class Counter {
            var parentBodies = 0
        }
        struct RowProbe: View {
            let hoverState: ChatRowHoverState
            let counter: Counter

            var body: some View {
                counter.parentBodies += 1
                return VStack {
                    Text("Message body")
                    ChatHoverRevealSlot(hoverState: hoverState, alwaysVisible: false) {
                        Text("Actions")
                    }
                }
            }
        }

        let hoverState = ChatRowHoverState()
        let counter = Counter()
        let host = NSHostingView(rootView: RowProbe(hoverState: hoverState, counter: counter))
        host.frame = NSRect(x: 0, y: 0, width: 320, height: 80)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        let initialBodies = counter.parentBodies
        #expect(initialBodies >= 1)

        let observedChange = OSAllocatedUnfairLock(initialState: false)
        withObservationTracking {
            _ = hoverState.isHovered
        } onChange: {
            observedChange.withLock { $0 = true }
        }

        for _ in 0..<5 {
            hoverState.isHovered = true
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
            hoverState.isHovered = false
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        #expect(observedChange.withLock { $0 })
        #expect(counter.parentBodies == initialBodies)
    }

    @Test("split-view animation defers TextKit 2 and table reflows until settle, then reflows once")
    func splitAnimationDefersTextKitAndTableReflowUntilSettle() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 600),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 900, height: 600))
        window.contentView = root

        let theme = ThemeTokens(mode: .dark)
        let options = MarkdownRenderOptions(textStyle: .chat, codeBlocks: true)

        let proseDoc = MarkdownParser.parse(
            "This is a multi-line assistant reply with enough prose to wrap differently when the right-rail inspector slides open and narrows the chat transcript column significantly.",
            chat: true
        )
        let proseView = MarkdownTextView()
        let proseCoordinator = MarkdownRenderCoordinator()
        proseCoordinator.latest = (proseDoc, theme, options)
        root.addSubview(proseView)
        proseCoordinator.render(proseView, width: 820)
        let initialProseHeight = proseView.fittingHeight(width: 820)
        #expect(proseView.layoutPassCount == 1)

        let tableDoc = MarkdownParser.parse("| Column A | Column B |\n| --- | --- |\n| Alpha value | Beta value |", chat: true)
        let tableView = MarkdownTextView()
        let tableCoordinator = MarkdownRenderCoordinator()
        tableCoordinator.latest = (tableDoc, theme, options)
        root.addSubview(tableView)
        tableCoordinator.render(tableView, width: 820)
        _ = tableView.fittingHeight(width: 820)
        #expect(tableCoordinator.fullRenderCount == 1)
        #expect(tableView.layoutPassCount == 1)

        // During a split animation sweep, zero TextKit layouts or table re-renders should run.
        SplitAnimationCoordinator.shared.beginAnimation(for: window)
        for width: CGFloat in stride(from: 800, through: 360, by: -20) {
            proseCoordinator.render(proseView, width: width)
            let h = proseView.fittingHeight(width: width)
            #expect(h == initialProseHeight)

            tableCoordinator.render(tableView, width: width)
            _ = tableView.fittingHeight(width: width)
        }
        #expect(proseView.layoutPassCount == 1)
        #expect(proseView.textContainer?.widthTracksTextView == false)
        #expect(proseView.clipsToBounds == true)
        #expect(tableCoordinator.fullRenderCount == 1)
        #expect(tableView.layoutPassCount == 1)

        // Settling restores container tracking and allows one final crisp reflow at the target width.
        SplitAnimationCoordinator.shared.endAnimation(for: window)
        #expect(proseView.deferredReflowCount == 1)
        #expect(proseView.textContainer?.widthTracksTextView == true)
        #expect(proseView.clipsToBounds == false)
        #expect(tableView.deferredReflowCount == 1)

        let settledProseHeight = proseView.fittingHeight(width: 360)
        #expect(proseView.layoutPassCount == 2)
        #expect(settledProseHeight > initialProseHeight)

        tableCoordinator.render(tableView, width: 360)
        #expect(tableCoordinator.fullRenderCount == 2)
    }

    @Test("composer attachment thumbnail downsamples images and rejects invalid bytes")
    func composerAttachmentThumbnailDownsamples() throws {
        let rep = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: 200,
            pixelsHigh: 100,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        NSColor.systemBlue.setFill()
        NSRect(x: 0, y: 0, width: 200, height: 100).fill()
        NSGraphicsContext.restoreGraphicsState()
        let png = try #require(rep.representation(using: .png, properties: [:]))

        let thumb = try #require(ChatComposerView.makeAttachmentThumbnail(from: png, maxPixelSize: 56))
        #expect(thumb.size.width <= 56)
        #expect(thumb.size.height <= 56)
        #expect(thumb.size.width > thumb.size.height)

        #expect(ChatComposerView.makeAttachmentThumbnail(from: Data("not-an-image".utf8)) == nil)
    }

    @Test("up arrow in empty composer triggers edit-last-user-message only when empty and completion closed")
    func upArrowInEmptyComposerTriggersEditLastMessage() {
        var editTriggers = 0
        var height: CGFloat = 34
        let controller = ChatComposerController()

        func makeCoordinator(isCompletionOpen: Bool) -> (ChatComposerTextView.Coordinator, ComposerNSTextView) {
            let textView = ComposerNSTextView(usingTextLayoutManager: true)
            let representable = ChatComposerTextView(
                controller: controller,
                measuredHeight: Binding(get: { height }, set: { height = $0 }),
                placeholder: "",
                fontSize: 13.5,
                textColor: .primary,
                placeholderColor: .secondary,
                isDisabled: false,
                isCompletionOpen: isCompletionOpen,
                canCycleSendMode: false,
                minHeight: 34,
                maxHeight: 200,
                onTextChange: { _, _ in },
                onSelectionChange: { _, _ in },
                onSubmit: {},
                onCycleSendMode: { _ in },
                onCompletionNavigate: { _ in },
                onCompletionAccept: {},
                onCompletionDismiss: {},
                onAttachFiles: { _ in },
                onEditLastUserMessage: {
                    editTriggers += 1
                    return true
                }
            )
            let coordinator = representable.makeCoordinator()
            coordinator.textView = textView
            return (coordinator, textView)
        }

        let (coord, textView) = makeCoordinator(isCompletionOpen: false)
        textView.string = ""
        let handledWhenEmpty = coord.textView(textView, doCommandBy: #selector(NSResponder.moveUp(_:)))
        #expect(handledWhenEmpty)
        #expect(editTriggers == 1)

        textView.string = "Draft text"
        let handledWithText = coord.textView(textView, doCommandBy: #selector(NSResponder.moveUp(_:)))
        #expect(!handledWithText)
        #expect(editTriggers == 1)

        let (openCoord, openTextView) = makeCoordinator(isCompletionOpen: true)
        openTextView.string = ""
        let handledWithCompletion = openCoord.textView(openTextView, doCommandBy: #selector(NSResponder.moveUp(_:)))
        #expect(handledWithCompletion)
        #expect(editTriggers == 1)
    }

    @Test("streaming fade softly animates only newly appended TextKit 2 ranges without resetting prefix opacity")
    func streamingFadeAnimatesOnlyNewlyAppendedRanges() throws {
        let theme = ThemeTokens(mode: .dark)
        let options = MarkdownRenderOptions(textStyle: .chat)
        let view = MarkdownTextView()
        view.streamingFadeEnabled = true
        view.fadeInitialContent = true

        func renderingForegroundAlpha(at utf16Offset: Int) -> CGFloat? {
            guard let lm = view.textLayoutManager,
                  let cm = lm.textContentManager,
                  let loc = cm.location(cm.documentRange.location, offsetBy: utf16Offset) else {
                return nil
            }
            var result: CGFloat?
            lm.enumerateRenderingAttributes(from: loc, reverse: false) { _, attrs, range in
                if range.contains(loc), let color = attrs[.foregroundColor] as? NSColor {
                    result = color.alphaComponent
                }
                return false
            }
            return result
        }

        func renderingFadeScalar(at utf16Offset: Int) -> CGFloat? {
            guard let lm = view.textLayoutManager,
                  let cm = lm.textContentManager,
                  let loc = cm.location(cm.documentRange.location, offsetBy: utf16Offset) else {
                return nil
            }
            var result: CGFloat?
            lm.enumerateRenderingAttributes(from: loc, reverse: false) { _, attrs, range in
                if range.contains(loc), let scalar = attrs[.markdownStreamingFadeAlpha] as? CGFloat {
                    result = scalar
                }
                return false
            }
            return result
        }

        let r1 = MarkdownRenderer.render(MarkdownParser.parse("Hello `foo`", chat: true), theme: theme, options: options)
        view.show(r1, at: 10.0)
        #expect(view.hasActiveStreamingFade)
        #expect(try #require(renderingForegroundAlpha(at: 0)) < 0.05)
        let codeOffset = (r1.text.string as NSString).range(of: "foo").location
        #expect(codeOffset != NSNotFound)
        #expect(try #require(renderingFadeScalar(at: codeOffset)) < 0.05)

        // Halfway through the 210ms cubic ease-out fade, existing text is ~87.5% opaque.
        view.stepStreamingFade(at: 10.105)
        let midPrefixAlpha = try #require(renderingForegroundAlpha(at: 0))
        #expect(midPrefixAlpha > 0.6 && midPrefixAlpha < 0.96)

        // Appending more text must keep the prefix's in-flight alpha and start only the tail at 0.
        let r2 = MarkdownRenderer.render(MarkdownParser.parse("Hello `foo` and more words", chat: true), theme: theme, options: options)
        view.show(r2, at: 10.105)
        let preservedPrefixAlpha = try #require(renderingForegroundAlpha(at: 0))
        #expect(abs(preservedPrefixAlpha - midPrefixAlpha) < 0.02)
        let tailOffset = (r2.text.string as NSString).range(of: "more").location
        #expect(tailOffset != NSNotFound)
        #expect(try #require(renderingForegroundAlpha(at: tailOffset)) < 0.05)

        // After the fade settles, all rendering attribute overrides are removed cleanly.
        view.stepStreamingFade(at: 10.5)
        #expect(!view.hasActiveStreamingFade)
        #expect(renderingForegroundAlpha(at: 0) == nil)
        #expect(renderingForegroundAlpha(at: tailOffset) == nil)
        #expect(renderingFadeScalar(at: codeOffset) == nil)
    }

    @Test("mid-stream seed skips initial fade and disabling streamingFade immediately restores full opacity")
    func streamingFadeMidStreamSeedAndReduceMotionDisable() throws {
        let theme = ThemeTokens(mode: .dark)
        let options = MarkdownRenderOptions(textStyle: .chat)
        let view = MarkdownTextView()
        view.streamingFadeEnabled = true
        view.fadeInitialContent = false

        let r1 = MarkdownRenderer.render(MarkdownParser.parse("Already visible text", chat: true), theme: theme, options: options)
        view.show(r1, at: 20.0)
        #expect(!view.hasActiveStreamingFade)

        // Subsequent append fades only the newly added tail.
        view.fadeInitialContent = true
        let r2 = MarkdownRenderer.render(MarkdownParser.parse("Already visible text plus new tokens", chat: true), theme: theme, options: options)
        view.show(r2, at: 20.1)
        #expect(view.hasActiveStreamingFade)

        // Disabling streamingFade (e.g. Reduce Motion toggled on) clears all overrides immediately.
        view.streamingFadeEnabled = false
        #expect(!view.hasActiveStreamingFade)
        #expect(!view.hasActiveStreamingFadeDisplayLink)
    }
}
