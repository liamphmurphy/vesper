import Foundation
import Testing
import VesperCore
@testable import VesperHost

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
            .deletingLastPathComponent() // VesperHostTests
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

    @Test("canonicalEventExternalId updates timestamp when a recurring occurrence is rescheduled")
    func canonicalEventExternalIdTracksRescheduledOccurrence() {
        let originalStart = Date(timeIntervalSince1970: 1_764_460_800)
        let movedStart = Date(timeIntervalSince1970: 1_764_464_400)

        let before = EventKitBridge.canonicalEventExternalId(
            baseId: "series-1",
            startDate: originalStart,
            hasRecurrenceRules: true
        )
        let after = EventKitBridge.canonicalEventExternalId(
            baseId: "series-1",
            startDate: movedStart,
            hasRecurrenceRules: true
        )
        #expect(before == "series-1@1764460800")
        #expect(after == "series-1@1764464400")
        #expect(before != after)

        // Non-recurring events (or detached occurrences without recurrence rules) keep their base ID.
        #expect(
            EventKitBridge.canonicalEventExternalId(
                baseId: "single-1",
                startDate: movedStart,
                hasRecurrenceRules: false
            ) == "single-1"
        )
        #expect(
            EventKitBridge.canonicalEventExternalId(
                baseId: "series-nil-date",
                startDate: nil,
                hasRecurrenceRules: true
            ) == "series-nil-date"
        )
    }

    @Test("readOnlyErrorMessage formats clear messages for read-only calendars and reminder lists")
    func readOnlyErrorMessages() {
        #expect(
            EventKitBridge.readOnlyErrorMessage(calendarTitle: "US Holidays", kind: "event")
                == "\u{201C}US Holidays\u{201D} is read-only in Apple Calendar"
        )
        #expect(
            EventKitBridge.readOnlyErrorMessage(calendarTitle: nil, kind: "event")
                == "\u{201C}Calendar\u{201D} is read-only in Apple Calendar"
        )
        #expect(
            EventKitBridge.readOnlyErrorMessage(calendarTitle: "Shared List", kind: "reminder")
                == "\u{201C}Shared List\u{201D} is read-only in Apple Reminders"
        )
        #expect(
            EventKitBridge.readOnlyErrorMessage(calendarTitle: nil, kind: "reminder")
                == "\u{201C}Reminders\u{201D} is read-only in Apple Reminders"
        )
    }

    @Test("EventKitSyncCoalescer latches concurrent triggers into one follow-up sync pass")
    func syncCoalescerLatchesConcurrentTriggers() {
        var coalescer = EventKitSyncCoalescer()
        #expect(!coalescer.isSyncing)
        #expect(!coalescer.needsResync)

        // Trigger while idle allows immediate scheduling.
        let canSchedule = coalescer.requestSync()
        #expect(canSchedule)
        let startedFirst = coalescer.beginSync()
        #expect(startedFirst)
        #expect(coalescer.isSyncing)
        #expect(!coalescer.needsResync)

        // Concurrent syncSoon() and syncNow() triggers while syncing latch needsResync.
        let concurrentRequest = coalescer.requestSync()
        #expect(!concurrentRequest)
        #expect(coalescer.needsResync)
        let concurrentBegin = coalescer.beginSync()
        #expect(!concurrentBegin)
        #expect(coalescer.needsResync)

        // Ending the pass reports a single follow-up is needed and clears the latch.
        let needsFollowUp = coalescer.endSync()
        #expect(needsFollowUp)
        #expect(!coalescer.isSyncing)
        #expect(!coalescer.needsResync)

        // Running the follow-up pass with no new triggers completes cleanly with no extra pass.
        let startedSecond = coalescer.beginSync()
        #expect(startedSecond)
        let secondFollowUp = coalescer.endSync()
        #expect(!secondFollowUp)
        #expect(!coalescer.isSyncing)
        #expect(!coalescer.needsResync)

        // reset() clears any pending latch (e.g. on stopObserving or missing authorization).
        let startedThird = coalescer.beginSync()
        #expect(startedThird)
        let thirdConcurrent = coalescer.requestSync()
        #expect(!thirdConcurrent)
        #expect(coalescer.needsResync)
        coalescer.reset()
        let afterResetFollowUp = coalescer.endSync()
        #expect(!afterResetFollowUp)
    }
}
