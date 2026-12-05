import Foundation

public struct DockedChatStarter: Sendable, Equatable, Identifiable {
    public let id: String
    public let icon: String
    public let title: String
    public let prompt: String

    public init(id: String? = nil, icon: String, title: String, prompt: String) {
        self.id = id ?? title
        self.icon = icon
        self.title = title
        self.prompt = prompt
    }
}

/// Pure formatting, context-marker, and starter helpers for native Companion Chat
/// (`app:work`) and Knowledge Chat (`app:knowledge` / `page:<id>`).
public enum WorkCompanionLogic {
    /// Server cuts message text at this marker (`server/internal/runs/chat_personas.go`).
    public static let knowledgeContextMarker = "\n\n<!-- vesper:knowledge-context -->\n"
    public static let mapsContextMarker = "\n\n<!-- vesper:maps-context -->\n"

    public static func companionWelcome() -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        (
            "beside this page",
            "One chat that follows you around Vesper.",
            [
                DockedChatStarter(
                    icon: "magnifyingglass",
                    title: "What needs me?",
                    prompt: "What needs me right now, most urgent first?"
                ),
            ]
        )
    }

    public static func knowledgeContextBody(
        _ body: String,
        pagePath: String?,
        pageTitle: String?,
        screen: String?,
        unsavedDraft: String? = nil,
        savedBody: String? = nil
    ) -> String {
        var blocks: [String] = []
        if let title = pageTitle, !title.isEmpty {
            let label = "[[\(pagePath?.isEmpty == false ? pagePath! : title)]]"
            blocks.append("Currently viewing Knowledge page \(label).")
            if let draft = unsavedDraft,
               draft.trimmingCharacters(in: .whitespacesAndNewlines) != (savedBody ?? "").trimmingCharacters(in: .whitespacesAndNewlines) {
                let quoted = draft.split(separator: "\n", omittingEmptySubsequences: false).map { "> \($0)" }.joined(separator: "\n")
                blocks.append("Current editor text of \(label) (includes unsaved edits; use this over the saved page):\n\(quoted)")
            }
        } else if let screen, !screen.isEmpty {
            blocks.append("On the Knowledge \(screen) screen, not viewing a page.")
        }
        guard !blocks.isEmpty else { return body }
        let suffix = "\(knowledgeContextMarker)\(blocks.joined(separator: "\n\n"))"
        return body.hasSuffix(suffix) ? body : "\(body)\(suffix)"
    }

    public static func knowledgeWelcome(pageTitle: String?, screen: String?) -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        if let pageTitle, !pageTitle.isEmpty {
            return (
                "on \u{201C}\(pageTitle)\u{201D}",
                "I can read this page, link it and suggest edits you accept or reject.",
                [
                    DockedChatStarter(
                        icon: "doc.text",
                        title: "Summarise this page",
                        prompt: "Summarise this page in three lines, and suggest adding it as a TL;DR at the top."
                    ),
                    DockedChatStarter(
                        icon: "link",
                        title: "Suggest links",
                        prompt: "Find mentions of other pages in this one that aren't linked yet, and propose links."
                    ),
                    DockedChatStarter(
                        icon: "magnifyingglass",
                        title: "Find related pages",
                        prompt: "Which of my pages are related to this one? Group them by how they relate."
                    ),
                    DockedChatStarter(
                        icon: "pencil",
                        title: "Tidy tags and properties",
                        prompt: "Suggest tags and properties for this page that match the pages beside it."
                    ),
                ]
            )
        }
        let suffix = (screen != nil && screen != "Home") ? "in Knowledge \u{00B7} \(screen!)" : "in Knowledge"
        return (
            suffix,
            "Ask about your notes. I can search, link, tag and write pages with you.",
            [
                DockedChatStarter(
                    icon: "tray",
                    title: "File my inbox",
                    prompt: "Look at the captures in my Inbox and suggest a folder or page for each. Don't move anything until I say."
                ),
                DockedChatStarter(
                    icon: "point.3.connected.trianglepath.dotted",
                    title: "Connect orphan pages",
                    prompt: "Find pages nothing links to and propose links to them from related pages."
                ),
                DockedChatStarter(
                    icon: "clock",
                    title: "What did I write this week?",
                    prompt: "Summarise the pages I created or edited this week."
                ),
                DockedChatStarter(
                    icon: "pencil",
                    title: "Start today's note",
                    prompt: "Start today's daily note, carrying over anything still open from my last one."
                ),
            ]
        )
    }

    public static func mapsWelcome(dateLabel: String) -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        (
            "on Map & Places \u{00B7} \(dateLabel)",
            "Ask anything — I can route your day, pin places on the map with MapKit, or help with any other question.",
            [
                DockedChatStarter(
                    icon: "point.topleft.down.curvedto.point.bottomright.up",
                    title: "Route for today's events",
                    prompt: "What's the route for all my events today? Draw it on the map."
                ),
                DockedChatStarter(
                    icon: "cup.and.saucer",
                    title: "Coffee near my stops",
                    prompt: "Find good coffee spots near my stops today and pin them on the map."
                ),
                DockedChatStarter(
                    icon: "map",
                    title: "Plan a multi-stop route",
                    prompt: "Help me plan a route from Home through my errands today and draw it on the map."
                ),
            ]
        )
    }

    public static func mapsContextBody(
        _ body: String,
        dayKey: String,
        isToday: Bool,
        transportMode: String,
        anchor: MapAnchorLogic.ResolvedAnchor,
        events: [CalendarEvent],
        savedPlaces: [SavedPlace],
        timeZone: TimeZone = .current
    ) -> String {
        var lines: [String] = []
        let dayNote = isToday ? "\(dayKey) (Today)" : dayKey
        lines.append("Viewing Map & Places for \(dayNote) \u{00B7} transport mode: \(transportMode).")

        if let coord = anchor.coordinate {
            let sub = anchor.subtitle.isEmpty ? "" : " (\(anchor.subtitle))"
            lines.append(String(format: "Starting anchor: %@%@ [%.5f, %.5f]", anchor.label, sub, coord.lat, coord.lng))
        }

        let activeEvents = events.filter { $0.status.lowercased() != "cancelled" }
        if activeEvents.isEmpty {
            lines.append("Calendar events on \(dayKey): none.")
        } else {
            lines.append("Calendar events on \(dayKey):")
            for ev in activeEvents.prefix(20) {
                let timeStr = CalendarLogic.formatTimeRange(
                    startISO: ev.startAt,
                    endISO: ev.endAt,
                    allDay: ev.allDay,
                    timeZone: timeZone
                )
                let locLabel = ev.locationTitle.isEmpty ? ev.location : ev.locationTitle
                let locPart: String
                if let lat = ev.locationLat, let lng = ev.locationLng {
                    let addr = locLabel.isEmpty ? "" : " @ \(locLabel)"
                    locPart = String(format: "%@ [%.5f, %.5f]", addr, lat, lng)
                } else if !locLabel.isEmpty {
                    locPart = " @ \(locLabel) (no coordinates yet)"
                } else {
                    locPart = " (no location)"
                }
                lines.append("- \(timeStr): \(ev.title)\(locPart)")
            }
        }

        if !savedPlaces.isEmpty {
            lines.append("Saved places:")
            for place in savedPlaces.prefix(15) {
                let addr = place.address.isEmpty ? "" : " — \(place.address)"
                lines.append(String(format: "- %@ (%@)%@ [%.5f, %.5f]", place.label, place.kind, addr, place.lat, place.lng))
            }
        }

        lines.append("To draw pins or routes directly on the live MapKit canvas, include a fenced ```map JSON block with pins and/or routes (lat/lon coordinates or \"query\"/\"address\" strings for MapKit to geocode and route).")

        let suffix = "\(mapsContextMarker)\(lines.joined(separator: "\n"))"
        return body.hasSuffix(suffix) ? body : "\(body)\(suffix)"
    }
}
