import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("SettingsPersonasLayout", .serialized)
struct SettingsPersonasLayoutTests {
    private func makeFixture() -> (app: AppModel, navigation: SettingsNavigation, dir: URL) {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-settings-personas-layout-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)

        let app = AppModel(dataDirectory: dir, stack: nil, devConnection: nil)
        let iris = API.Persona(
            capabilities: API.PersonaCapabilities(code: true, images: true, personas: true, svg: true, workflows: true),
            chatCount: 86,
            color: "#8b5cf6",
            createdAt: "2026-11-01T00:00:00Z",
            customInstructions: """
            You are Iris — a curious, well-read generalist built for fast, high-signal web searches and everyday questions. Think of yourself as a sharp friend with ten tabs open who comes back with the actual answer, not SEO fluff.

            How you work:
            - Lead with the direct answer first; skip throat-clearing, filler, and recap padding.
            - Use web search and primary sources aggressively for current facts, specs, prices, dates, reviews, and comparisons.
            """,
            id: "persona-iris",
            inChatList: true,
            isDefault: true,
            name: "Iris",
            repos: ["https://github.com/liamphmurphy/vesper.git"],
            revision: 3,
            suggestFollowups: true,
            tone: .friendly,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: .off, name: "", style: "")
        )
        let elminster = API.Persona(
            capabilities: API.PersonaCapabilities(code: false, images: false),
            chatCount: 9,
            color: "#34d399",
            createdAt: "2026-11-01T00:00:00Z",
            customInstructions: "Sage advisor.",
            id: "persona-elminster",
            inChatList: true,
            isDefault: false,
            name: "Elminster",
            repos: [],
            revision: 1,
            suggestFollowups: true,
            tone: .neutral,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: .off, name: "", style: "")
        )
        let judy = API.Persona(
            capabilities: API.PersonaCapabilities(code: true, images: false),
            chatCount: 551,
            color: "#7c72f6",
            createdAt: "2026-11-01T00:00:00Z",
            customInstructions: "Engineering specialist.",
            id: "persona-judy",
            inChatList: true,
            isDefault: false,
            name: "Judy",
            repos: [],
            revision: 1,
            suggestFollowups: true,
            tone: .playful,
            updatedAt: "2026-11-01T00:00:00Z",
            voice: API.PersonaVoice(mode: .popout, name: "Alloy", style: "warm")
        )

        let store = app.system.store
        store.setData(
            API.PersonaList(defaultPersonaId: iris.id, personas: [iris, elminster, judy]),
            for: API.listPersonas()
        )
        store.setData(
            API.PersonaVoiceList(
                available: true,
                defaultVoice: "Alloy",
                voices: [API.PersonaVoiceList.VoicesItem(name: "Alloy", tone: "Warm and balanced")]
            ),
            for: API.listPersonaVoices()
        )
        store.setData([], for: API.listChatModels())
        store.setData(API.ConnectorList(connectors: [], presets: []), for: API.listConnectors())

        let nav = SettingsNavigation()
        nav.selection = .personas
        nav.personaId = iris.id
        return (app, nav, dir)
    }

    private func allSplitViews(in root: NSView) -> [NSSplitView] {
        var result: [NSSplitView] = []
        func walk(_ view: NSView) {
            if let sv = view as? NSSplitView {
                result.append(sv)
            }
            for child in view.subviews {
                walk(child)
            }
        }
        walk(root)
        return result
    }

    private func allScrollViews(in root: NSView) -> [NSScrollView] {
        var result: [NSScrollView] = []
        func walk(_ view: NSView) {
            if let sv = view as? NSScrollView {
                result.append(sv)
            }
            for child in view.subviews {
                walk(child)
            }
        }
        walk(root)
        return result
    }

    private func allControls(in root: NSView) -> [NSRect] {
        var result: [NSRect] = []
        func walk(_ view: NSView) {
            if let control = view as? NSControl,
               !(control is NSScroller),
               !control.isHidden,
               control.bounds.width > 0,
               control.bounds.height > 0 {
                result.append(control.convert(control.bounds, to: root))
            }
            for child in view.subviews {
                walk(child)
            }
        }
        walk(root)
        return result
    }

    private struct LayoutMeasurement {
        let windowWidth: CGFloat
        let hostFrame: NSRect
        let splitFrames: [NSRect]
        let paneFrames: [NSRect]
        let scrollDocumentWidths: [(frame: NSRect, docWidth: CGFloat)]
        let controlFrames: [NSRect]
    }

    private func measureSettingsWindow(
        size: NSSize,
        startOnYou: Bool = false
    ) -> LayoutMeasurement {
        let fixture = makeFixture()
        defer { try? FileManager.default.removeItem(at: fixture.dir) }

        if startOnYou {
            fixture.navigation.selection = .you
        }

        let host = NSHostingController(
            rootView: SettingsView(aux: fixture.app.aux, navigation: fixture.navigation)
                .vesperTrackHostVisibility()
                .environment(\.colorScheme, .dark)
        )
        host.sizingOptions = []
        host.preferredContentSize = size
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentViewController = host
        window.setContentSize(size)
        window.minSize = NSSize(width: 780, height: 520)
        window.isReleasedWhenClosed = false
        window.toolbarStyle = .unified
        window.appearance = NSAppearance(named: .darkAqua)
        window.orderFrontRegardless()

        host.view.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        if startOnYou {
            fixture.navigation.selection = .personas
            host.view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        }

        host.view.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        let contentView = window.contentView!
        let windowWidth = contentView.bounds.width
        let hostFrame = host.view.frame

        let splits = allSplitViews(in: contentView)
        let splitFrames = splits.map { $0.convert($0.bounds, to: contentView) }
        let paneFrames = splits.flatMap { sv in
            sv.arrangedSubviews.map { $0.convert($0.bounds, to: contentView) }
        }
        let scrollDocumentWidths = allScrollViews(in: contentView).compactMap { sv -> (NSRect, CGFloat)? in
            guard let doc = sv.documentView else { return nil }
            let frame = sv.convert(sv.bounds, to: contentView)
            return (frame, doc.bounds.width)
        }
        let controlFrames = allControls(in: contentView)

        window.close()
        return LayoutMeasurement(
            windowWidth: windowWidth,
            hostFrame: hostFrame,
            splitFrames: splitFrames,
            paneFrames: paneFrames,
            scrollDocumentWidths: scrollDocumentWidths,
            controlFrames: controlFrames
        )
    }

    private func measurePersonasPaneStandalone(
        tab: PersonaDetailTab,
        size: NSSize
    ) -> (width: CGFloat, splitFrames: [NSRect], paneFrames: [NSRect], scrollDocumentWidths: [(frame: NSRect, docWidth: CGFloat)], controlFrames: [NSRect]) {
        let fixture = makeFixture()
        defer { try? FileManager.default.removeItem(at: fixture.dir) }

        let host = NSHostingController(
            rootView: SettingsPersonasPane(aux: fixture.app.aux, navigation: fixture.navigation, initialTab: tab)
                .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                .environment(\.colorScheme, .dark)
        )
        host.sizingOptions = []
        host.preferredContentSize = size
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentViewController = host
        window.setContentSize(size)
        window.isReleasedWhenClosed = false
        window.orderFrontRegardless()
        host.view.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        host.view.layoutSubtreeIfNeeded()

        let contentView = window.contentView!
        let splits = allSplitViews(in: contentView)
        let splitFrames = splits.map { $0.convert($0.bounds, to: contentView) }
        let paneFrames = splits.flatMap { sv in
            sv.arrangedSubviews.map { $0.convert($0.bounds, to: contentView) }
        }
        let scrollDocumentWidths = allScrollViews(in: contentView).compactMap { sv -> (NSRect, CGFloat)? in
            guard let doc = sv.documentView else { return nil }
            let frame = sv.convert(sv.bounds, to: contentView)
            return (frame, doc.bounds.width)
        }
        let controlFrames = allControls(in: contentView)
        let width = contentView.bounds.width
        window.close()
        return (width, splitFrames, paneFrames, scrollDocumentWidths, controlFrames)
    }

    @Test("Settings Personas stays within window bounds at default 980pt width without pushing sidebar left")
    func personasFitsInDefaultSettingsWindow() {
        let m = measureSettingsWindow(size: NSSize(width: 980, height: 680), startOnYou: true)

        #expect(abs(m.windowWidth - 980) <= 1, "expected 980pt window width, got \(m.windowWidth)")
        #expect(!m.splitFrames.isEmpty, "expected split views in Settings -> Personas")
        #expect(
            m.hostFrame.minX >= -1 && m.hostFrame.maxX <= m.windowWidth + 1,
            "hostFrame=\(m.hostFrame), windowWidth=\(m.windowWidth)"
        )
        for frame in m.splitFrames {
            #expect(
                frame.minX >= -1 && frame.maxX <= m.windowWidth + 1,
                "splitView overflowed window: frame=\(frame), windowWidth=\(m.windowWidth), panes=\(m.paneFrames)"
            )
        }
        for pane in m.paneFrames {
            #expect(
                pane.minX >= -1 && pane.maxX <= m.windowWidth + 1,
                "split pane overflowed window: pane=\(pane), windowWidth=\(m.windowWidth)"
            )
        }
        for entry in m.scrollDocumentWidths {
            #expect(
                entry.docWidth <= entry.frame.width + 2,
                "scroll document overflowed horizontally: docWidth=\(entry.docWidth), scrollFrame=\(entry.frame)"
            )
        }
        for control in m.controlFrames {
            #expect(
                control.minX >= -1 && control.maxX <= m.windowWidth + 1,
                "control overflowed window at 980pt: control=\(control), windowWidth=\(m.windowWidth)"
            )
        }
    }

    @Test("Settings Personas stays within window bounds at minimum 780pt width")
    func personasFitsInMinimumSettingsWindow() {
        let m = measureSettingsWindow(size: NSSize(width: 780, height: 520), startOnYou: false)

        #expect(abs(m.windowWidth - 780) <= 1, "expected 780pt window width, got \(m.windowWidth)")
        #expect(!m.splitFrames.isEmpty, "expected split views in Settings -> Personas")
        #expect(
            m.hostFrame.minX >= -1 && m.hostFrame.maxX <= m.windowWidth + 1,
            "hostFrame=\(m.hostFrame), windowWidth=\(m.windowWidth)"
        )
        for frame in m.splitFrames {
            #expect(
                frame.minX >= -1 && frame.maxX <= m.windowWidth + 1,
                "splitView overflowed window: frame=\(frame), windowWidth=\(m.windowWidth), panes=\(m.paneFrames)"
            )
        }
        for pane in m.paneFrames {
            #expect(
                pane.minX >= -1 && pane.maxX <= m.windowWidth + 1,
                "split pane overflowed window: pane=\(pane), windowWidth=\(m.windowWidth)"
            )
        }
        for entry in m.scrollDocumentWidths {
            #expect(
                entry.docWidth <= entry.frame.width + 2,
                "scroll document overflowed horizontally at 780pt: docWidth=\(entry.docWidth), scrollFrame=\(entry.frame)"
            )
        }
        for control in m.controlFrames {
            #expect(
                control.minX >= -1 && control.maxX <= m.windowWidth + 1,
                "control overflowed window at 780pt: control=\(control), windowWidth=\(m.windowWidth)"
            )
        }
    }

    @Test("Every PersonaDetailTab fits within detail column bounds without overflowing horizontally")
    func allDetailTabsFitDetailColumn() {
        // At default 980pt window width (230pt sidebar), detail column is 750pt wide.
        for tab in PersonaDetailTab.allCases {
            let m = measurePersonasPaneStandalone(tab: tab, size: NSSize(width: 750, height: 680))
            #expect(abs(m.width - 750) <= 1, "tab=\(tab.rawValue) expected 750pt width, got \(m.width)")
            #expect(!m.splitFrames.isEmpty, "tab=\(tab.rawValue) expected HSplitView")
            for frame in m.splitFrames {
                #expect(
                    frame.minX >= -1 && frame.maxX <= m.width + 1,
                    "tab=\(tab.rawValue) splitView overflowed: frame=\(frame), width=\(m.width), panes=\(m.paneFrames)"
                )
            }
            for pane in m.paneFrames {
                #expect(
                    pane.minX >= -1 && pane.maxX <= m.width + 1,
                    "tab=\(tab.rawValue) pane overflowed: pane=\(pane), width=\(m.width)"
                )
            }
            for entry in m.scrollDocumentWidths {
                #expect(
                    entry.docWidth <= entry.frame.width + 2,
                    "tab=\(tab.rawValue) scroll document overflowed horizontally: docWidth=\(entry.docWidth), scrollFrame=\(entry.frame)"
                )
            }
            for control in m.controlFrames {
                #expect(
                    control.minX >= -1 && control.maxX <= m.width + 1,
                    "tab=\(tab.rawValue) control overflowed horizontally: control=\(control), width=\(m.width)"
                )
            }
        }
    }
}
