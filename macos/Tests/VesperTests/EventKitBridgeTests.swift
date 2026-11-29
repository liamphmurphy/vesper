import Foundation
import Testing
import VesperCore
@testable import Vesper

@Suite("EventKitBridge")
struct EventKitBridgeTests {
    @MainActor
    @Test("awaitOneShotCallback safely maps background-queue deliveries when called from MainActor")
    func backgroundCallbackDoesNotTrapMainActorIsolation() async {
        // Regression test: EventKit invokes fetchReminders(matching:completion:) on an internal
        // background queue. Under Swift 6, passing a @MainActor-isolated closure (or nested .map)
        // traps with _swift_task_reportUnexpectedExecutor (SIGTRAP).
        let mapped: [EventKitSyncReminderPayload] = await EventKitBridge.awaitOneShotCallback(
            fallback: [],
            start: { completion in
                DispatchQueue.global(qos: .userInitiated).async {
                    completion(["Buy coffee", "Prep D&D session"])
                    // Second invocation must be ignored instead of double-resuming continuation.
                    completion(["Duplicate delivery"])
                }
            },
            transform: { items in
                let now = Date(timeIntervalSince1970: 1_764_460_800)
                return items.enumerated().map { idx, title in
                    EventKitSyncReminderPayload(
                        externalId: "rem-\(idx)",
                        listName: "Reminders",
                        title: title,
                        dueAt: CalendarLogic.isoString(from: now)
                    )
                }
            }
        )

        #expect(mapped.count == 2)
        #expect(mapped.map(\.title) == ["Buy coffee", "Prep D&D session"])
        #expect(mapped[0].dueAt == "2025-11-30T00:00:00Z")
    }

    @MainActor
    @Test("awaitOneShotCallback returns fallback when callback delivers nil")
    func backgroundCallbackNilReturnsFallback() async {
        let result: [String] = await EventKitBridge.awaitOneShotCallback(
            fallback: ["fallback"],
            start: { completion in
                DispatchQueue.global(qos: .utility).async {
                    completion(nil as [String]?)
                }
            },
            transform: { $0 }
        )
        #expect(result == ["fallback"])
    }

    @Test("recurrenceOccurrenceExternalId handles normal and extreme dates without trapping")
    func recurrenceOccurrenceExternalIdBounds() {
        let normal = Date(timeIntervalSince1970: 1_764_460_800)
        #expect(
            EventKitBridge.recurrenceOccurrenceExternalId(baseId: "evt-1", startDate: normal)
                == "evt-1@1764460800"
        )
        #expect(
            EventKitBridge.recurrenceOccurrenceExternalId(baseId: "evt-2", startDate: Date(timeIntervalSince1970: .nan))
                == "evt-2"
        )
        #expect(
            EventKitBridge.recurrenceOccurrenceExternalId(baseId: "evt-3", startDate: Date(timeIntervalSince1970: .infinity))
                == "evt-3"
        )
        #expect(
            EventKitBridge.recurrenceOccurrenceExternalId(baseId: "evt-4", startDate: Date(timeIntervalSince1970: 1e20))
                == "evt-4"
        )
        #expect(
            EventKitBridge.recurrenceOccurrenceExternalId(baseId: "evt-5", startDate: .distantFuture)
                == "evt-5@64092211200"
        )
    }

    @MainActor
    @Test("Info.plist template declares both full-access and legacy EventKit usage descriptions")
    func infoPlistDeclaresEventKitUsageDescriptions() throws {
        // Unbundled test runner bundle lacks the app's Info.plist keys; guard must return false
        // instead of crashing via TCC.
        #expect(
            !EventKitBridge.hasUsageDescription(
                primaryKey: "NSNonExistentPrimaryKeyForTest",
                fallbackKey: "NSNonExistentFallbackKeyForTest"
            )
        )

        let plistURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // VesperTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // macos
            .appendingPathComponent("Resources/Info.plist")
        let data = try Data(contentsOf: plistURL)
        let dict = try #require(
            PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        )

        for key in [
            EventKitBridge.calendarFullAccessUsageKey,
            EventKitBridge.calendarLegacyUsageKey,
            EventKitBridge.remindersFullAccessUsageKey,
            EventKitBridge.remindersLegacyUsageKey,
        ] {
            let value = dict[key] as? String
            #expect(value != nil && !(value ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }
}
