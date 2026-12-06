import SwiftUI
import VesperCore

extension CalendarScreen {
    // MARK: - Right Sidebar: Reminders Checklist

    var remindersSidebar: some View {
        let groups = CalendarLogic.partitionReminders(visibleReminders)

        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Reminders")
                    .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                    .foregroundStyle(theme.palette.text)

                let openCount = reminders.filter { !$0.completed }.count
                Text("\(openCount)")
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .foregroundStyle(theme.palette.accent)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(theme.swiftUIColor("accent-soft", fallback: theme.palette.selected), in: Capsule())

                Spacer()

                Button(showCompletedReminders ? "Hide Done" : "Show Done") {
                    showCompletedReminders.toggle()
                }
                .buttonStyle(.plain)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
            }

            // Inline quick-add reminder
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    TextField("Add a reminder\u{2026}", text: $quickReminderTitle)
                        .textFieldStyle(.plain)
                        .vesperText(.body, theme)
                        .focused($quickReminderFocused)
                        .onSubmit {
                            addQuickReminder()
                        }

                    Button {
                        addQuickReminder()
                    } label: {
                        Image(systemName: "plus.circle.fill")
                            .font(.system(size: 16))
                            .foregroundStyle(
                                quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                    ? theme.palette.tertiaryText
                                    : theme.palette.accent
                            )
                    }
                    .buttonStyle(.plain)
                    .disabled(addingReminder || quickReminderTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(
                    theme.swiftUIColor("surface-sunken", fallback: theme.palette.background),
                    in: RoundedRectangle(cornerRadius: 8)
                )
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                Toggle("Due today", isOn: $quickReminderDueToday)
                    .toggleStyle(.checkbox)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            if visibleReminders.isEmpty {
                VStack(spacing: 6) {
                    Text("No reminders")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Text("Type above to capture a task or sync Apple Reminders.")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.tertiaryText)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    if !groups.overdue.isEmpty {
                        reminderSection(title: "Overdue", items: groups.overdue, tone: "blocked")
                    }
                    if !groups.today.isEmpty {
                        reminderSection(title: "Today", items: groups.today, tone: "accent")
                    }
                    if !groups.upcoming.isEmpty {
                        reminderSection(title: "Upcoming", items: groups.upcoming, tone: "neutral")
                    }
                    if !groups.noDue.isEmpty {
                        reminderSection(title: "Anytime", items: groups.noDue, tone: "neutral")
                    }
                }
            }
        }
        .padding(14)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
    }

    private func reminderSection(title: String, items: [CalendarReminder], tone: String) -> some View {
        let headerColor: Color = {
            switch tone {
            case "blocked": return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            case "accent": return theme.palette.accent
            default: return theme.palette.tertiaryText
            }
        }()

        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title.uppercased())
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .foregroundStyle(headerColor)
                Spacer()
                Text("\(items.count)")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
            }

            ForEach(items) { reminder in
                reminderRow(reminder, isOverdue: tone == "blocked")
                    .id("rem:\(reminder.id)")
            }
        }
    }

    private func reminderRow(_ reminder: CalendarReminder, isOverdue: Bool) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Button {
                toggleReminderCompletion(reminder)
            } label: {
                Image(systemName: reminder.completed ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 15))
                    .foregroundStyle(
                        reminder.completed
                            ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                            : (isOverdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.palette.secondaryText)
                    )
            }
            .buttonStyle(.plain)
            .padding(.top, 1)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 5) {
                    if let badge = priorityBadge(reminder.priority) {
                        Text(badge.label)
                            .font(.system(size: 10, weight: .bold, design: .monospaced))
                            .foregroundStyle(badge.color)
                    }
                    Text(reminder.title)
                        .vesperText(.body, theme)
                        .strikethrough(reminder.completed)
                        .foregroundStyle(reminder.completed ? theme.palette.tertiaryText : theme.palette.text)
                        .lineLimit(2)
                }

                HStack(spacing: 6) {
                    if !reminder.listName.isEmpty {
                        Text(reminder.listName)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    if let dueAt = reminder.dueAt, !dueAt.isEmpty {
                        Text(formatReminderDue(dueAt))
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(
                                isOverdue && !reminder.completed
                                    ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                    : theme.palette.secondaryText
                            )
                    }
                }
            }

            Spacer(minLength: 4)

            Button {
                pendingDeleteReminder = reminder
            } label: {
                Image(systemName: "trash")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.palette.tertiaryText)
            }
            .buttonStyle(.plain)
            .help("Delete reminder")
        }
        .padding(.vertical, 5)
        .padding(.horizontal, 6)
        .background(
            context.find.matches(Self.reminderSearchText(reminder))
                ? theme.palette.selected
                : theme.swiftUIColor("surface-sunken", fallback: theme.palette.background).opacity(0.6),
            in: RoundedRectangle(cornerRadius: 7)
        )
    }
}
