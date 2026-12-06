import SwiftUI
import VesperCore

// MARK: - Interactive and everyday rich block cards
//
// ask and quiz live here with the pieces every card in the group shares; week, workout, recipe
// and itinerary are in the `+Plans` file beside it.

// MARK: - Shared state and pieces

/// One card's interactive state in `ChatRichBlockStateStore`, with the shapes these cards keep:
/// sets of ticked keys, timer end dates and small objects.
@MainActor
struct ActState {
    let env: ChatRichBlockEnv
    private var store: ChatRichBlockStateStore { .shared }

    func value(_ field: String) -> JSONValue? { store.value(env, field) }
    func set(_ field: String, _ value: JSONValue?) { store.set(env, field, value) }

    func strings(_ field: String) -> Set<String> {
        guard case .array(let arr)? = value(field) else { return [] }
        return Set(arr.compactMap(\.stringValue))
    }

    func setStrings(_ field: String, _ members: Set<String>) {
        set(field, members.isEmpty ? nil : .array(members.sorted().map(JSONValue.string)))
    }

    func toggle(_ field: String, _ member: String) {
        var members = strings(field)
        if members.remove(member) == nil { members.insert(member) }
        setStrings(field, members)
    }

    func bool(_ field: String) -> Bool {
        if case .bool(let b)? = value(field) { return b }
        return false
    }

    func int(_ field: String, default fallback: Int) -> Int {
        if case .int(let n)? = value(field) { return n }
        return fallback
    }

    func object(_ field: String) -> [String: JSONValue] {
        if case .object(let o)? = value(field) { return o }
        return [:]
    }

    func setObject(_ field: String, _ obj: [String: JSONValue]) {
        set(field, obj.isEmpty ? nil : .object(obj))
    }

    /// A timer's end date, stored as seconds since 1970 under `key` in object `field`.
    func date(_ field: String, _ key: String) -> Date? {
        switch object(field)[key] {
        case .double(let t)?: Date(timeIntervalSince1970: t)
        case .int(let t)?: Date(timeIntervalSince1970: TimeInterval(t))
        default: nil
        }
    }

    func setDate(_ field: String, _ key: String, _ date: Date?) {
        var obj = object(field)
        obj[key] = date.map { .double($0.timeIntervalSince1970) }
        setObject(field, obj)
    }
}

/// A tick box that says what it ticks.
struct ActTickBox: View {
    @Environment(\.vesperTheme) private var theme
    let isOn: Bool
    let label: String
    let action: () -> Void

    var body: some View {
        let p = theme.palette
        Button(action: action) {
            Image(systemName: isOn ? "checkmark.square.fill" : "square")
                .font(.system(size: theme.pointSize(.body)))
                .foregroundStyle(isOn ? p.accent : p.tertiaryText)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityValue(isOn ? "Done" : "Not done")
        .help(isOn ? "Mark not done" : "Mark done")
    }
}

/// A countdown to `end`: a thin bar and m:ss, finishing through `onFinish` when it reaches zero.
/// It reads the clock rather than counting, so a rebuilt row picks up where it was.
struct ActCountdown: View {
    @Environment(\.vesperTheme) private var theme
    let label: String
    let end: Date
    let duration: TimeInterval
    let onFinish: @MainActor () -> Void
    let onSkip: @MainActor () -> Void

    var body: some View {
        let p = theme.palette
        let tint = theme.swiftUIColor("state-progress", fallback: .orange)
        TimelineView(.periodic(from: .now, by: 0.5)) { timeline in
            let left = ActClock.remaining(until: end, now: timeline.date)
            let done = ActClock.progress(until: end, duration: duration, now: timeline.date)
            HStack(spacing: 8) {
                Image(systemName: "timer")
                    .imageScale(.small)
                    .foregroundStyle(tint)
                Text(label)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        Capsule().fill(p.rowBorder)
                        Capsule().fill(tint).frame(width: geo.size.width * (1 - done))
                    }
                }
                .frame(height: 4)
                Text(ActClock.format(seconds: left))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.text)
                    .monospacedDigit()
                Button("Skip") { onSkip() }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.accent)
                    .help("Stop the timer")
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("\(label), \(ActClock.format(seconds: left)) left")
        }
        .task(id: end) {
            let left = end.timeIntervalSinceNow
            if left > 0 { try? await Task.sleep(for: .seconds(left)) }
            guard !Task.isCancelled else { return }
            onFinish()
        }
    }
}

/// A rounded chip: filled when selected.
struct ActChip: View {
    @Environment(\.vesperTheme) private var theme
    let label: String
    var symbol: String? = nil
    var shortcut: String? = nil
    var isOn: Bool = false
    var tint: Color? = nil

    var body: some View {
        let p = theme.palette
        let color = tint ?? p.accent
        HStack(spacing: 5) {
            if let shortcut {
                Text(shortcut)
                    .font(.system(size: max(9, theme.pointSize(.micro)), weight: .semibold, design: .monospaced))
                    .foregroundStyle(isOn ? color : p.tertiaryText)
                    .padding(.horizontal, 4)
                    .padding(.vertical, 1)
                    .background((isOn ? color : p.border).opacity(isOn ? 0.16 : 0.35), in: RoundedRectangle(cornerRadius: 4))
            }
            if let symbol {
                Image(systemName: symbol).imageScale(.small)
            }
            Text(label).lineLimit(1)
        }
        .font(.system(size: theme.pointSize(.small), weight: isOn ? .semibold : .regular))
        .foregroundStyle(isOn ? color : p.text)
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(isOn ? color.opacity(0.14) : p.surface, in: Capsule())
        .overlay(Capsule().stroke(isOn ? color : p.border))
        .contentShape(Capsule())
    }
}

/// A small uppercase section heading inside a card.
struct ActSectionLabel: View {
    @Environment(\.vesperTheme) private var theme
    let text: String

    var body: some View {
        Text(text)
            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
            .foregroundStyle(theme.palette.tertiaryText)
            .textCase(.uppercase)
    }
}

// MARK: - ask

struct ChatAskCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatAskSpec
    let env: ChatRichBlockEnv

    @State private var focusToken = UUID()
    @State private var activeFieldId: String? = nil
    @FocusState private var cardFocused: Bool
    @FocusState private var focusedTextFieldId: String?

    private var state: ActState { ActState(env: env) }

    var body: some View {
        let sentReply = state.value("ask.sent")?.stringValue
        let submitted = spec.submittedAnswers(nextMessageBody: env.nextMessageBody)
            ?? spec.submittedAnswers(nextMessageBody: sentReply)
        ChatVizCard(
            icon: ChatRichBlockKind.ask.symbol,
            title: spec.title ?? ChatRichBlockKind.ask.displayName,
            subtitle: submitted == nil ? nil : "Answered"
        ) {
            Group {
                if let submitted {
                    answered(submitted)
                } else {
                    form
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: Answered

    private func answered(_ values: [String: String]) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            ForEach(spec.fields) { field in
                VStack(alignment: .leading, spacing: 2) {
                    Text(field.label)
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Text(values[field.id] ?? "—")
                        .font(.system(size: theme.pointSize(.body)))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                }
            }
        }
    }

    // MARK: Form

    private var drafts: [String: ChatAskSpec.Answer] {
        var out: [String: ChatAskSpec.Answer] = [:]
        for field in spec.fields {
            if let json = state.value("ask.\(field.id)"), let answer = ChatAskSpec.Answer(json: json) {
                out[field.id] = answer
            }
        }
        return out
    }

    private func answer(_ field: ChatAskSpec.Field) -> ChatAskSpec.Answer? {
        state.value("ask.\(field.id)").flatMap(ChatAskSpec.Answer.init(json:)) ?? spec.initialAnswer(for: field)
    }

    /// Clearing stores an empty answer rather than removing the draft: without a draft the field
    /// falls back to its `default`, which would put a deselected pick or cleared date right back.
    private func setAnswer(_ field: ChatAskSpec.Field, _ answer: ChatAskSpec.Answer) {
        state.set("ask.\(field.id)", answer.json)
    }

    /// In the state store rather than @State, so a card rebuilt mid-send can't send twice.
    private var isSending: Bool { state.bool("ask.sending") }

    /// The card turns answered only once the reply is posted: a failed send keeps the form and
    /// its drafts so the person can try again.
    private func send(_ message: String) {
        state.set("ask.sending", .bool(true))
        Task {
            let error = await env.onSendReply(message)
            state.set("ask.sending", nil)
            if let error {
                context.showToast(ToastItemModel(id: "ask.send", title: error, tone: .error))
            } else {
                state.set("ask.sent", .string(message))
            }
        }
    }

    private var form: some View {
        let p = theme.palette
        let answers = spec.effectiveAnswers(drafts: drafts)
        let missing = spec.missingRequired(answers)
        let canSend = spec.canSend(answers)
        let selectableIds = spec.keyboardSelectableFieldIds
        let resolvedActiveFieldId = spec.resolveActiveFieldId(activeFieldId, answers: answers)
        let activeChoiceField = spec.fields.first { $0.id == resolvedActiveFieldId }
        return VStack(alignment: .leading, spacing: 14) {
            ForEach(spec.fields) { field in
                fieldRow(
                    field,
                    isActiveField: selectableIds.count > 1 && field.id == resolvedActiveFieldId,
                    showOptionShortcuts: field.id == resolvedActiveFieldId
                )
            }
            HStack(spacing: 10) {
                Button {
                    send(spec.replyMessage(answers: answers))
                } label: {
                    HStack(spacing: 6) {
                        Label(isSending ? "Sending…" : "Send", systemImage: "paperplane.fill")
                        if !isSending {
                            Text("⌘↩")
                                .font(.system(size: max(9.5, theme.pointSize(.micro)), weight: .medium, design: .monospaced))
                                .opacity(0.8)
                        }
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(env.isRunning || !canSend || isSending)
                .help(env.isRunning ? "Wait for the reply to finish" : "Send these answers as your reply (⌘↩)")

                Group {
                    if env.isRunning {
                        Text("You can send once the reply finishes.")
                    } else if !missing.isEmpty {
                        Text("Still needed: \(missing.joined(separator: ", "))")
                    } else if let activeChoiceField, (activeChoiceField.type == .single || activeChoiceField.type == .multi), !activeChoiceField.options.isEmpty {
                        let maxDigit = min(9, activeChoiceField.options.count)
                        Text(selectableIds.count > 1
                            ? "1–\(maxDigit) to pick · ↑↓ switch field · ⌘↩ send"
                            : "1–\(maxDigit) to pick · ⌘↩ send")
                    } else {
                        Text("⌘↩ to send")
                    }
                }
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(2)
            }
        }
        .focusable()
        .focused($cardFocused)
        .focusEffectDisabled()
        .onChange(of: cardFocused || focusedTextFieldId != nil) { _, focused in
            ChatInlineCardFocusRegistry.shared.setFocused(focused, id: focusToken)
        }
        .onDisappear {
            ChatInlineCardFocusRegistry.shared.setFocused(false, id: focusToken)
        }
        .onKeyPress(phases: .down) { press in
            if press.key == .return && press.modifiers.contains(.command) {
                guard !env.isRunning, canSend, !isSending else { return .ignored }
                send(spec.replyMessage(answers: answers))
                return .handled
            }
            guard focusedTextFieldId == nil, press.modifiers.isEmpty else { return .ignored }
            if let field = activeChoiceField,
               let nextAnswer = ChatAskSpec.applyingDigitKey(press.characters, to: field, current: answer(field)) {
                activeFieldId = field.id
                setAnswer(field, nextAnswer)
                return .handled
            }
            if press.key == .space, let field = activeChoiceField, field.type == .toggle {
                let currentBool: Bool = if case .toggle(let b)? = answer(field) { b } else { false }
                setAnswer(field, .toggle(!currentBool))
                return .handled
            }
            if selectableIds.count > 1 {
                if press.key == .downArrow, let next = spec.stepActiveFieldId(from: resolvedActiveFieldId, delta: 1, answers: answers) {
                    activeFieldId = next
                    return .handled
                }
                if press.key == .upArrow, let next = spec.stepActiveFieldId(from: resolvedActiveFieldId, delta: -1, answers: answers) {
                    activeFieldId = next
                    return .handled
                }
            }
            return .ignored
        }
    }

    private func fieldRow(_ field: ChatAskSpec.Field, isActiveField: Bool, showOptionShortcuts: Bool) -> some View {
        let p = theme.palette
        let current = answer(field)
        let problem = ChatAskSpec.problem(for: field, answer: current)
        return VStack(alignment: .leading, spacing: 6) {
            if field.type != .toggle {
                fieldLabel(field)
            }
            control(field, current: current, showOptionShortcuts: showOptionShortcuts)
            if let help = field.help {
                Text(help)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let problem, problem != "Required" {
                Text(problem)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(.leading, isActiveField ? 8 : 0)
        .overlay(alignment: .leading) {
            if isActiveField {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(p.accent.opacity(0.65))
                    .frame(width: 2.5)
            }
        }
        .contentShape(Rectangle())
        .onTapGesture {
            if spec.keyboardSelectableFieldIds.contains(field.id) {
                activeFieldId = field.id
                cardFocused = true
            }
        }
    }

    private func fieldLabel(_ field: ChatAskSpec.Field) -> some View {
        let p = theme.palette
        return HStack(spacing: 3) {
            Text(field.label)
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
            if field.required {
                Text("*")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .accessibilityLabel("required")
                    .help("Required")
            }
        }
    }

    @ViewBuilder
    private func control(_ field: ChatAskSpec.Field, current: ChatAskSpec.Answer?, showOptionShortcuts: Bool) -> some View {
        let p = theme.palette
        let picks: [String] = if case .choices(let c)? = current { c } else { [] }
        switch field.type {
        case .single where field.options.count > 5:
            Picker(field.label, selection: Binding(
                get: { picks.first ?? "" },
                set: {
                    activeFieldId = field.id
                    setAnswer(field, .choices($0.isEmpty ? [] : [$0]))
                }
            )) {
                Text("Choose…").tag("")
                ForEach(Array(field.options.enumerated()), id: \.offset) { idx, option in
                    let label = showOptionShortcuts && idx < 9 ? "\(idx + 1). \(option)" : option
                    Text(label).tag(option)
                }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .fixedSize()
        case .single, .multi:
            FlowLayout(spacing: 6) {
                ForEach(Array(field.options.enumerated()), id: \.offset) { idx, option in
                    let on = picks.contains(option)
                    Button {
                        activeFieldId = field.id
                        cardFocused = true
                        if field.type == .single {
                            setAnswer(field, .choices(on ? [] : [option]))
                        } else {
                            let next = on ? picks.filter { $0 != option } : field.options.filter { picks.contains($0) || $0 == option }
                            setAnswer(field, .choices(next))
                        }
                    } label: {
                        ActChip(
                            label: option,
                            symbol: field.type == .multi ? (on ? "checkmark" : "plus") : nil,
                            shortcut: showOptionShortcuts && idx < 9 ? "\(idx + 1)" : nil,
                            isOn: on
                        )
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(on ? .isSelected : [])
                }
            }
        case .text, .number:
            TextField(field.placeholder ?? (field.type == .number ? "Number" : ""), text: textBinding(field, current: current))
                .textFieldStyle(.roundedBorder)
                .focused($focusedTextFieldId, equals: field.id)
                .frame(maxWidth: field.type == .number ? 160 : .infinity)
        case .longtext:
            TextEditor(text: textBinding(field, current: current))
                .font(.system(size: theme.pointSize(.body)))
                .scrollContentBackground(.hidden)
                .focused($focusedTextFieldId, equals: field.id)
                .padding(4)
                .frame(minHeight: 60)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                .overlay(alignment: .topLeading) {
                    if case .text(let s)? = current, !s.isEmpty {
                        EmptyView()
                    } else if let placeholder = field.placeholder {
                        Text(placeholder)
                            .font(.system(size: theme.pointSize(.body)))
                            .foregroundStyle(p.tertiaryText)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 4)
                            .allowsHitTesting(false)
                    }
                }
        case .slider:
            let value: Double = if case .number(let n)? = current { n } else { field.sliderRange.lowerBound }
            HStack(spacing: 10) {
                Slider(
                    value: Binding(get: { value }, set: { setAnswer(field, .number($0)) }),
                    in: field.sliderRange,
                    step: field.sliderStep
                )
                .accessibilityLabel(field.label)
                Text(ActNumber.format(value))
                    .font(.system(size: theme.pointSize(.body), design: .monospaced))
                    .foregroundStyle(p.text)
                    .frame(minWidth: 44, alignment: .trailing)
            }
        case .date:
            dateControl(field, current: current)
        case .toggle:
            Toggle(isOn: Binding(
                get: { if case .toggle(let b)? = current { b } else { false } },
                set: { setAnswer(field, .toggle($0)) }
            )) {
                fieldLabel(field)
            }
            .toggleStyle(.switch)
        }
    }

    private func textBinding(_ field: ChatAskSpec.Field, current: ChatAskSpec.Answer?) -> Binding<String> {
        Binding(
            get: {
                switch current {
                case .text(let s)?: s
                case .number(let n)?: ActNumber.format(n, decimals: 6)
                default: ""
                }
            },
            set: { setAnswer(field, .text($0)) }
        )
    }

    @ViewBuilder
    private func dateControl(_ field: ChatAskSpec.Field, current: ChatAskSpec.Answer?) -> some View {
        let p = theme.palette
        if case .date(let s)? = current, let date = ChatAskSpec.date(from: s) {
            HStack(spacing: 8) {
                DatePicker(
                    field.label,
                    selection: Binding(get: { date }, set: { setAnswer(field, .date(ChatAskSpec.dateString(from: $0))) }),
                    displayedComponents: .date
                )
                .labelsHidden()
                .fixedSize()
                Button {
                    setAnswer(field, .date(""))
                } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(p.tertiaryText)
                }
                .buttonStyle(.plain)
                .help("Clear the date")
                .accessibilityLabel("Clear \(field.label)")
            }
        } else {
            Button {
                setAnswer(field, .date(ChatAskSpec.dateString(from: Date())))
            } label: {
                Label("Pick a date", systemImage: "calendar")
            }
            .buttonStyle(.vesper())
        }
    }
}

// MARK: - quiz

struct ChatQuizCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatQuizSpec
    let env: ChatRichBlockEnv

    @State private var shownAt = Date()
    @State private var focusToken = UUID()
    @FocusState private var focused: Bool

    private var state: ActState { ActState(env: env) }
    private var index: Int { min(spec.cards.count, max(0, state.int("quiz.index", default: 0))) }
    private var flipped: Bool { state.bool("quiz.flipped") }
    /// In the state store rather than @State, so a card rebuilt mid-save can't start a second
    /// save loop that creates the in-flight card twice.
    private var isAdding: Bool { state.bool("quiz.adding") }

    /// Ratings given so far, by card position.
    private var ratings: [Int: RetentionRating] {
        var out: [Int: RetentionRating] = [:]
        for (key, value) in state.object("quiz.ratings") {
            if let i = Int(key), case .int(let raw) = value, let r = RetentionRating(rawValue: raw) { out[i] = r }
        }
        return out
    }

    var body: some View {
        ChatVizCard(
            icon: ChatRichBlockKind.quiz.symbol,
            title: spec.title ?? ChatRichBlockKind.quiz.displayName,
            subtitle: spec.deck
        ) {
            addAction
        } content: {
            Group {
                if index >= spec.cards.count {
                    summary
                } else {
                    cardFace(spec.cards[index])
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .focusable()
        .focused($focused)
        .focusEffectDisabled()
        .onChange(of: focused) { _, isFocused in
            ChatInlineCardFocusRegistry.shared.setFocused(isFocused, id: focusToken)
        }
        .onDisappear {
            ChatInlineCardFocusRegistry.shared.setFocused(false, id: focusToken)
        }
        .onKeyPress(keys: [.space]) { _ in
            guard index < spec.cards.count, !flipped else { return .ignored }
            flip()
            return .handled
        }
        .onKeyPress(characters: CharacterSet(charactersIn: "1234")) { press in
            guard index < spec.cards.count, flipped,
                  let n = Int(press.characters), let rating = RetentionRating(rawValue: n)
            else { return .ignored }
            rate(rating)
            return .handled
        }
    }

    // MARK: Header

    @ViewBuilder
    private var addAction: some View {
        let unsaved = spec.unsavedCards.count
        if unsaved > 0 {
            let added = state.bool("quiz.added")
            Button {
                addCards()
            } label: {
                if isAdding {
                    HStack(spacing: 4) {
                        ProgressView().controlSize(.mini)
                        Text("Adding…")
                    }
                } else {
                    Label(
                        added ? "Added to \(spec.deckName)" : "Add \(unsaved) \(unsaved == 1 ? "card" : "cards") to \(spec.deckName)",
                        systemImage: added ? "checkmark" : "plus.rectangle.on.rectangle"
                    )
                }
            }
            .buttonStyle(.plain)
            .font(.system(size: theme.pointSize(.small)))
            .foregroundStyle(added ? theme.palette.tertiaryText : theme.palette.accent)
            .disabled(isAdding || added)
            .help(added ? "These cards are in your retention deck" : "Save these cards to review them on a schedule")
        }
    }

    // MARK: Card

    private func cardFace(_ card: ChatQuizSpec.Card) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(spec.progressLabel(index: index))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                if let last = state.value("quiz.last")?.stringValue {
                    Text(last)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
            VStack(alignment: .leading, spacing: 10) {
                MarkdownView(markdown: card.front, textStyle: .chat, chat: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if flipped {
                    Rectangle().fill(p.rowBorder).frame(height: 1)
                    MarkdownView(markdown: card.back, textStyle: .chat, chat: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .transition(.opacity.combined(with: .move(edge: .top)))
                }
            }
            .padding(12)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            if flipped {
                HStack(spacing: 6) {
                    ForEach(RetentionRating.allCases, id: \.self) { rating in
                        Button {
                            rate(rating)
                        } label: {
                            VStack(spacing: 1) {
                                Text(rating.label)
                                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                Text(rating.shortcut)
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .opacity(0.7)
                            }
                            .foregroundStyle(ratingColor(rating))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 6)
                            .background(ratingColor(rating).opacity(0.1), in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(ratingColor(rating).opacity(0.5)))
                        }
                        .buttonStyle(.plain)
                        .help("Rate \(rating.label) (\(rating.shortcut))")
                    }
                }
            } else {
                Button {
                    flip()
                } label: {
                    Label("Show answer", systemImage: "arrow.uturn.down")
                }
                .buttonStyle(.vesper(.primary))
                .help("Show the answer (Space)")
            }
        }
        .onAppear { shownAt = Date() }
    }

    /// A rating's label and tally color, readable as text.
    private func ratingColor(_ rating: RetentionRating) -> Color {
        switch rating {
        case .again: ChatVizPalette.toneTextColor("negative", theme: theme)
        case .hard: ChatVizPalette.toneTextColor("warning", theme: theme)
        case .good: ChatVizPalette.toneTextColor("positive", theme: theme)
        case .easy: theme.palette.accent
        }
    }

    // MARK: Summary

    private var summary: some View {
        let p = theme.palette
        let tally = ChatQuizSpec.tally(ratings.values)
        return VStack(alignment: .leading, spacing: 10) {
            Text("Done: \(spec.cards.count) \(spec.cards.count == 1 ? "card" : "cards")")
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
            HStack(spacing: 8) {
                ForEach(tally, id: \.rating) { entry in
                    VStack(spacing: 2) {
                        Text("\(entry.count)")
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold, design: .rounded))
                            .foregroundStyle(ratingColor(entry.rating))
                        Text(entry.rating.label)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 6)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
                    .accessibilityElement(children: .combine)
                }
            }
            if let last = state.value("quiz.last")?.stringValue {
                Text(last)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
            }
            Button {
                state.set("quiz.index", nil)
                state.set("quiz.flipped", nil)
                state.set("quiz.ratings", nil)
                state.set("quiz.last", nil)
                shownAt = Date()
            } label: {
                Label("Restart", systemImage: "arrow.counterclockwise")
            }
            .buttonStyle(.vesper())
        }
    }

    // MARK: Actions

    private func flip() {
        withAnimation(.easeOut(duration: 0.2)) { state.set("quiz.flipped", .bool(true)) }
        focused = true
    }

    private func rate(_ rating: RetentionRating) {
        let position = index
        guard spec.cards.indices.contains(position) else { return }
        let card = spec.cards[position]
        var recorded = state.object("quiz.ratings")
        recorded[String(position)] = .int(rating.rawValue)
        state.setObject("quiz.ratings", recorded)
        let durationMs = max(0, Int(Date().timeIntervalSince(shownAt) * 1000))
        withAnimation(.easeOut(duration: 0.15)) {
            state.set("quiz.flipped", nil)
            state.set("quiz.index", .int(position + 1))
        }
        shownAt = Date()
        guard let id = card.cardId else {
            state.set("quiz.last", .string("\(rating.label)"))
            return
        }
        guard let client = context.store.client else { return }
        Task {
            do {
                let result = try await client.send(ReaderRetentionAPI.reviewCard(id: id, rating: rating, durationMs: durationMs))
                let next = result.nextInterval.isEmpty ? "" : " · next in \(result.nextInterval)"
                state.set("quiz.last", .string("\(rating.label)\(next)"))
            } catch {
                context.showToast(ToastItemModel(
                    id: "quiz.review.err",
                    title: (error as? APIError)?.userMessage ?? "Couldn’t log that review",
                    tone: .error
                ))
            }
        }
    }

    private func addCards() {
        guard !isAdding, let client = context.store.client else { return }
        state.set("quiz.adding", .bool(true))
        let cards = spec.unsavedCards
        let deck = spec.deckName
        let source = spec.title ?? ""
        Task {
            var failure: String?
            // Cards saved by an earlier, interrupted attempt are skipped so a retry adds no duplicates.
            for (i, card) in cards.enumerated() where !state.strings("quiz.saved").contains(String(i)) {
                do {
                    _ = try await client.send(ReaderRetentionAPI.createCard(
                        CreateRetentionCardBody(deck: deck, front: card.front, back: card.back, sourceTitle: source)
                    ))
                    state.toggle("quiz.saved", String(i))
                } catch {
                    failure = (error as? APIError)?.userMessage ?? "Couldn’t add the cards"
                    break
                }
            }
            state.set("quiz.adding", nil)
            if let failure {
                context.showToast(ToastItemModel(id: "quiz.add.err", title: failure, tone: .error))
            } else {
                state.set("quiz.added", .bool(true))
                context.showToast(ToastItemModel(id: "quiz.add.ok", title: "Added \(cards.count) \(cards.count == 1 ? "card" : "cards") to \(deck)", tone: .success))
            }
        }
    }
}
