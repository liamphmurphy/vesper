import MapKit
import SwiftUI
import VesperCore

// MARK: - week

struct ChatWeekCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatWeekSpec
    let env: ChatRichBlockEnv

    @State private var openSuggestion: String?

    private static let hourHeight: CGFloat = 36
    private static let allDayBarHeight: CGFloat = 22
    private static let gutter: CGFloat = 40
    private static let maxVisibleHours = 12

    private var state: ActState { ActState(env: env) }

    /// The suggestion being added, kept in the state store rather than @State so a card rebuilt
    /// mid-request can't add the same event twice.
    private var addingSuggestion: String? { state.value("week.adding")?.stringValue }

    var body: some View {
        let shown = rbWeekVisibleHours(
            dayBlocks: spec.dayBlocks, dayStartHour: Int64(spec.dayStartHour), dayEndHour: Int64(spec.dayEndHour)
        )
        let hours = (start: Int(shown.start), end: Int(shown.end))
        let hourCount = max(1, hours.end - hours.start)
        let today = spec.dayIndex(containing: Date())
        ChatVizCard(
            icon: ChatRichBlockKind.week.symbol,
            title: spec.title ?? ChatRichBlockKind.week.displayName,
            subtitle: "\(spec.longDayLabel(0)) – \(spec.longDayLabel(spec.days - 1)) · \(spec.timeZoneID)"
        ) {
            VStack(spacing: 0) {
                dayHeaders(today: today)
                Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                if spec.allDayLaneCount > 0 {
                    allDayStrip
                    Rectangle().fill(theme.palette.rowBorder).frame(height: 1)
                }
                if hourCount > Self.maxVisibleHours {
                    ScrollView(.vertical) {
                        grid(hours: hours, today: today)
                    }
                    .frame(height: CGFloat(Self.maxVisibleHours) * Self.hourHeight)
                } else {
                    grid(hours: hours, today: today)
                }
            }
            .padding(.vertical, 6)
        }
    }

    private func dayHeaders(today: Int?) -> some View {
        let p = theme.palette
        return HStack(spacing: 0) {
            Color.clear.frame(width: Self.gutter, height: 1)
            ForEach(0..<spec.days, id: \.self) { day in
                let isToday = day == today
                Text(spec.dayLabel(day))
                    .font(.system(size: theme.pointSize(.small), weight: isToday ? .bold : .medium))
                    .foregroundStyle(isToday ? p.accent : p.secondaryText)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 4)
                    .accessibilityAddTraits(isToday ? .isSelected : [])
            }
        }
    }

    /// All-day items as bars across the days they cover, lined up with the grid's columns.
    private var allDayStrip: some View {
        let rowHeight = Self.allDayBarHeight + 2
        return HStack(alignment: .top, spacing: 0) {
            Text("all-day")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(theme.palette.tertiaryText)
                .frame(width: Self.gutter - 6, alignment: .trailing)
                .frame(width: Self.gutter, alignment: .leading)
            GeometryReader { geo in
                let dayWidth = geo.size.width / CGFloat(max(1, spec.days))
                ZStack(alignment: .topLeading) {
                    ForEach(spec.allDayBars, id: \.self) { bar in
                        let dayCount = CGFloat(bar.lastDay - bar.firstDay + 1)
                        blockView(spec.items[Int(bar.itemIndex)])
                            .frame(width: max(8, dayCount * dayWidth - 3), height: Self.allDayBarHeight)
                            .offset(x: CGFloat(bar.firstDay) * dayWidth + 2, y: CGFloat(bar.lane) * rowHeight)
                    }
                }
            }
            .frame(height: CGFloat(spec.allDayLaneCount) * rowHeight)
        }
        .padding(.vertical, 4)
        .padding(.trailing, 6)
    }

    private func grid(hours: (start: Int, end: Int), today: Int?) -> some View {
        let p = theme.palette
        let hourCount = max(1, hours.end - hours.start)
        return HStack(alignment: .top, spacing: 0) {
            VStack(alignment: .trailing, spacing: 0) {
                ForEach(hours.start..<(hours.start + hourCount), id: \.self) { hour in
                    Text(rbWeekHourLabel(hour: Int64(hour)))
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: Self.gutter - 6, height: Self.hourHeight, alignment: .topTrailing)
                        .offset(y: -5)
                }
            }
            .frame(width: Self.gutter, alignment: .leading)
            ForEach(0..<spec.days, id: \.self) { day in
                dayColumn(day, startHour: hours.start, hourCount: hourCount, isToday: day == today)
            }
        }
        .frame(height: CGFloat(hourCount) * Self.hourHeight)
        .padding(.top, 6)
        .padding(.trailing, 6)
    }

    private func dayColumn(_ day: Int, startHour: Int, hourCount: Int, isToday: Bool) -> some View {
        let p = theme.palette
        let blocks = spec.dayBlocks.indices.contains(day) ? spec.dayBlocks[day] : []
        return GeometryReader { geo in
            ZStack(alignment: .topLeading) {
                Rectangle().fill(isToday ? p.accent.opacity(0.05) : Color.clear)
                ForEach(0...hourCount, id: \.self) { h in
                    Rectangle()
                        .fill(p.rowBorder)
                        .frame(width: geo.size.width, height: 1)
                        .offset(y: CGFloat(h) * Self.hourHeight)
                }
                Rectangle().fill(p.rowBorder).frame(width: 1, height: geo.size.height)
                ForEach(blocks, id: \.self) { block in
                    let width = geo.size.width / CGFloat(max(1, block.columnCount))
                    let top = (block.startMinute / 60 - Double(startHour)) * Self.hourHeight
                    let height = max(16, (block.endMinute - block.startMinute) / 60 * Self.hourHeight)
                    blockView(spec.items[Int(block.itemIndex)])
                        .frame(width: max(8, width - 3), height: height - 2)
                        .offset(x: CGFloat(block.column) * width + 2, y: top + 1)
                }
            }
        }
        .frame(maxWidth: .infinity)
    }

    @ViewBuilder
    private func blockView(_ item: ChatWeekSpec.Item) -> some View {
        let p = theme.palette
        if item.isSuggestion {
            let added = state.strings("week.added").contains(item.id)
            Button {
                openSuggestion = item.id
            } label: {
                HStack(alignment: .top, spacing: 3) {
                    Image(systemName: added ? "checkmark" : "plus")
                        .font(.system(size: theme.pointSize(.micro), weight: .bold))
                    Text(item.title)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .lineLimit(3)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(p.accent)
                .padding(4)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(p.accent.opacity(added ? 0.22 : 0.04), in: RoundedRectangle(cornerRadius: 5))
                .overlay(
                    RoundedRectangle(cornerRadius: 5)
                        .strokeBorder(p.accent, style: StrokeStyle(lineWidth: 1.2, dash: added ? [] : [4, 3]))
                )
                .contentShape(RoundedRectangle(cornerRadius: 5))
            }
            .buttonStyle(.plain)
            .help("\(item.title), \(spec.timeRange(item))")
            .accessibilityLabel("Suggested: \(item.title), \(spec.timeRange(item))\(added ? ", added" : "")")
            .popover(isPresented: Binding(
                get: { openSuggestion == item.id },
                set: { if !$0, openSuggestion == item.id { openSuggestion = nil } }
            ), arrowEdge: .trailing) {
                suggestionPopover(item, added: added)
            }
        } else {
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(3)
            }
            .padding(4)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(p.secondaryText.opacity(0.16), in: RoundedRectangle(cornerRadius: 5))
            .overlay(RoundedRectangle(cornerRadius: 5).stroke(p.border))
            .help("\(item.title), \(spec.timeRange(item))")
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(item.title), \(spec.timeRange(item))")
        }
    }

    private func suggestionPopover(_ item: ChatWeekSpec.Item, added: Bool) -> some View {
        let p = theme.palette
        let adding = addingSuggestion == item.id
        return VStack(alignment: .leading, spacing: 8) {
            Text(item.title)
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
            Label(spec.timeRange(item), systemImage: "clock")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
            if let note = item.note {
                Text(note)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Button {
                add(item)
            } label: {
                if adding {
                    HStack(spacing: 4) {
                        ProgressView().controlSize(.mini)
                        Text("Adding…")
                    }
                } else {
                    Label(added ? "Added to calendar" : "Add to calendar", systemImage: added ? "checkmark" : "calendar.badge.plus")
                }
            }
            .buttonStyle(.vesper(.primary))
            .disabled(added || adding)
        }
        .padding(14)
        .frame(width: 260, alignment: .leading)
    }

    private func add(_ item: ChatWeekSpec.Item) {
        guard addingSuggestion == nil, let client = context.store.client else { return }
        state.set("week.adding", .string(item.id))
        Task {
            defer { state.set("week.adding", nil) }
            do {
                _ = try await client.send(CalendarAPI.createEvent(
                    title: item.title,
                    startAt: CalendarLogic.isoString(from: item.start),
                    endAt: CalendarLogic.isoString(from: item.end),
                    allDay: item.allDay,
                    notes: item.note,
                    timezone: spec.timeZoneID
                ))
                var added = state.strings("week.added")
                added.insert(item.id)
                state.setStrings("week.added", added)
                openSuggestion = nil
                context.showToast(ToastItemModel(id: "week.add.\(item.id)", title: "Added “\(item.title)” to your calendar", tone: .success))
            } catch {
                context.showToast(ToastItemModel(
                    id: "week.add.err",
                    title: (error as? APIError)?.userMessage ?? "Couldn’t add it to your calendar",
                    tone: .error
                ))
            }
        }
    }
}

// MARK: - workout

struct ChatWorkoutCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatWorkoutSpec
    let env: ChatRichBlockEnv

    private var state: ActState { ActState(env: env) }

    var body: some View {
        let done = state.strings("workout.done")
        let doneCount = spec.allSetIds().filter(done.contains).count
        ChatVizCard(
            icon: ChatRichBlockKind.workout.symbol,
            title: spec.title ?? ChatRichBlockKind.workout.displayName
        ) {
            Button {
                state.set("workout.done", nil)
                state.set("workout.rest", nil)
                state.set("workout.expanded", nil)
            } label: {
                Label("Reset", systemImage: "arrow.counterclockwise")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.palette.secondaryText)
            }
            .buttonStyle(.plain)
            .disabled(done.isEmpty)
            .help("Untick every set")
        } content: {
            VStack(alignment: .leading, spacing: 12) {
                progress(done: doneCount)
                ForEach(Array(spec.exercises.enumerated()), id: \.offset) { index, exercise in
                    exerciseView(index, exercise, done: done)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func progress(done: Int) -> some View {
        let p = theme.palette
        let total = max(1, Int(spec.totalSets()))
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        return HStack(spacing: 10) {
            Text("\(done) / \(spec.totalSets()) sets")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
                .monospacedDigit()
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(p.rowBorder)
                    Capsule().fill(doneColor).frame(width: geo.size.width * CGFloat(done) / CGFloat(total))
                }
            }
            .frame(height: 6)
            .animation(.easeOut(duration: 0.2), value: done)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(done) of \(spec.totalSets()) sets done")
    }

    @ViewBuilder
    private func exerciseView(_ index: Int, _ exercise: ChatWorkoutSpec.Exercise, done: Set<String>) -> some View {
        let p = theme.palette
        let ids = exercise.sets.indices.map { rbWorkoutSetId(exercise: Int64(index), set: Int64($0)) }
        let complete = ids.allSatisfy(done.contains)
        let expanded = state.strings("workout.expanded").contains(String(index))
        VStack(alignment: .leading, spacing: 6) {
            if complete && !expanded {
                Button {
                    state.toggle("workout.expanded", String(index))
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "checkmark.circle.fill")
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        Text(exercise.name)
                            .font(.system(size: theme.pointSize(.body), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                        Text(exercise.summary())
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        Image(systemName: "chevron.down")
                            .imageScale(.small)
                            .foregroundStyle(p.tertiaryText)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Show the sets")
                .accessibilityLabel("\(exercise.name), done. Show the sets")
            } else {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(exercise.name)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text(exercise.summary())
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                    Spacer(minLength: 4)
                    if complete {
                        Button {
                            state.toggle("workout.expanded", String(index))
                        } label: {
                            Image(systemName: "chevron.up").imageScale(.small).foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                        .help("Collapse")
                        .accessibilityLabel("Collapse \(exercise.name)")
                    }
                }
                if let note = exercise.note {
                    Text(note)
                        .font(.system(size: theme.pointSize(.small)))
                        .italic()
                        .foregroundStyle(p.tertiaryText)
                }
                FlowLayout(spacing: 6) {
                    ForEach(Array(ids.enumerated()), id: \.offset) { setIndex, id in
                        let on = done.contains(id)
                        Button {
                            tick(id, exercise: index, on: !on)
                        } label: {
                            ActChip(
                                label: exercise.chipLabel(setIndex: Int64(setIndex)),
                                symbol: on ? "checkmark" : nil,
                                isOn: on,
                                tint: theme.swiftUIColor("state-done", fallback: .green)
                            )
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("\(exercise.name), set \(setIndex + 1)")
                        .accessibilityValue(on ? "Done" : "Not done")
                        .help(on ? "Untick this set" : "Tick this set and start resting")
                    }
                }
            }
            if let end = state.date("workout.rest", String(index)) {
                ActCountdown(
                    label: "Rest",
                    end: end,
                    duration: TimeInterval(spec.restForExercise(index: Int64(index))),
                    onFinish: { state.setDate("workout.rest", String(index), nil) },
                    onSkip: { state.setDate("workout.rest", String(index), nil) }
                )
            }
        }
    }

    private func tick(_ id: String, exercise: Int, on: Bool) {
        state.toggle("workout.done", id)
        let rest = Int(spec.restForExercise(index: Int64(exercise)))
        if on && rest > 0 {
            state.setDate("workout.rest", String(exercise), Date().addingTimeInterval(TimeInterval(rest)))
        }
    }
}

// MARK: - recipe

struct ChatRecipeCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatRecipeSpec
    let env: ChatRichBlockEnv

    private var state: ActState { ActState(env: env) }
    private var servings: Int? {
        spec.servings.map { max(1, state.int("recipe.servings", default: Int($0))) }
    }

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.recipe.symbol,
            title: spec.title ?? ChatRichBlockKind.recipe.displayName
        ) {
            Button {
                context.copyToClipboard(spec.shoppingList(servings: servings.map(Int64.init)))
                context.showToast(ToastItemModel(id: "recipe.copy", title: "Copied shopping list", tone: .success))
            } label: {
                Label("Copy shopping list", systemImage: "doc.on.clipboard")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.palette.secondaryText)
            }
            .buttonStyle(.plain)
            .help("Copy the ingredients, scaled, as a markdown list")
        } content: {
            VStack(alignment: .leading, spacing: 14) {
                meta
                if !spec.tags.isEmpty {
                    FlowLayout(spacing: 6) {
                        ForEach(spec.tags, id: \.self) { ActChip(label: $0) }
                    }
                }
                ingredients
                steps
                if !spec.nutrition.isEmpty {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        ActSectionLabel(text: "Per serving")
                        Text(spec.nutritionLine())
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var meta: some View {
        let p = theme.palette
        return HStack(spacing: 14) {
            if let servings {
                HStack(spacing: 6) {
                    stepperButton("minus", label: "Fewer servings", disabled: servings <= 1) {
                        state.set("recipe.servings", .int(servings - 1))
                    }
                    Text("\(servings) \(servings == 1 ? "serving" : "servings")")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.text)
                        .monospacedDigit()
                    stepperButton("plus", label: "More servings", disabled: servings >= 99) {
                        state.set("recipe.servings", .int(servings + 1))
                    }
                }
            }
            if let prep = spec.prepMinutes { timeLabel("Prep", Int(prep)) }
            if let cook = spec.cookMinutes { timeLabel("Cook", Int(cook)) }
            if let total = spec.totalMinutes(), spec.prepMinutes != nil, spec.cookMinutes != nil { timeLabel("Total", Int(total)) }
            Spacer(minLength: 0)
        }
    }

    private func stepperButton(_ symbol: String, label: String, disabled: Bool, action: @escaping () -> Void) -> some View {
        let p = theme.palette
        return Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: theme.pointSize(.micro), weight: .bold))
                .foregroundStyle(disabled ? p.tertiaryText : p.text)
                .frame(width: 20, height: 20)
                .background(p.surface, in: Circle())
                .overlay(Circle().stroke(p.border))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .help(label)
        .accessibilityLabel(label)
    }

    private func timeLabel(_ name: String, _ minutes: Int) -> some View {
        HStack(spacing: 3) {
            Text(name).foregroundStyle(theme.palette.tertiaryText)
            Text(rbMinutesLabel(minutes: Int64(minutes))).foregroundStyle(theme.palette.secondaryText)
        }
        .font(.system(size: theme.pointSize(.small)))
    }

    private var ingredients: some View {
        let p = theme.palette
        let ticked = state.strings("recipe.ingredients")
        return VStack(alignment: .leading, spacing: 6) {
            ActSectionLabel(text: "Ingredients")
            ForEach(Array(spec.ingredients.enumerated()), id: \.offset) { index, ingredient in
                let on = ticked.contains(String(index))
                let line = spec.line(ingredient: ingredient, servings: servings.map(Int64.init))
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    ActTickBox(isOn: on, label: line) { state.toggle("recipe.ingredients", String(index)) }
                    Text(line)
                        .font(.system(size: theme.pointSize(.body)))
                        .foregroundStyle(on ? p.secondaryText : p.text)
                        .strikethrough(on, color: p.tertiaryText)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private var steps: some View {
        let p = theme.palette
        let ticked = state.strings("recipe.steps")
        return VStack(alignment: .leading, spacing: 8) {
            ActSectionLabel(text: "Steps")
            ForEach(Array(spec.steps.enumerated()), id: \.offset) { index, step in
                let key = String(index)
                let on = ticked.contains(key)
                VStack(alignment: .leading, spacing: 4) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        ActTickBox(isOn: on, label: "Step \(index + 1)") { state.toggle("recipe.steps", key) }
                        Text("\(index + 1).")
                            .font(.system(size: theme.pointSize(.body), weight: .semibold).monospacedDigit())
                            .foregroundStyle(p.tertiaryText)
                        Text(step.text)
                            .font(.system(size: theme.pointSize(.body)))
                            .foregroundStyle(on ? p.secondaryText : p.text)
                            .strikethrough(on, color: p.tertiaryText)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        if let seconds = step.timerSeconds(), state.date("recipe.timers", key) == nil {
                            Button {
                                state.setDate("recipe.timers", key, Date().addingTimeInterval(seconds))
                            } label: {
                                Label(rbMinutesLabel(minutes: Int64((seconds / 60).rounded())), systemImage: "timer")
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.accent)
                            }
                            .buttonStyle(.plain)
                            .help("Start a timer for this step")
                            .accessibilityLabel("Start a \(rbMinutesLabel(minutes: Int64((seconds / 60).rounded()))) timer for step \(index + 1)")
                        }
                    }
                    if let seconds = step.timerSeconds(), let end = state.date("recipe.timers", key) {
                        ActCountdown(
                            label: "Step \(index + 1)",
                            end: end,
                            duration: seconds,
                            onFinish: {
                                state.setDate("recipe.timers", key, nil)
                                var done = state.strings("recipe.steps")
                                done.insert(key)
                                state.setStrings("recipe.steps", done)
                            },
                            onSkip: { state.setDate("recipe.timers", key, nil) }
                        )
                        .padding(.leading, 28)
                    }
                }
            }
        }
    }
}

// MARK: - itinerary

struct ChatItineraryCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatItinerarySpec
    let env: ChatRichBlockEnv

    private var state: ActState { ActState(env: env) }

    var body: some View {
        let collapsed = state.strings("itinerary.collapsed")
        ChatVizCard(
            icon: ChatRichBlockKind.itinerary.symbol,
            title: spec.title ?? ChatRichBlockKind.itinerary.displayName,
            subtitle: "\(spec.days.count) \(spec.days.count == 1 ? "day" : "days")"
        ) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(spec.days.enumerated()), id: \.offset) { index, day in
                    if index > 0 { Rectangle().fill(theme.palette.rowBorder).frame(height: 1) }
                    daySection(index, day, isOpen: !collapsed.contains(String(index)))
                }
            }
        }
    }

    private func daySection(_ index: Int, _ day: ChatItinerarySpec.Day, isOpen: Bool) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 10) {
            Button {
                withAnimation(.easeOut(duration: 0.15)) { state.toggle("itinerary.collapsed", String(index)) }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "chevron.right")
                        .imageScale(.small)
                        .rotationEffect(.degrees(isOpen ? 90 : 0))
                        .foregroundStyle(p.tertiaryText)
                    Text(spec.heading(index: Int64(index)))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Spacer(minLength: 4)
                    Text("\(day.items.count) \(day.items.count == 1 ? "stop" : "stops")")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(spec.heading(index: Int64(index)))
            .accessibilityValue(isOpen ? "Expanded" : "Collapsed")
            .help(isOpen ? "Collapse this day" : "Expand this day")

            if isOpen {
                if !day.pinned().isEmpty {
                    ActDayMap(items: day.pinned())
                        .frame(height: 160)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(day.items.enumerated()), id: \.offset) { i, item in
                        itemRow(item, isLast: i == day.items.count - 1)
                    }
                }
            }
        }
        .padding(12)
    }

    private func itemRow(_ item: ChatItinerarySpec.Item, isLast: Bool) -> some View {
        let p = theme.palette
        return HStack(alignment: .top, spacing: 10) {
            Text(item.time ?? "")
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .frame(width: 48, alignment: .trailing)
                .padding(.top, 4)
            VStack(spacing: 0) {
                Image(systemName: item.kind.symbol)
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.accent)
                    .frame(width: 24, height: 24)
                    .background(p.accent.opacity(0.12), in: Circle())
                    .accessibilityLabel(item.kind.wireName())
                if !isLast {
                    Rectangle().fill(p.rowBorder).frame(width: 2).frame(maxHeight: .infinity)
                }
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(item.title)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                if let place = item.place {
                    Label(place, systemImage: "mappin.and.ellipse")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                if let note = item.note {
                    Text(note)
                        .font(.system(size: theme.pointSize(.small)))
                        .italic()
                        .foregroundStyle(p.tertiaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let code = item.confirmation {
                    Button {
                        context.copyToClipboard(code)
                        context.showToast(ToastItemModel(id: "itinerary.copy", title: "Copied \(code)", tone: .success))
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "doc.on.doc").imageScale(.small)
                            Text(code).font(.system(size: theme.pointSize(.mono), design: .monospaced))
                        }
                        .foregroundStyle(p.text)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 4))
                        .overlay(RoundedRectangle(cornerRadius: 4).stroke(p.border))
                    }
                    .buttonStyle(.plain)
                    .help("Copy confirmation code")
                    .accessibilityLabel("Copy confirmation \(code)")
                }
            }
            .padding(.bottom, isLast ? 0 : 12)
            Spacer(minLength: 0)
        }
    }
}

/// A day's pins in order, joined by a route line; the camera fits them.
struct ActDayMap: View {
    @Environment(\.vesperTheme) private var theme
    let items: [ChatItinerarySpec.Item]

    var body: some View {
        let coords = items.compactMap { item in
            item.coordinate().map { CLLocationCoordinate2D(latitude: $0.lat, longitude: $0.lon) }
        }
        Map(initialPosition: .automatic) {
            ForEach(Array(zip(items, coords).enumerated()), id: \.offset) { i, pair in
                Marker("\(i + 1). \(pair.0.title)", systemImage: pair.0.kind.symbol, coordinate: pair.1)
                    .tint(theme.palette.accent)
            }
            if coords.count > 1 {
                MapPolyline(coordinates: coords)
                    .stroke(theme.palette.accent.opacity(0.7), lineWidth: 3)
            }
        }
        .mapControls { MapCompass() }
    }
}
