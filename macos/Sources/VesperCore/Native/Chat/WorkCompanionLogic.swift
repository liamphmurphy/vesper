import Foundation
import VesperClient

public typealias DockedChatStarter = CcChatDockedStarter

extension CcChatDockedStarter: Identifiable {}

/// Pure formatting, context-marker, and starter helpers for native Companion Chat
/// (`app:work`) and Knowledge Chat (`app:knowledge` / `page:<id>`).
public enum WorkCompanionLogic {
    /// Server cuts message text at this marker (`rust/crates/vesper-runner/src/runs/chat_personas.rs`).
    public static let knowledgeContextMarker = "\n\n<!-- vesper:knowledge-context -->\n"
    public static let mapsContextMarker = "\n\n<!-- vesper:maps-context -->\n"

    public static func companionWelcome() -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        let rust = ccChatWorkCompanionWelcome()
        return (rust.whereText, rust.intro, rust.starters)
    }

    public static func knowledgeContextBody(
        _ body: String,
        pagePath: String?,
        pageTitle: String?,
        screen: String?,
        unsavedDraft: String? = nil,
        savedBody: String? = nil
    ) -> String {
        ccChatWorkCompanionKnowledgeContextBody(
            body: body,
            pagePath: pagePath,
            pageTitle: pageTitle,
            screen: screen,
            unsavedDraft: unsavedDraft,
            savedBody: savedBody
        )
    }

    public static func knowledgeWelcome(pageTitle: String?, screen: String?) -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        let rust = ccChatWorkCompanionKnowledgeWelcome(pageTitle: pageTitle, screen: screen)
        return (rust.whereText, rust.intro, rust.starters)
    }

    public static func mapsWelcome(dateLabel: String) -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        let rust = ccChatWorkCompanionMapsWelcome(dateLabel: dateLabel)
        return (rust.whereText, rust.intro, rust.starters)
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
        let rustEvents = events.map { ev in
            CcChatMapsEventInput(
                title: ev.title,
                status: ev.status,
                timeLabel: CalendarLogic.formatTimeRange(
                    startISO: ev.startAt,
                    endISO: ev.endAt,
                    allDay: ev.allDay,
                    timeZone: timeZone
                ),
                locationTitle: ev.locationTitle,
                location: ev.location,
                locationLat: ev.locationLat,
                locationLng: ev.locationLng
            )
        }
        let rustPlaces = savedPlaces.map { place in
            CcChatMapsSavedPlaceInput(
                label: place.label,
                kind: place.kind,
                address: place.address,
                lat: place.lat,
                lng: place.lng
            )
        }
        return ccChatWorkCompanionMapsContextBody(input: CcChatMapsContextInput(
            body: body,
            dayKey: dayKey,
            isToday: isToday,
            transportMode: transportMode,
            anchorLabel: anchor.label,
            anchorSubtitle: anchor.subtitle,
            anchorLat: anchor.coordinate?.lat,
            anchorLng: anchor.coordinate?.lng,
            events: rustEvents,
            savedPlaces: rustPlaces
        ))
    }
}
