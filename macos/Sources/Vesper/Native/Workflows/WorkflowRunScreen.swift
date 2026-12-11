import SwiftUI
import VesperCore

/// `/workflows/runs/:id`: live workflow run graph with image-count badges, human gate review panel
/// with inline artifact previews (Approve / Request changes / Reject), side-by-side Artifact Preview
/// inspector with zoom/Quick Look/copy/download, stop control, and selected step output/check detail.
struct WorkflowRunScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var selectedNodeId: String?
    @State private var selectedArtifactId: String?
    @State private var inspectorZoom: CGFloat = 1.0
    @State private var measuredArtifactSizes: [String: CGSize] = [:]
    @State private var viewport = NodeGraphViewport()
    @State private var gateNote = ""
    @State private var busy = false
    @State private var actionError: String?

    private var runId: String { context.match.params["id"] ?? "" }
    private var runRequest: APIRequest<API.WorkflowRun> { API.getWorkflowRun(id: runId) }

    private var runEntry: QueryEntry<API.WorkflowRun> {
        context.store.entry(runRequest)
    }

    var body: some View {
        Group {
            if let error = runEntry.error, runEntry.data == nil {
                QueryErrorView(message: error.userMessage) {
                    Task { _ = await context.store.refetch(runRequest) }
                }
            } else if let run = runEntry.data {
                runBody(run)
            } else {
                SkeletonBar(height: 320)
                    .padding(24)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: runId) {
            guard !runId.isEmpty else { return }
            context.store.observe(runRequest)
            context.store.load(runRequest)
        }
        .task(id: runEntry.data?.state) {
            guard let run = runEntry.data, WorkflowsLogic.runActive(run.state) else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled else { return }
                _ = await context.store.refetch(runRequest)
            }
        }
        .onDisappear {
            context.store.stopObserving(runRequest.key)
        }
    }

    @ViewBuilder
    private func runBody(_ run: API.WorkflowRun) -> some View {
        let p = theme.palette
        let progress = WorkflowsLogic.runProgress(for: run)
        let artifacts = WorkflowsLogic.runArtifacts(for: run)
        let statusMap = Dictionary(run.steps.map { ($0.nodeId, $0.state) }, uniquingKeysWith: { _, latest in latest })
        let imageCounts = WorkflowsLogic.imageCountByNodeId(for: run)
        let nodeBadges = Dictionary(uniqueKeysWithValues: imageCounts.map { key, count in
            (key, count == 1 ? "1 image" : "\(count) images")
        })
        let document = WorkflowsLogic.toNodeGraphDocument(
            graph: run.graph,
            selectedNodeId: selectedNodeId,
            stepStatusByNodeId: statusMap
        )
        let currentChrome = buildChrome(run, progress: progress, artifactCount: artifacts.count)
        let activeArtifact: API.WorkflowImage? = {
            if let sel = selectedArtifactId, let found = artifacts.first(where: { $0.id == sel }) {
                return found
            }
            return artifacts.first
        }()

        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if !run.input.isEmpty {
                    Text(run.input)
                        .vesperText(.body, theme)
                        .foregroundStyle(p.secondaryText)
                }

                if let err = actionError ?? (run.error.isEmpty ? nil : run.error) {
                    Text(err)
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)), in: RoundedRectangle(cornerRadius: 8))
                }

                NodeGraphCanvasView(
                    document: document,
                    viewport: $viewport,
                    interactive: false,
                    nodeBadgeById: nodeBadges,
                    onSelectNode: { nodeId in
                        selectedNodeId = nodeId
                        if let nodeId, let firstImg = artifacts.first(where: { $0.nodeId == nodeId }) {
                            selectedArtifactId = firstImg.id
                            inspectorZoom = 1.0
                        }
                    }
                )
                .frame(height: 240)
                .clipShape(RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))

                if let activeArtifact {
                    ViewThatFits(in: .horizontal) {
                        HStack(alignment: .top, spacing: 16) {
                            VStack(alignment: .leading, spacing: 16) {
                                lowerPrimaryColumn(run: run, progress: progress)
                            }
                            .frame(minWidth: 480, maxWidth: .infinity, alignment: .leading)

                            artifactInspectorCard(run: run, artifacts: artifacts, selected: activeArtifact)
                                .frame(width: 340)
                        }
                        VStack(alignment: .leading, spacing: 16) {
                            lowerPrimaryColumn(run: run, progress: progress)
                            artifactInspectorCard(run: run, artifacts: artifacts, selected: activeArtifact)
                        }
                    }
                } else {
                    lowerPrimaryColumn(run: run, progress: progress)
                }
            }
            .padding(24)
            .frame(maxWidth: 1120, alignment: .leading)
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.chrome = currentChrome
            context.onCommand = { handleCommand($0, run: run) }
        }
        .onChange(of: run.id) { _, _ in
            context.onCommand = { handleCommand($0, run: run) }
        }
        .onDisappear {
            context.onCommand = nil
        }
    }

    @ViewBuilder
    private func lowerPrimaryColumn(run: API.WorkflowRun, progress: WorkflowRunProgress) -> some View {
        if let gateNode = progress.waitingGateNode,
           let waitingStep = progress.waitingGateStep {
            gatePanel(run: run, progress: progress, gate: gateNode, step: waitingStep)
        }

        if let nodeId = selectedNodeId,
           let node = run.graph.nodes.first(where: { $0.id == nodeId }) {
            stepDetailCard(run: run, node: node)
        }
    }

    // MARK: - Gate Review Panel (Matches Mockup 2)

    private func gatePanel(
        run: API.WorkflowRun,
        progress: WorkflowRunProgress,
        gate: API.WorkflowNode,
        step: API.WorkflowStep
    ) -> some View {
        let p = theme.palette
        let human = theme.swiftUIColor("state-human", fallback: .orange)
        let humanBg = theme.swiftUIColor("pill-human-bg", fallback: human.opacity(0.16))
        let humanFg = theme.swiftUIColor("pill-human-fg", fallback: human)
        let approveFg = theme.swiftUIColor("approve-fg", fallback: Color.black)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let secondaryBorder = theme.swiftUIColor("btn-secondary-border", fallback: p.border)
        let panelBg = theme.swiftUIColor("bg-panel", fallback: p.background)
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.background)
        let blocked = theme.swiftUIColor("state-blocked", fallback: .red)
        let blockedBg = theme.swiftUIColor("pill-blocked-bg", fallback: blocked.opacity(0.14))
        let blockedFg = theme.swiftUIColor("pill-blocked-fg", fallback: blocked)

        let canChanges = WorkflowsLogic.canRequestChanges(gate: gate, attempt: step.attempt)
        let failedCheck = progress.failedGateCheck
        let sourceIds = WorkflowsLogic.gateSources(in: run.graph, gate: gate)
        let gateImgs = WorkflowsLogic.gateImages(run: run, gate: gate, step: step)
        let nextHint = progress.nextOnApproveTitle.map { "Next: \($0)" }

        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .center, spacing: 8) {
                Text(gate.title)
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
                Text("Attempt \(step.attempt)")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(humanFg)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(humanBg, in: Capsule())
                    .overlay(Capsule().stroke(human.opacity(0.55), lineWidth: 1))
            }

            if let prompt = gate.config.prompt, !prompt.isEmpty {
                Text(prompt)
                    .font(.system(size: 12))
                    .foregroundStyle(p.secondaryText)
            }

            if !gateImgs.isEmpty {
                WorkflowArtifactPreviewCardView(
                    run: run,
                    images: gateImgs,
                    headerTitle: "ARTIFACTS TO APPROVE",
                    passedCheckTitle: progress.passedGateCheckTitle,
                    failedCheckTitle: failedCheck?.title,
                    nextActionCaption: nextHint,
                    primaryPreviewLabel: "⤢ Inspect large",
                    thumbnailSize: CGSize(width: 194, height: 148),
                    onSelectImage: { img in
                        selectedArtifactId = img.id
                        inspectorZoom = 1.0
                    }
                )
            }

            ForEach(sourceIds, id: \.self) { srcId in
                if let srcStep = run.steps.first(where: { $0.nodeId == srcId }), !srcStep.output.isEmpty {
                    let srcTitle = run.graph.nodes.first(where: { $0.id == srcId })?.title ?? srcId
                    DisclosureGroup {
                        MarkdownView(markdown: srcStep.output)
                            .padding(.top, 6)
                    } label: {
                        HStack {
                            Text("\(srcTitle) output")
                                .font(.system(size: 12))
                                .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                            Spacer(minLength: 8)
                            if !srcStep.checkResult.isEmpty {
                                Text(srcStep.checkResult.capitalized)
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(
                                        srcStep.checkResult.lowercased() == "passed"
                                            ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                                            : blockedFg
                                    )
                            } else {
                                Text("\(srcStep.output.count) chars")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(sunken, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
                }
            }

            if let failedCheck {
                Text("\(failedCheck.title) didn\u{2019}t pass, so this can\u{2019}t be approved. Request changes or reject it.")
                    .vesperText(.small, theme)
                    .foregroundStyle(blockedFg)
            }

            if canChanges {
                TextField("Note for the re-run (required when requesting changes)…", text: $gateNote)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .foregroundStyle(p.text)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(panelBg, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(borderStrong, lineWidth: 1))
            }

            HStack(spacing: 10) {
                Button {
                    Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "approve") }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "checkmark")
                            .font(.system(size: 11, weight: .bold))
                        Text(busy ? "Working…" : "Approve")
                            .font(.system(size: 12.5, weight: .bold))
                    }
                    .foregroundStyle(approveFg)
                    .padding(.horizontal, 18)
                    .frame(height: 36)
                    .background(human, in: RoundedRectangle(cornerRadius: 8))
                }
                .buttonStyle(.plain)
                .opacity((busy || failedCheck != nil) ? 0.5 : 1)
                .disabled(busy || failedCheck != nil)

                if canChanges {
                    let noteEmpty = gateNote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    Button {
                        Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "changes") }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 11, weight: .semibold))
                            Text("Request changes")
                                .font(.system(size: 12.5, weight: .semibold))
                        }
                        .foregroundStyle(p.text)
                        .padding(.horizontal, 14)
                        .frame(height: 36)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(secondaryBorder, lineWidth: 1.2))
                    }
                    .buttonStyle(.plain)
                    .opacity((busy || noteEmpty) ? 0.5 : 1)
                    .disabled(busy || noteEmpty)
                }

                Spacer(minLength: 8)

                Button {
                    Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "reject") }
                } label: {
                    Text("Reject & stop")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(blockedFg)
                        .padding(.horizontal, 14)
                        .frame(height: 36)
                        .background(blockedBg, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(blocked.opacity(0.45), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .disabled(busy)
            }

            if let nextTitle = progress.nextOnApproveTitle {
                Text("Approving triggers \u{201C}\(nextTitle)\u{201D} and updates the parent chat live.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(18)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(human, lineWidth: 1.5))
    }

    // MARK: - Side-by-Side Artifact Preview Inspector (Matches Mockup 2 Right Column)

    private func artifactInspectorCard(
        run: API.WorkflowRun,
        artifacts: [API.WorkflowImage],
        selected: API.WorkflowImage
    ) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.background)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let subtleBorder = theme.swiftUIColor("border-subtle", fallback: p.border)
        let secondaryBg = theme.swiftUIColor("btn-secondary-bg", fallback: p.surface)
        let secondaryBorder = theme.swiftUIColor("btn-secondary-border", fallback: p.border)

        let selectedIndex = artifacts.firstIndex(where: { $0.id == selected.id }) ?? 0
        let contentPath = WorkflowsLogic.imageContentPath(runId: run.id, imageId: selected.id)
        let stepTitle = run.graph.nodes.first(where: { $0.id == selected.nodeId })?.title ?? selected.nodeId
        let formatLabel = WorkflowArtifactActions.shortFormatLabel(contentType: selected.contentType, filename: selected.filename)
        let sizeText = ChatCardDisplay.formattedFileSize(selected.sizeBytes)
        let dimsText = measuredArtifactSizes[selected.id].map { "\(Int($0.width)) × \(Int($0.height))" }
        let formatValue = [formatLabel, dimsText, sizeText].compactMap { $0 }.joined(separator: " · ")
        let libStatus = WorkflowsLogic.artifactLibraryStatus(run: run)
        let libColor: Color = switch libStatus.tone {
        case .done: theme.swiftUIColor("pill-done-fg", fallback: .green)
        case .human: theme.swiftUIColor("pill-human-fg", fallback: .orange)
        case .blocked, .danger: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .accent, .warning: p.accent
        case .neutral: p.secondaryText
        }

        return VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                Text("Artifact Preview")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(p.text)

                if artifacts.count > 1 {
                    HStack(spacing: 4) {
                        Button {
                            let prev = (selectedIndex - 1 + artifacts.count) % artifacts.count
                            selectedArtifactId = artifacts[prev].id
                            inspectorZoom = 1.0
                        } label: {
                            Image(systemName: "chevron.left").font(.system(size: 9.5, weight: .semibold))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.secondaryText)

                        Text("\(selectedIndex + 1)/\(artifacts.count)")
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)

                        Button {
                            let next = (selectedIndex + 1) % artifacts.count
                            selectedArtifactId = artifacts[next].id
                            inspectorZoom = 1.0
                        } label: {
                            Image(systemName: "chevron.right").font(.system(size: 9.5, weight: .semibold))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.secondaryText)
                    }
                }

                Spacer(minLength: 4)

                Button {
                    WorkflowArtifactActions.openQuickLook(
                        runId: run.id,
                        images: artifacts,
                        selectedIndex: selectedIndex,
                        context: context
                    )
                } label: {
                    Text("⤢ Fullscreen")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(secondaryBorder, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }

            // Zoomable Artifact Canvas
            ZStack(alignment: .bottomTrailing) {
                ScrollView([.horizontal, .vertical], showsIndicators: inspectorZoom > 1.0) {
                    AuthenticatedImageView(source: contentPath, maxPixel: 1400) { image, naturalSize in
                        image
                            .resizable()
                            .aspectRatio(contentMode: .fit)
                            .frame(
                                width: 308 * inspectorZoom,
                                height: 276 * inspectorZoom
                            )
                            .onAppear {
                                if naturalSize.width > 0 && naturalSize.height > 0 {
                                    measuredArtifactSizes[selected.id] = naturalSize
                                }
                            }
                    } placeholder: {
                        ProgressView()
                            .frame(width: 308, height: 276)
                    } failure: {
                        VStack(spacing: 6) {
                            Image(systemName: "photo")
                                .font(.system(size: 22))
                                .foregroundStyle(p.tertiaryText)
                            Text("Couldn\u{2019}t load image preview")
                                .font(.system(size: 11.5))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .frame(width: 308, height: 276)
                    }
                }
                .frame(width: 308, height: 276)
                .background(sunken)
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(borderStrong, lineWidth: 1))

                // Zoom Pill Control
                HStack(spacing: 8) {
                    Button {
                        inspectorZoom = max(0.5, inspectorZoom - 0.25)
                    } label: {
                        Text("−")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(p.text)
                    }
                    .buttonStyle(.plain)

                    Button {
                        inspectorZoom = 1.0
                    } label: {
                        Text("\(Int(round(inspectorZoom * 100)))%")
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(p.text)
                    }
                    .buttonStyle(.plain)

                    Button {
                        inspectorZoom = min(3.0, inspectorZoom + 0.25)
                    } label: {
                        Text("+")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(p.text)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 4)
                .background(p.background.opacity(0.86), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(borderStrong, lineWidth: 1))
                .padding(8)
            }

            // Key-Value Metadata Rows
            VStack(spacing: 0) {
                inspectorMetaRow(label: "Filename", value: selected.filename.isEmpty ? "Generated image" : selected.filename, valueWeight: .semibold, valueColor: p.text)
                Rectangle().fill(subtleBorder).frame(height: 1)
                inspectorMetaRow(label: "Step", value: "\(stepTitle) (attempt \(selected.attempt))", valueColor: theme.swiftUIColor("text-2", fallback: p.secondaryText))
                Rectangle().fill(subtleBorder).frame(height: 1)
                inspectorMetaRow(label: "Format", value: formatValue, valueColor: theme.swiftUIColor("text-2", fallback: p.secondaryText))
                Rectangle().fill(subtleBorder).frame(height: 1)
                inspectorMetaRow(label: "Library status", value: libStatus.label, valueWeight: .medium, valueColor: libColor)
            }

            // Bottom Action Row
            HStack(spacing: 10) {
                Button {
                    WorkflowArtifactActions.download(runId: run.id, image: selected, context: context)
                } label: {
                    Text("Save copy…")
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(p.text)
                        .frame(maxWidth: .infinity)
                        .frame(height: 32)
                        .background(secondaryBg, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(secondaryBorder, lineWidth: 1))
                }
                .buttonStyle(.plain)

                Button {
                    WorkflowArtifactActions.copyImage(runId: run.id, image: selected, context: context)
                } label: {
                    Text("Copy image")
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(p.text)
                        .frame(maxWidth: .infinity)
                        .frame(height: 32)
                        .background(secondaryBg, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(secondaryBorder, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border, lineWidth: 1))
    }

    private func inspectorMetaRow(
        label: String,
        value: String,
        valueWeight: Font.Weight = .regular,
        valueColor: Color
    ) -> some View {
        HStack(spacing: 8) {
            Text(label)
                .font(.system(size: 11))
                .foregroundStyle(theme.palette.tertiaryText)
            Spacer(minLength: 8)
            Text(value)
                .font(.system(size: 11.5, weight: valueWeight))
                .foregroundStyle(valueColor)
                .lineLimit(1)
        }
        .padding(.vertical, 8)
    }

    // MARK: - Selected Step Detail Card (Now Also Previews Step Images)

    private func stepDetailCard(run: API.WorkflowRun, node: API.WorkflowNode) -> some View {
        let step = run.steps.first(where: { $0.nodeId == node.id })
        let checks = run.checkAttempts.filter { $0.nodeId == node.id }
        let stepImages = step?.images ?? []

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(node.title).vesperText(.heading, theme)
                if let step {
                    Text("attempt \(step.attempt) · \(step.checkResult.isEmpty ? step.state.rawValue : step.checkResult)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                Spacer()
                if let agentRunId = step?.agentRunId, !agentRunId.isEmpty {
                    Button("Open run") {
                        context.navigate("/runs/\(agentRunId)")
                    }
                    .buttonStyle(.vesper(.outline))
                }
            }

            if let note = step?.note, !note.isEmpty {
                Text(note)
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }

            if !stepImages.isEmpty {
                WorkflowArtifactPreviewCardView(
                    run: run,
                    images: stepImages,
                    headerTitle: "STEP ARTIFACTS",
                    primaryPreviewLabel: "Quick Look",
                    thumbnailSize: CGSize(width: 184, height: 132),
                    onSelectImage: { img in
                        selectedArtifactId = img.id
                        inspectorZoom = 1.0
                    }
                )
            }

            if !checks.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(checks, id: \.attempt) { check in
                        DisclosureGroup("Attempt \(check.attempt) · \(check.result)") {
                            VStack(alignment: .leading, spacing: 6) {
                                if !check.note.isEmpty {
                                    Text(check.note).vesperText(.small, theme)
                                }
                                if !check.output.isEmpty {
                                    MarkdownView(markdown: check.output)
                                }
                            }
                            .padding(.top, 4)
                        }
                        .padding(8)
                        .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
                    }
                }
            }

            if step?.state == .skipped {
                HStack(spacing: 8) {
                    Image(systemName: "arrow.triangle.branch")
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text("Skipped because an upstream branch routed down another path.")
                        .vesperText(.body, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.palette.background, in: RoundedRectangle(cornerRadius: 8))
            } else if let output = step?.output, !output.isEmpty {
                MarkdownView(markdown: output)
            } else if stepImages.isEmpty {
                Text("No output yet.")
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
        .padding(16)
        .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border))
    }

    // MARK: - Mutations & Chrome

    private func decideGate(runId: String, nodeId: String, decision: String) async {
        busy = true
        actionError = nil
        defer { busy = false }
        let trimmed = gateNote.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let updated = try await context.store.mutate(
                API.decideWorkflowGate(
                    id: runId,
                    body: API.WorkflowGateDecision(decision: decision, nodeId: nodeId, note: trimmed.isEmpty ? nil : trimmed)
                ),
                invalidating: QueryInvalidation(resources: ["chats", "workflows", "workflow-runs"])
            )
            gateNote = ""
            context.store.setData(updated, for: runRequest)
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func stopRun(_ runId: String) async {
        busy = true
        actionError = nil
        defer { busy = false }
        do {
            let updated = try await context.store.mutate(
                API.stopWorkflowRun(id: runId),
                invalidating: QueryInvalidation(resources: ["chats", "workflows", "workflow-runs"])
            )
            context.store.setData(updated, for: runRequest)
        } catch {
            actionError = error.localizedDescription
        }
    }

    private func buildChrome(
        _ run: API.WorkflowRun,
        progress: WorkflowRunProgress,
        artifactCount: Int
    ) -> NativeChrome {
        var items: [ShellToolbarItem] = []
        if WorkflowsLogic.runActive(run.state) {
            items.append(ShellToolbarItem(id: "wfrun.stop", label: "Stop", icon: "pause", kind: .button, disabled: busy, showsLabel: true))
        }
        if !run.chatId.isEmpty {
            items.append(ShellToolbarItem(id: "wfrun.chat", label: "Open chat", icon: "msg", kind: .button, showsLabel: true))
        }
        let tabActivity: TabActivityStatus? = if run.state == .waiting {
            .needsAttention
        } else if WorkflowsLogic.runActive(run.state) {
            .running
        } else {
            nil
        }
        var subtitleParts = ["v\(run.version)"]
        if progress.totalCount > 0 {
            subtitleParts.append("Step \(progress.currentStepNumber) of \(progress.totalCount)")
        }
        if artifactCount > 0 {
            subtitleParts.append(artifactCount == 1 ? "1 artifact" : "\(artifactCount) artifacts")
        }
        subtitleParts.append(WorkflowsLogic.runStateLabel(run.state))
        return NativeChrome(
            title: run.name,
            subtitle: subtitleParts.joined(separator: " · "),
            toolbarItems: items,
            navigator: WorkflowsLogic.buildWorkflowRunNavModel(
                run: run,
                selectedNodeId: selectedNodeId,
                selectedArtifactId: selectedArtifactId
            ),
            tabActivity: tabActivity
        )
    }

    private func handleCommand(_ command: NativeCommand, run: API.WorkflowRun) {
        if case .toolbarAction(let itemId, _) = command {
            if itemId == "wfrun.stop" {
                Task { await stopRun(run.id) }
            } else if itemId == "wfrun.chat", !run.chatId.isEmpty {
                context.navigate("/chat/\(run.chatId)")
            }
            return
        }
        guard let action = WorkflowsLogic.workflowRunNavAction(for: command) else { return }
        switch action {
        case .back:
            context.navigate("/workflows")
        case .openWorkflow:
            if let wfId = run.workflowId, !wfId.isEmpty {
                context.navigate("/workflows/\(wfId)")
            }
        case .selectNode(let nodeId):
            selectedArtifactId = nil
            selectedNodeId = nodeId
        case .selectArtifact(let artifactId):
            selectedArtifactId = artifactId
            inspectorZoom = 1.0
        }
    }
}
