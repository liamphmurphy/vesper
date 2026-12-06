import SwiftUI
import VesperCore

extension CalendarScreen {
    // MARK: - Actions & Networking

    func handleCommand(_ command: NativeCommand) {
        if case .toolbarAction(let itemId, _) = command {
            switch itemId {
            case "calendar.maps":
                context.navigate("/maps")
            case "calendar.sync":
                syncAppleCalendar()
            case "calendar.sources":
                sourcesSheetOpen = true
            case "calendar.new_event":
                openNewEvent()
            default:
                break
            }
            return
        }
        guard let action = CalendarNav.action(for: command) else { return }
        switch action {
        case .syncApple:
            syncAppleCalendar()
        case .newEvent:
            openNewEvent()
        case .newReminder:
            quickReminderFocused = true
        case .openSources:
            sourcesSheetOpen = true
        case .setRange(let range):
            agendaRange = range
        case .shiftAnchor(let delta):
            shiftAnchor(by: delta)
        case .jumpToday:
            anchorDate = Calendar.current.startOfDay(for: Date())
        case .setFocus(let preset):
            applyFocusPreset(preset)
        case .search(let query):
            searchQuery = query
        case .selectCalendar(let name):
            selectedCalendarName = name
            selectedReminderList = nil
        case .toggleFreeSlots:
            if showFreeSlots {
                showFreeSlots = false
            } else {
                Task { await loadFreeSlots() }
            }
        case .focusProposals:
            selectedCalendarName = nil
            selectedReminderList = nil
            searchQuery = ""
        case .selectReminderList(let list):
            selectedReminderList = list
            selectedCalendarName = nil
        case .toggleCompletedReminders:
            showCompletedReminders.toggle()
        }
    }

    func openNewEvent(forDay day: Date? = nil, start: Date? = nil, end: Date? = nil) {
        if let start {
            newEventInitialStart = start
            newEventInitialEnd = end ?? start.addingTimeInterval(3600)
        } else {
            let defaults = CalendarEventDraft.defaultTimeRange(forAnchor: day ?? anchorDate)
            newEventInitialStart = defaults.start
            newEventInitialEnd = defaults.end
        }
        newEventSheetOpen = true
    }

    func shiftAnchor(by delta: Int) {
        let days = agendaRange == .day ? delta : delta * 7
        if let next = Calendar.current.date(byAdding: .day, value: days, to: anchorDate) {
            anchorDate = next
        }
    }

    private func windowBounds() -> (start: Date, end: Date) {
        let cal = Calendar.current
        let start = cal.startOfDay(for: anchorDate)
        let days = agendaRange == .day ? 1 : 7
        let end = cal.date(byAdding: .day, value: days, to: start) ?? start.addingTimeInterval(Double(days) * 86_400)
        return (start, end)
    }

    func reloadAll() async {
        loading = true
        errorMessage = nil
        guard let client = context.store.client else {
            errorMessage = APIError.unauthorized.userMessage
            loading = false
            return
        }

        let bounds = windowBounds()
        let startISO = CalendarLogic.isoString(from: bounds.start)
        let endISO = CalendarLogic.isoString(from: bounds.end)

        do {
            async let evReq = client.send(CalendarAPI.listEvents(start: startISO, end: endISO, limit: 300))
            async let remReq = client.send(CalendarAPI.listReminders(limit: 300))
            async let propReq = client.send(CalendarAPI.listProposals(status: "pending", limit: 100))
            async let srcReq = client.send(CalendarAPI.listSources())
            async let focusReq = client.send(CalendarAPI.getFocusState())
            async let placesReq = try? client.send(CalendarAPI.listPlaces())

            let (evRes, remRes, propRes, srcRes, focusRes, placesRes) = try await (evReq, remReq, propReq, srcReq, focusReq, placesReq)
            events = evRes.events
            reminders = remRes.reminders
            proposals = propRes.proposals
            sources = srcRes.sources
            focusState = focusRes
            if let placesRes {
                savedPlaces = placesRes.places
            }
            loading = false
        } catch is CancellationError {
            return
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            loading = false
        }
    }

    func syncAppleCalendar() {
        guard let client = context.store.client else { return }
        Task {
            let res = await eventKit.syncNow(using: client)
            // A first-time grant happens here; keep Apple in step from now on.
            eventKit.startBackgroundSync(using: client)
            if let res {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.eventkit.synced",
                        title: "Apple Calendar synced",
                        description: "\(res.eventsUpserted) events \u{00B7} \(res.remindersUpserted) reminders",
                        tone: .success
                    )
                )
                await reloadAll()
            } else if let err = eventKit.lastError {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.eventkit.err",
                        title: "Apple Calendar sync failed",
                        description: err,
                        tone: .error
                    )
                )
            }
        }
    }

    func applyFocusPreset(_ preset: FocusPreset) {
        guard let client = context.store.client, !savingFocus else { return }
        savingFocus = true
        let active = preset != .off
        let suppress = active && (preset == .deepWork || preset == .dnd)
        Task {
            defer { savingFocus = false }
            do {
                focusState = try await client.send(
                    CalendarAPI.setFocusState(
                        mode: preset.rawValue,
                        active: active,
                        suppressNotifications: suppress
                    )
                )
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.updated",
                        title: active ? "Focus: \(preset.label)" : "Focus mode off",
                        tone: .success
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.err",
                        title: "Couldn\u{2019}t update Focus mode",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func toggleSuppressNotifications() {
        guard let client = context.store.client, !savingFocus else { return }
        savingFocus = true
        let nextSuppress = !focusState.suppressNotifications
        Task {
            defer { savingFocus = false }
            do {
                focusState = try await client.send(
                    CalendarAPI.setFocusState(
                        mode: focusState.mode,
                        active: focusState.active,
                        suppressNotifications: nextSuppress
                    )
                )
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.focus.suppress.err",
                        title: "Couldn\u{2019}t update Focus notifications",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func loadFreeSlots() async {
        guard let client = context.store.client else { return }
        loadingSlots = true
        defer { loadingSlots = false }
        let bounds = windowBounds()
        let start = max(Date(), bounds.start)
        let end = max(bounds.end, start.addingTimeInterval(3 * 86_400))
        do {
            let res = try await client.send(
                CalendarAPI.findFreeSlots(
                    start: CalendarLogic.isoString(from: start),
                    end: CalendarLogic.isoString(from: end),
                    durationMins: freeSlotDurationMins,
                    timezone: TimeZone.current.identifier,
                    maxSlots: 20
                )
            )
            freeSlots = res.slots
            showFreeSlots = true
        } catch {
            context.showToast(
                ToastItemModel(
                    id: "calendar.slots.err",
                    title: "Couldn\u{2019}t find free slots",
                    description: (error as? APIError)?.userMessage,
                    tone: .error
                )
            )
        }
    }

    func decideProposal(_ proposal: CalendarProposal, approve: Bool) {
        guard let client = context.store.client else { return }
        busyProposalIds.insert(proposal.id)
        Task {
            defer { busyProposalIds.remove(proposal.id) }
            do {
                if approve {
                    _ = try await client.send(CalendarAPI.approveProposal(id: proposal.id))
                    context.showToast(
                        ToastItemModel(
                            id: "calendar.proposal.approved.\(proposal.id)",
                            title: "Proposal approved",
                            tone: .success
                        )
                    )
                } else {
                    _ = try await client.send(CalendarAPI.rejectProposal(id: proposal.id))
                    context.showToast(
                        ToastItemModel(
                            id: "calendar.proposal.rejected.\(proposal.id)",
                            title: "Proposal rejected",
                            tone: .neutral
                        )
                    )
                }
                proposals.removeAll { $0.id == proposal.id }
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.err",
                        title: "Couldn\u{2019}t update proposal",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func approveAllProposals() {
        guard let client = context.store.client, !proposals.isEmpty else { return }
        let ids = proposals.map(\.id)
        for id in ids { busyProposalIds.insert(id) }
        Task {
            defer {
                for id in ids { busyProposalIds.remove(id) }
            }
            do {
                let res = try await client.send(CalendarAPI.approveProposalsBatch(ids: ids))
                let approvedIds = Set(res.approved.map(\.proposal.id))
                proposals.removeAll { approvedIds.contains($0.id) }
                let count = res.approved.count
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.approved.all",
                        title: count == 1 ? "1 proposal approved" : "\(count) proposals approved",
                        description: res.failed.isEmpty ? nil : "\(res.failed.count) could not be approved",
                        tone: res.failed.isEmpty ? .success : .neutral
                    )
                )
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.proposal.all.err",
                        title: "Couldn\u{2019}t approve proposals",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func addQuickReminder() {
        let title = quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty, let client = context.store.client, !addingReminder else { return }
        addingReminder = true
        let dueISO: String? = quickReminderDueToday
            ? CalendarLogic.isoString(from: Calendar.current.date(bySettingHour: 17, minute: 0, second: 0, of: Date()) ?? Date())
            : nil

        Task {
            defer { addingReminder = false }
            do {
                let created = try await client.send(
                    CalendarAPI.createReminder(title: title, dueAt: dueISO)
                )
                reminders.insert(created, at: 0)
                quickReminderTitle = ""
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.add.err",
                        title: "Couldn\u{2019}t add reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func toggleReminderCompletion(_ reminder: CalendarReminder) {
        guard let client = context.store.client else { return }
        let next = !reminder.completed
        Task {
            do {
                let updated = try await client.send(
                    CalendarAPI.updateReminder(id: reminder.id, completed: next)
                )
                if let idx = reminders.firstIndex(where: { $0.id == reminder.id }) {
                    reminders[idx] = updated
                }
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.toggle.err",
                        title: "Couldn\u{2019}t update reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func deleteReminder(_ reminder: CalendarReminder) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(CalendarAPI.deleteReminder(id: reminder.id))
                reminders.removeAll { $0.id == reminder.id }
                showDeletedReminderUndoToast(reminder)
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.del.err",
                        title: "Couldn\u{2019}t delete reminder",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func deleteEvent(_ event: CalendarEvent) {
        guard let client = context.store.client else { return }
        Task {
            do {
                _ = try await client.send(CalendarAPI.deleteEvent(id: event.id))
                events.removeAll { $0.id == event.id }
                if relatedContextEventId == event.id {
                    relatedContextEventId = nil
                }
                showDeletedEventUndoToast(event)
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.ev.del.err",
                        title: "Couldn\u{2019}t delete event",
                        description: (error as? APIError)?.userMessage,
                        tone: .error
                    )
                )
            }
        }
    }

    func showDeletedEventUndoToast(_ event: CalendarEvent) {
        let label = event.title.isEmpty ? "Event deleted" : "Deleted \u{201C}\(event.title)\u{201D}"
        context.showToast(
            ToastItemModel(
                id: "calendar.ev.deleted.\(event.id)",
                title: label,
                tone: .neutral,
                actionLabel: "Undo",
                durationMs: 7000
            )
        ) { toastEvent in
            guard toastEvent == .action else { return }
            restoreDeletedEvent(event)
        }
    }

    func showDeletedReminderUndoToast(_ reminder: CalendarReminder) {
        let label = reminder.title.isEmpty ? "Reminder deleted" : "Deleted \u{201C}\(reminder.title)\u{201D}"
        context.showToast(
            ToastItemModel(
                id: "calendar.rem.deleted.\(reminder.id)",
                title: label,
                tone: .neutral,
                actionLabel: "Undo",
                durationMs: 7000
            )
        ) { toastEvent in
            guard toastEvent == .action else { return }
            restoreDeletedReminder(reminder)
        }
    }

    private func restoreDeletedEvent(_ event: CalendarEvent) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let restored = try await client.send(
                    CalendarAPI.createEvent(
                        title: event.title,
                        startAt: event.startAt,
                        endAt: event.endAt,
                        allDay: event.allDay,
                        calendarName: event.calendarName.isEmpty ? nil : event.calendarName,
                        calendarColor: event.calendarColor.isEmpty ? nil : event.calendarColor,
                        location: event.location.isEmpty ? nil : event.location,
                        locationTitle: event.locationTitle.isEmpty ? nil : event.locationTitle,
                        locationLat: event.locationLat,
                        locationLng: event.locationLng,
                        notes: event.notes.isEmpty ? nil : event.notes,
                        url: event.url.isEmpty ? nil : event.url,
                        timezone: event.timezone.isEmpty ? nil : event.timezone,
                        attendees: event.attendees.isEmpty ? nil : event.attendees
                    )
                )
                events.append(restored)
                context.showToast(
                    ToastItemModel(
                        id: "calendar.ev.restored.\(restored.id)",
                        title: "Event restored",
                        tone: .success
                    )
                )
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.ev.undo.err",
                        title: "Couldn\u{2019}t restore event",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    private func restoreDeletedReminder(_ reminder: CalendarReminder) {
        guard let client = context.store.client else { return }
        Task {
            do {
                let restored = try await client.send(
                    CalendarAPI.createReminder(
                        title: reminder.title,
                        listName: reminder.listName.isEmpty ? nil : reminder.listName,
                        notes: reminder.notes.isEmpty ? nil : reminder.notes,
                        dueAt: reminder.dueAt,
                        priority: reminder.priority,
                        completed: reminder.completed
                    )
                )
                reminders.append(restored)
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.restored.\(restored.id)",
                        title: "Reminder restored",
                        tone: .success
                    )
                )
                await reloadAll()
            } catch {
                context.showToast(
                    ToastItemModel(
                        id: "calendar.rem.undo.err",
                        title: "Couldn\u{2019}t restore reminder",
                        description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                        tone: .error
                    )
                )
            }
        }
    }

    // MARK: - Formatting Helpers

    func proposalKindLabel(_ kind: String) -> String {
        switch kind {
        case "create_event": return "New Event"
        case "update_event": return "Update Event"
        case "delete_event": return "Delete Event"
        case "create_reminder": return "New Reminder"
        case "complete_reminder": return "Complete"
        default: return kind.capitalized
        }
    }

    func slotDayLabel(_ iso: String) -> String {
        guard let date = APIDate.parse(iso) else { return "" }
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = "EEE, MMM d"
        return df.string(from: date)
    }

    func formatReminderDue(_ iso: String) -> String {
        guard let date = APIDate.parse(iso) else { return iso }
        let df = DateFormatter()
        df.locale = Locale(identifier: "en_US_POSIX")
        df.dateFormat = Calendar.current.isDateInToday(date) ? "h:mm a" : "MMM d, h:mm a"
        return df.string(from: date)
    }

    func priorityBadge(_ priority: Int) -> (label: String, color: Color)? {
        switch priority {
        case 1...3:
            return ("!!!", theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        case 4...5:
            return ("!!", theme.swiftUIColor("pill-human-fg", fallback: .orange))
        case 6...9:
            return ("!", theme.palette.accent)
        default:
            return nil
        }
    }
}
