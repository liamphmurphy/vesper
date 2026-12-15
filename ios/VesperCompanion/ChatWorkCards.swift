import CryptoKit
import SwiftUI
import UIKit
import VesperCore

// MARK: - Workflow Run Card

/// A ```workflow-run card: the persona proposes running a saved workflow on some input. Starting it
/// goes through the chat's workflow endpoint like the desktop card; once it runs the card follows
/// the run's steps and opens the agent run behind the latest one.
struct ChatWorkflowRunCardView: View {
    let chatId: String
    let messageId: String
    let card: ChatWorkflowRunCard
    let client: APIClient?

    @State private var workflowName: String?
    @State private var run: API.WorkflowRun?
    @State private var starting = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "flowchart.fill")
                    .foregroundStyle(.purple)
                Text(workflowName ?? "Workflow")
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Spacer(minLength: 6)
                if let run {
                    let badge = ChatCardDisplay.stateBadge(for: run.state.rawValue)
                    ChatMediaBadge(label: badge.label, tone: badge.tone)
                }
            }

            if !card.input.isEmpty {
                Text(card.input)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(4)
            }

            if let run {
                let total = max(run.graph.nodes.count, run.steps.count)
                let done = run.steps.filter { $0.state == .done || $0.state == .skipped }.count
                if total > 0 {
                    ProgressView(value: Double(min(done, total)), total: Double(total)) {
                        Text("\(min(done, total)) of \(total) steps")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    .tint(.purple)
                }
                if !run.error.isEmpty {
                    Text(run.error)
                        .font(.caption)
                        .foregroundStyle(.red)
                }
            }

            HStack(spacing: 8) {
                if let run {
                    if let agentRunId = run.steps.last(where: { ($0.agentRunId ?? "").isEmpty == false })?.agentRunId {
                        Button {
                            AppRouter.shared.openRun(id: agentRunId)
                        } label: {
                            Label("Open Latest Step", systemImage: "arrow.up.forward.app")
                                .font(.caption.weight(.semibold))
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                } else {
                    Button {
                        start()
                    } label: {
                        Label(starting ? "Starting…" : "Start Workflow", systemImage: "play.fill")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.purple)
                    .controlSize(.small)
                    .disabled(starting || client == nil)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .task(id: card.workflowId) { await follow() }
    }

    /// Loads the workflow's name and its run, then keeps polling while the run is still going.
    private func follow() async {
        guard let client else { return }
        if workflowName == nil, let list = try? await client.send(API.listWorkflows()) {
            workflowName = list.workflows.first { $0.id.lowercased() == card.workflowId }?.name
        }
        while !Task.isCancelled {
            if let runs = try? await client.send(API.listChatWorkflowRuns(id: chatId)) {
                run = CompanionChatCardsLogic.matchingWorkflowRun(runs.runs, workflowID: card.workflowId, messageId: messageId)
            }
            guard let state = run?.state, state == .running || state == .waiting else { return }
            try? await Task.sleep(for: .seconds(4))
        }
    }

    private func start() {
        guard let client, !starting else { return }
        starting = true
        errorMessage = nil
        Task {
            do {
                run = try await client.send(API.startChatWorkflow(
                    id: chatId,
                    body: API.WorkflowRunStart(input: card.input, messageId: messageId, workflowId: card.workflowId)
                ))
                starting = false
                await follow()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                starting = false
            }
        }
    }
}

// MARK: - Research Plan Card

/// A ```research-plan card: the persona's proposed deep-research questions, started with the same
/// limits the desktop card uses.
struct ChatResearchPlanCardView: View {
    let chatId: String
    let messageId: String
    let plan: ChatResearchPlanCard
    let client: APIClient?

    @State private var starting = false
    @State private var started = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "doc.text.magnifyingglass")
                    .foregroundStyle(.teal)
                Text(plan.title.isEmpty ? "Research Plan" : plan.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                Spacer(minLength: 6)
            }
            HStack(spacing: 6) {
                if let length = plan.length {
                    ChatMediaBadge(label: ccChatResearchPlanLengthRaw(length: length).replacingOccurrences(of: "_", with: " ").capitalized, tone: .neutral)
                }
                if let tone = plan.tone {
                    ChatMediaBadge(label: ccChatResearchPlanToneRaw(tone: tone).capitalized, tone: .neutral)
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(plan.questions.enumerated()), id: \.offset) { idx, q in
                    HStack(alignment: .top, spacing: 6) {
                        Text("\(idx + 1).")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.tertiary)
                        Text(q.question)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }

            Button {
                start()
            } label: {
                Label(started ? "Research Started" : (starting ? "Starting…" : "Start Research"), systemImage: started ? "checkmark" : "play.fill")
                    .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(.teal)
            .controlSize(.small)
            .disabled(starting || started || client == nil)

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func start() {
        guard let client, !starting, !started else { return }
        starting = true
        errorMessage = nil
        Task {
            defer { starting = false }
            do {
                let body = API.ResearchStart(
                    maxMinutes: 15,
                    maxSources: 30,
                    messageId: messageId,
                    questions: plan.questions.map { API.ResearchStart.QuestionsItem(label: $0.label, question: $0.question) },
                    reportLength: plan.length.flatMap { API.ResearchReportLength(rawValue: ccChatResearchPlanLengthRaw(length: $0)) },
                    reportTone: plan.tone.flatMap { API.ResearchReportTone(rawValue: ccChatResearchPlanToneRaw(tone: $0)) },
                    title: plan.title
                )
                _ = try await client.send(API.startChatResearch(id: chatId, body: body))
                started = true
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Canvas Card

/// A ```canvas card: a document or diagram the persona drafted beside the chat. Text and SVG
/// canvases open in a reader; decks and designs need the Mac's editors.
struct ChatCanvasRefCardView: View {
    let chatId: String
    let canvasId: String
    let client: APIClient?

    @State private var showCanvas = false

    var body: some View {
        let summary = ChatMediaStore.shared.snapshot(chatId).canvases.first { $0.id == canvasId }
        Button {
            showCanvas = true
        } label: {
            HStack(spacing: 10) {
                Image(systemName: "rectangle.and.pencil.and.ellipsis")
                    .font(.title3)
                    .foregroundStyle(.indigo)
                VStack(alignment: .leading, spacing: 2) {
                    Text(summary.map { $0.title.isEmpty ? "Untitled canvas" : $0.title } ?? "Canvas")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(2)
                    Text(summary.map { ChatCardDisplay.canvasKindLabel($0.kind.rawValue) } ?? "Open canvas")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 6)
                Image(systemName: "chevron.right")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            }
            .padding(12)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        }
        .buttonStyle(.plain)
        .sheet(isPresented: $showCanvas) {
            ChatCanvasSheet(chatId: chatId, canvasId: canvasId, client: client)
        }
    }
}

private struct ChatCanvasSheet: View {
    let chatId: String
    let canvasId: String
    let client: APIClient?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    @State private var canvas: API.ChatCanvas?
    @State private var errorMessage: String?

    var body: some View {
        NavigationStack {
            Group {
                if let canvas {
                    content(canvas)
                } else if let errorMessage {
                    ContentUnavailableView("Couldn\u{2019}t open canvas", systemImage: "exclamationmark.triangle", description: Text(errorMessage))
                } else {
                    ProgressView()
                }
            }
            .navigationTitle(canvas.map { $0.title.isEmpty ? "Canvas" : $0.title } ?? "Canvas")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if let canvas, canvas.kind == .text {
                    ToolbarItem(placement: .topBarLeading) {
                        ShareLink(item: canvas.body) {
                            Image(systemName: "square.and.arrow.up")
                        }
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .task(id: canvasId) { await load() }
    }

    @ViewBuilder
    private func content(_ canvas: API.ChatCanvas) -> some View {
        switch canvas.kind {
        case .text:
            ScrollView {
                ChatRichMarkdownView(markdown: canvas.body)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
            }
        case .svg:
            let palette: VizPalette = colorScheme == .dark ? .dark : .light
            let themed = emSvgIsThemed(source: canvas.body)
            if let frame = ChatSVGNative.compile(ChatSVGNative.frameSource(canvas.body, palette: palette, themed: themed, step: nil)) {
                ScrollView {
                    NativeSVGView(document: frame.document, background: .white)
                        .padding()
                }
            } else {
                ContentUnavailableView(
                    "This diagram can\u{2019}t be drawn here",
                    systemImage: "scribble.variable",
                    description: Text("Open it in Vesper on your Mac.")
                )
            }
        default:
            ContentUnavailableView(
                ChatCardDisplay.canvasKindLabel(canvas.kind.rawValue),
                systemImage: "macbook",
                description: Text("Slides and designs open in their editors in Vesper on your Mac.")
            )
        }
    }

    private func load() async {
        guard let client else {
            errorMessage = "Not connected to your Mac."
            return
        }
        do {
            canvas = try await client.send(API.getChatCanvas(id: chatId, canvasId: canvasId))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Mockup Review Card

/// A ```mockup card: the version a persona made with create_mockup, drawn natively and reviewed in
/// place. A decision sends a snapshot of the drawing that was looked at, as the desktop does, so
/// the review records what was approved.
struct ChatMockupReviewCardView: View {
    let source: String
    let client: APIClient?

    @State private var artifact: API.Artifact?
    @State private var drawing: ChatSVGFrame?
    @State private var drawnSource: String?
    @State private var drawFailed = false
    @State private var loadError: String?
    @State private var note = ""
    @State private var deciding = false
    @State private var reviewError: String?
    @State private var reconsidering = false
    @State private var showFullscreen = false

    var body: some View {
        if let card = emMockupParse(body: source) {
            loaded(card)
        } else {
            VStack(alignment: .leading, spacing: 6) {
                Label("Mockup", systemImage: "rectangle.dashed")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text("This mockup card doesn\u{2019}t name a mockup version.")
                    .font(.caption)
                    .foregroundStyle(.red)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(10)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        }
    }

    private func loaded(_ card: ChatMockupCard) -> some View {
        let standing = artifact.map { a in
            ChatMockupCard.standing(
                cardVersionID: card.versionID,
                currentVersionID: a.currentVersion.id,
                versions: a.versions.map { (id: $0.id, label: $0.label, review: $0.review?.state.rawValue) }
            )
        }
        let title = card.title.isEmpty ? (artifact?.title ?? "Mockup") : card.title

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "rectangle.dashed")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(title)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 6)
                if let standing {
                    switch standing {
                    case .current(let label, let review):
                        Text(label).font(.caption2.monospaced()).foregroundStyle(.secondary)
                        ChatMediaBadge(label: review.pill.label, tone: Tone(rawValue: review.pill.tone == "review" ? "accent" : review.pill.tone) ?? .neutral)
                    case .superseded(let label, let currentLabel):
                        Text(label).font(.caption2.monospaced()).foregroundStyle(.secondary)
                        ChatMediaBadge(label: currentLabel.isEmpty ? "Superseded" : "Superseded by \(currentLabel)", tone: .neutral)
                    case .missing:
                        EmptyView()
                    }
                }
                if drawing != nil {
                    Button {
                        showFullscreen = true
                    } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right")
                            .font(.caption)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .accessibilityLabel("Show mockup full screen")
                }
            }

            if let drawing {
                NativeSVGView(document: drawing.document, background: .white)
                    .frame(minHeight: 140, maxHeight: 360)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .onTapGesture { showFullscreen = true }
            } else if drawFailed {
                Text("This mockup couldn\u{2019}t be drawn here. Open it in Vesper on your Mac.")
                    .font(.caption)
                    .foregroundStyle(.red)
            } else if let loadError {
                Text(loadError)
                    .font(.caption)
                    .foregroundStyle(.red)
            } else {
                ProgressView()
                    .frame(maxWidth: .infinity, minHeight: 120)
            }

            if let artifact, let standing {
                reviewBar(card, artifact: artifact, standing: standing)
            }
        }
        .padding(10)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .task(id: card.versionID) { await load(card) }
        .sheet(isPresented: $showFullscreen) {
            if let drawing {
                NavigationStack {
                    ScrollView([.horizontal, .vertical]) {
                        NativeSVGView(document: drawing.document, background: .white)
                            .frame(width: drawing.document.intrinsicSize.width)
                            .padding()
                    }
                    .navigationTitle(title)
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .topBarTrailing) {
                            Button("Done") { showFullscreen = false }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func reviewBar(_ card: ChatMockupCard, artifact: API.Artifact, standing: ChatMockupCard.Standing) -> some View {
        switch standing {
        case .current(let label, let review) where review.isDecided && !reconsidering:
            let version = artifact.versions.first { $0.id == card.versionID }
            let approved = review == .approved
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: approved ? "checkmark.circle.fill" : "exclamationmark.bubble.fill")
                    .foregroundStyle(approved ? .green : .orange)
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(approved ? "Approved" : "Changes requested on") \(label)\(version?.review?.reviewedBy.map { " by \($0.name)" } ?? "")")
                        .font(.caption)
                    if let reviewNote = version?.review?.note, !reviewNote.isEmpty {
                        Text(reviewNote)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 6)
                Button("Change") { reconsidering = true }
                    .font(.caption)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        case .current:
            VStack(alignment: .leading, spacing: 6) {
                TextField("Note for the persona (needed to request changes)", text: $note, axis: .vertical)
                    .lineLimit(1...4)
                    .font(.caption)
                    .textFieldStyle(.roundedBorder)
                    .disabled(deciding)
                HStack(spacing: 8) {
                    if reconsidering {
                        Button("Cancel") { reconsidering = false }
                            .buttonStyle(.bordered)
                            .disabled(deciding)
                    }
                    Spacer(minLength: 6)
                    Button("Request Changes") { Task { await decide(card, .changesRequested) } }
                        .buttonStyle(.bordered)
                        .disabled(deciding || !emMockupCanSend(changesRequested: true, note: note))
                    Button("Approve") { Task { await decide(card, .approved) } }
                        .buttonStyle(.borderedProminent)
                        .tint(.green)
                        .disabled(deciding || (drawing == nil && !drawFailed))
                }
                .font(.caption.weight(.semibold))
                .controlSize(.small)
                if let reviewError {
                    Text(reviewError)
                        .font(.caption2)
                        .foregroundStyle(.red)
                }
            }
        case .superseded(_, let currentLabel):
            Text("A newer version\(currentLabel.isEmpty ? "" : " (\(currentLabel))") exists, so this one can\u{2019}t be reviewed here.")
                .font(.caption)
                .foregroundStyle(.secondary)
        case .missing:
            Text("This version isn\u{2019}t one of the mockup\u{2019}s.")
                .font(.caption)
                .foregroundStyle(.red)
        }
    }

    private func load(_ card: ChatMockupCard) async {
        guard let client else {
            loadError = "Not connected to your Mac."
            return
        }
        do {
            artifact = try await client.send(API.getArtifact(id: card.artifactID))
        } catch {
            loadError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        guard drawnSource == nil else { return }
        let path = shWsArtifactContentPath(artifactId: card.artifactID, versionId: card.versionID)
        guard let data = try? await client.fetchRaw(path, timeout: 60),
              let fetched = String(data: data, encoding: .utf8), !fetched.isEmpty else {
            if !Task.isCancelled { drawFailed = true }
            return
        }
        if let frame = ChatSVGNative.compile(fetched) {
            drawing = frame
            drawnSource = fetched
        } else {
            drawFailed = true
        }
    }

    private func decide(_ card: ChatMockupCard, _ decision: API.ReviewArtifactVersionBody.Decision) async {
        guard let client, !deciding else { return }
        deciding = true
        reviewError = nil
        defer { deciding = false }
        var snapshot: API.ReviewArtifactVersionBody.Snapshot?
        if let drawing, let drawnSource,
           let png = MockupSVGRenderer.pngData(drawing.document, scale: 2, background: CGColor(gray: 1, alpha: 1)) {
            snapshot = API.ReviewArtifactVersionBody.Snapshot(
                pngBase64: png.base64EncodedString(),
                renderer: MockupSVGRenderer.identifier,
                sourceSha256: SHA256.hash(data: Data(drawnSource.utf8)).map { String(format: "%02x", $0) }.joined()
            )
        }
        let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            artifact = try await client.send(API.reviewArtifactVersion(
                id: card.artifactID,
                versionId: card.versionID,
                body: API.ReviewArtifactVersionBody(decision: decision, note: trimmed.isEmpty ? nil : trimmed, pins: nil, snapshot: snapshot)
            ))
            note = ""
            reconsidering = false
        } catch {
            reviewError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
