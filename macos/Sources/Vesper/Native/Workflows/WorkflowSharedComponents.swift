import AppKit
import SwiftUI
import VesperCore

// MARK: - Artifact Actions (Quick Look, Download, Copy)

enum WorkflowArtifactActions {
    @MainActor
    static func openQuickLook(
        runId: String,
        images: [API.WorkflowImage],
        selectedIndex: Int = 0,
        context: NativeScreenContext
    ) {
        guard !images.isEmpty else { return }
        let items = images.map { img in
            let path = WorkflowsLogic.imageContentPath(runId: runId, imageId: img.id)
            let resolved = context.resolvedURL(path)?.absoluteString ?? path
            let title = img.filename.isEmpty ? "Workflow artifact" : img.filename
            return QuickLookItem(
                url: resolved,
                title: title,
                filename: img.filename.isEmpty ? nil : img.filename,
                contentType: img.contentType
            )
        }
        let clamped = max(0, min(selectedIndex, items.count - 1))
        context.showQuickLook(items, index: clamped)
    }

    @MainActor
    static func download(runId: String, image: API.WorkflowImage, context: NativeScreenContext) {
        let path = WorkflowsLogic.imageContentPath(runId: runId, imageId: image.id)
        let filename = image.filename.isEmpty ? "workflow-image.png" : image.filename
        LibraryFiles.saveCopy(
            path: path,
            filename: filename,
            contentType: image.contentType,
            client: context.store.client,
            context: context
        )
    }

    @MainActor
    static func copyImage(runId: String, image: API.WorkflowImage, context: NativeScreenContext) {
        let path = WorkflowsLogic.imageContentPath(runId: runId, imageId: image.id)
        let client = context.store.client
        Task { @MainActor in
            guard let img = await LibraryImages.shared.image(path: path, maxPixel: nil, client: client) else {
                context.showToast(ToastItemModel(
                    id: "workflow.copy.fail.\(image.id)",
                    title: "Couldn\u{2019}t copy image",
                    tone: .error
                ))
                return
            }
            let pb = NSPasteboard.general
            pb.clearContents()
            pb.writeObjects([img])
            context.showToast(ToastItemModel(
                id: "workflow.copy.ok.\(image.id)",
                title: "Copied image to clipboard",
                tone: .success
            ))
        }
    }

    static func shortFormatLabel(contentType: String, filename: String) -> String {
        let ext = (filename as NSString).pathExtension.trimmingCharacters(in: .whitespacesAndNewlines)
        if !ext.isEmpty { return ext.uppercased() }
        if let slash = contentType.split(separator: "/").last {
            return String(slash).uppercased()
        }
        return "IMG"
    }
}

// MARK: - Status Pill (Matches Mockup 1 & 2)

struct WorkflowStatusPill: View {
    @Environment(\.vesperTheme) private var theme

    let state: API.WorkflowRun.State
    var labelOverride: String? = nil

    private var spec: (label: String, dot: Color, fg: Color, bg: Color, border: Color) {
        switch state {
        case .waiting:
            let accent = theme.swiftUIColor("state-human", fallback: .orange)
            return (
                labelOverride ?? "Waiting for approval",
                accent,
                theme.swiftUIColor("pill-human-fg", fallback: accent),
                theme.swiftUIColor("pill-human-bg", fallback: accent.opacity(0.16)),
                accent.opacity(0.6)
            )
        case .running:
            let gold = theme.swiftUIColor("state-progress", fallback: .yellow)
            return (
                labelOverride ?? "Running",
                gold,
                gold,
                gold.opacity(0.14),
                gold.opacity(0.45)
            )
        case .done:
            let green = theme.swiftUIColor("state-done", fallback: .green)
            return (
                labelOverride ?? "Done",
                green,
                theme.swiftUIColor("pill-done-fg", fallback: green),
                theme.swiftUIColor("pill-done-bg", fallback: green.opacity(0.14)),
                green.opacity(0.45)
            )
        case .failed:
            let red = theme.swiftUIColor("state-blocked", fallback: .red)
            return (
                labelOverride ?? "Failed",
                red,
                theme.swiftUIColor("pill-blocked-fg", fallback: red),
                theme.swiftUIColor("pill-blocked-bg", fallback: red.opacity(0.14)),
                red.opacity(0.45)
            )
        case .stopped:
            return (
                labelOverride ?? "Stopped",
                theme.palette.tertiaryText,
                theme.swiftUIColor("pill-neutral-fg", fallback: theme.palette.secondaryText),
                theme.swiftUIColor("pill-neutral-bg", fallback: theme.palette.surface),
                theme.palette.border
            )
        default:
            return (
                labelOverride ?? state.rawValue.capitalized,
                theme.palette.tertiaryText,
                theme.swiftUIColor("pill-neutral-fg", fallback: theme.palette.secondaryText),
                theme.swiftUIColor("pill-neutral-bg", fallback: theme.palette.surface),
                theme.palette.border
            )
        }
    }

    var body: some View {
        let s = spec
        HStack(spacing: 6) {
            Circle()
                .fill(s.dot)
                .frame(width: 7, height: 7)
            Text(s.label)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(s.fg)
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
        .background(s.bg, in: Capsule())
        .overlay(Capsule().stroke(s.border, lineWidth: 1))
    }
}

// MARK: - Segmented Mini Progress Bar (Pinned Banner)

struct WorkflowSegmentedProgressBar: View {
    @Environment(\.vesperTheme) private var theme

    let items: [WorkflowStepperItem]

    var body: some View {
        let track = theme.swiftUIColor("track", fallback: theme.palette.border)
        let done = theme.swiftUIColor("state-done", fallback: .green)
        let human = theme.swiftUIColor("state-human", fallback: .orange)
        let progress = theme.swiftUIColor("state-progress", fallback: .yellow)
        let blocked = theme.swiftUIColor("state-blocked", fallback: .red)

        HStack(spacing: 4) {
            ForEach(items) { item in
                let fill: Color = switch item.state {
                case .done, .skipped: done
                case .waiting: human
                case .running: progress
                case .failed: blocked
                case .pending: track
                }
                RoundedRectangle(cornerRadius: 3)
                    .fill(fill)
                    .frame(width: 22, height: 8)
            }
        }
    }
}

// MARK: - Horizontal Stepper Rail (Running & Approval Gate Cards)

struct WorkflowHorizontalStepperView: View {
    @Environment(\.vesperTheme) private var theme

    let items: [WorkflowStepperItem]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(Array(items.enumerated()), id: \.element.id) { idx, item in
                    stepNode(item)
                    if idx + 1 < items.count {
                        connector(from: item, to: items[idx + 1])
                    }
                }
            }
            .padding(.vertical, 2)
        }
    }

    @ViewBuilder
    private func stepNode(_ item: WorkflowStepperItem) -> some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)
        let doneBg = theme.swiftUIColor("pill-done-bg", fallback: done.opacity(0.14))
        let doneFg = theme.swiftUIColor("pill-done-fg", fallback: done)
        let human = theme.swiftUIColor("state-human", fallback: .orange)
        let humanBg = theme.swiftUIColor("pill-human-bg", fallback: human.opacity(0.16))
        let humanFg = theme.swiftUIColor("pill-human-fg", fallback: human)
        let progress = theme.swiftUIColor("state-progress", fallback: .yellow)
        let blocked = theme.swiftUIColor("state-blocked", fallback: .red)
        let blockedBg = theme.swiftUIColor("pill-blocked-bg", fallback: blocked.opacity(0.14))
        let blockedFg = theme.swiftUIColor("pill-blocked-fg", fallback: blocked)
        let unassigned = theme.swiftUIColor("unassigned", fallback: p.tertiaryText)

        switch item.state {
        case .waiting:
            HStack(spacing: 6) {
                Circle()
                    .fill(human)
                    .frame(width: 8, height: 8)
                Text(item.node.title)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(humanFg)
                    .lineLimit(1)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(humanBg, in: Capsule())
            .overlay(Capsule().stroke(human, lineWidth: 1.2))

        case .running:
            HStack(spacing: 6) {
                ZStack {
                    Circle()
                        .fill(progress.opacity(0.18))
                        .frame(width: 19, height: 19)
                    Circle()
                        .fill(progress.opacity(0.14))
                        .frame(width: 12, height: 12)
                        .overlay(Circle().stroke(progress, lineWidth: 1.8))
                    Circle()
                        .fill(progress)
                        .frame(width: 4.5, height: 4.5)
                }
                Text(item.node.title)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
            }

        case .done:
            HStack(spacing: 6) {
                ZStack {
                    Circle()
                        .fill(doneBg)
                        .frame(width: 14, height: 14)
                        .overlay(Circle().stroke(done, lineWidth: 1.5))
                    Image(systemName: "checkmark")
                        .font(.system(size: 7.5, weight: .bold))
                        .foregroundStyle(doneFg)
                }
                Text(item.node.title)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
            }

        case .failed:
            HStack(spacing: 6) {
                ZStack {
                    Circle()
                        .fill(blockedBg)
                        .frame(width: 14, height: 14)
                        .overlay(Circle().stroke(blocked, lineWidth: 1.5))
                    Image(systemName: "xmark")
                        .font(.system(size: 7.5, weight: .bold))
                        .foregroundStyle(blockedFg)
                }
                Text(item.node.title)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(blockedFg)
                    .lineLimit(1)
            }

        case .skipped:
            HStack(spacing: 6) {
                Circle()
                    .fill(p.surface)
                    .frame(width: 12, height: 12)
                    .overlay(Circle().stroke(unassigned, style: StrokeStyle(lineWidth: 1.4, dash: [2, 2])))
                Text(item.node.title)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
                    .strikethrough()
                    .lineLimit(1)
            }

        case .pending:
            HStack(spacing: 6) {
                Circle()
                    .fill(p.surface)
                    .frame(width: 12, height: 12)
                    .overlay(Circle().stroke(unassigned, lineWidth: 1.5))
                Text(item.node.title)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }
        }
    }

    private func connector(from: WorkflowStepperItem, to: WorkflowStepperItem) -> some View {
        let done = theme.swiftUIColor("state-done", fallback: .green)
        let human = theme.swiftUIColor("state-human", fallback: .orange)
        let muted = theme.swiftUIColor("border-strong", fallback: theme.palette.border)

        let (color, dashed): (Color, Bool) = {
            if from.state == .done && to.state == .waiting {
                return (human, false)
            }
            if from.state == .done && (to.state == .done || to.state == .running || to.state == .failed) {
                return (done, false)
            }
            if from.state == .waiting || from.state == .running {
                return (muted, true)
            }
            return (muted, false)
        }()

        return Rectangle()
            .fill(.clear)
            .frame(width: 26, height: 2)
            .overlay {
                Path { path in
                    path.move(to: CGPoint(x: 0, y: 1))
                    path.addLine(to: CGPoint(x: 26, y: 1))
                }
                .stroke(
                    color,
                    style: StrokeStyle(lineWidth: 2, dash: dashed ? [4, 3] : [])
                )
            }
            .padding(.horizontal, 6)
    }
}

// MARK: - Inline Artifact Preview Card (Chat Gate & Run Screen Gate)

struct WorkflowArtifactPreviewCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let run: API.WorkflowRun
    let images: [API.WorkflowImage]
    var headerTitle: String = "GENERATED ARTIFACTS"
    var passedCheckTitle: String? = nil
    var failedCheckTitle: String? = nil
    var upstreamSummaryTitle: String? = nil
    var upstreamSummaryText: String? = nil
    var nextActionCaption: String? = nil
    var primaryPreviewLabel: String = "Quick Look"
    var thumbnailSize: CGSize = CGSize(width: 224, height: 158)
    var onSelectImage: ((API.WorkflowImage) -> Void)? = nil

    @State private var selectedIndex = 0
    @State private var showSummaryExpanded = true
    @State private var measuredPixels: [String: CGSize] = [:]

    private var activeImage: API.WorkflowImage? {
        guard !images.isEmpty else { return nil }
        let idx = max(0, min(selectedIndex, images.count - 1))
        return images[idx]
    }

    var body: some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let secondaryBg = theme.swiftUIColor("btn-secondary-bg", fallback: p.surface)
        let secondaryBorder = theme.swiftUIColor("btn-secondary-border", fallback: p.border)

        if let img = activeImage {
            let contentPath = WorkflowsLogic.imageContentPath(runId: run.id, imageId: img.id)
            let producerTitle = run.graph.nodes.first(where: { $0.id == img.nodeId })?.title ?? img.nodeId
            let dimsLabel: String? = measuredPixels[img.id].map { "\(Int($0.width)) × \(Int($0.height)) px" }
            let metaParts = ["From \(producerTitle)", dimsLabel, ChatCardDisplay.formattedFileSize(img.sizeBytes)].compactMap { $0 }

            let thumbnailBlock = VStack(spacing: 6) {
                Button {
                    if let onSelectImage {
                        onSelectImage(img)
                    } else {
                        WorkflowArtifactActions.openQuickLook(
                            runId: run.id,
                            images: images,
                            selectedIndex: selectedIndex,
                            context: context
                        )
                    }
                } label: {
                    ZStack {
                        RoundedRectangle(cornerRadius: 7)
                            .fill(p.background)
                        AuthenticatedImageView(source: contentPath, maxPixel: 720) { rendered, size in
                            rendered
                                .resizable()
                                .aspectRatio(contentMode: .fill)
                                .frame(width: thumbnailSize.width, height: thumbnailSize.height)
                                .clipped()
                                .onAppear {
                                    if size.width > 0 && size.height > 0 {
                                        measuredPixels[img.id] = size
                                    }
                                }
                        } placeholder: {
                            ProgressView()
                                .controlSize(.small)
                        } failure: {
                            VStack(spacing: 4) {
                                Image(systemName: "photo")
                                    .font(.system(size: 18))
                                    .foregroundStyle(p.tertiaryText)
                                Text("Preview unavailable")
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(p.tertiaryText)
                            }
                        }
                    }
                    .frame(width: thumbnailSize.width, height: thumbnailSize.height)
                    .clipShape(RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(borderStrong, lineWidth: 1))
                    .overlay(alignment: .topLeading) {
                        Text(WorkflowArtifactActions.shortFormatLabel(contentType: img.contentType, filename: img.filename))
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.text)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(p.background.opacity(0.84), in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(borderStrong, lineWidth: 1))
                            .padding(7)
                    }
                    .overlay(alignment: .bottomTrailing) {
                        HStack(spacing: 4) {
                            Image(systemName: "arrow.up.left.and.arrow.down.right")
                                .font(.system(size: 9, weight: .semibold))
                            Text("Preview")
                                .font(.system(size: 10.5, weight: .semibold))
                        }
                        .foregroundStyle(p.text)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.background.opacity(0.88), in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(secondaryBorder, lineWidth: 1))
                        .padding(7)
                    }
                }
                .buttonStyle(.plain)

                if images.count > 1 {
                    HStack(spacing: 6) {
                        Button {
                            selectedIndex = (selectedIndex - 1 + images.count) % images.count
                            onSelectImage?(images[selectedIndex])
                        } label: {
                            Image(systemName: "chevron.left")
                                .font(.system(size: 10, weight: .semibold))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.secondaryText)

                        Text("\(selectedIndex + 1) of \(images.count)")
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)

                        Button {
                            selectedIndex = (selectedIndex + 1) % images.count
                            onSelectImage?(images[selectedIndex])
                        } label: {
                            Image(systemName: "chevron.right")
                                .font(.system(size: 10, weight: .semibold))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.secondaryText)
                    }
                }
            }

            let detailsBlock = VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text("\(headerTitle) (\(images.count))")
                        .font(.system(size: 10, weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(p.tertiaryText)
                    Spacer(minLength: 6)
                    if let failedCheckTitle {
                        checkBadge(label: "\(failedCheckTitle) failed", passed: false)
                    } else if let passedCheckTitle {
                        checkBadge(label: "\(passedCheckTitle) passed", passed: true)
                    }
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(img.filename.isEmpty ? "Generated image" : img.filename)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text(metaParts.joined(separator: " · "))
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }

                if let summaryText = upstreamSummaryText, !summaryText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Button {
                            showSummaryExpanded.toggle()
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: showSummaryExpanded ? "chevron.down" : "chevron.right")
                                    .font(.system(size: 9, weight: .semibold))
                                Text("Step output — \(upstreamSummaryTitle ?? producerTitle)")
                                    .font(.system(size: 11.5, weight: .semibold))
                                Spacer(minLength: 4)
                            }
                            .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.secondaryText))
                        }
                        .buttonStyle(.plain)

                        if showSummaryExpanded {
                            Text(summaryText.trimmingCharacters(in: .whitespacesAndNewlines))
                                .font(.system(size: 11.5))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(3)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))
                } else if let nextActionCaption, !nextActionCaption.isEmpty {
                    Text(nextActionCaption)
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 7)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))
                }

                Spacer(minLength: 0)

                HStack(spacing: 8) {
                    Button {
                        WorkflowArtifactActions.openQuickLook(
                            runId: run.id,
                            images: images,
                            selectedIndex: selectedIndex,
                            context: context
                        )
                    } label: {
                        Text(primaryPreviewLabel)
                            .font(.system(size: 11.5, weight: .semibold))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: true, vertical: false)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(secondaryBorder, lineWidth: 1))
                    }
                    .buttonStyle(.plain)

                    Button {
                        WorkflowArtifactActions.download(runId: run.id, image: img, context: context)
                    } label: {
                        Text("Download")
                            .font(.system(size: 11.5))
                            .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                            .fixedSize(horizontal: true, vertical: false)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(secondaryBorder, lineWidth: 1))
                    }
                    .buttonStyle(.plain)

                    Spacer(minLength: 4)

                    if upstreamSummaryText != nil, let nextActionCaption, !nextActionCaption.isEmpty {
                        Text(nextActionCaption)
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }
            }

            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 14) {
                    thumbnailBlock
                    detailsBlock
                        .frame(minWidth: 260, maxWidth: .infinity, alignment: .leading)
                }
                VStack(alignment: .leading, spacing: 12) {
                    thumbnailBlock
                    detailsBlock
                }
            }
            .padding(12)
            .background(sunken, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
        }
    }

    private func checkBadge(label: String, passed: Bool) -> some View {
        let fg = passed
            ? theme.swiftUIColor("pill-done-fg", fallback: .green)
            : theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let bg = passed
            ? theme.swiftUIColor("pill-done-bg", fallback: Color.green.opacity(0.14))
            : theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.14))
        let stroke = passed
            ? theme.swiftUIColor("state-done", fallback: .green).opacity(0.45)
            : theme.swiftUIColor("state-blocked", fallback: .red).opacity(0.45)

        return HStack(spacing: 4) {
            Image(systemName: passed ? "checkmark" : "xmark")
                .font(.system(size: 9, weight: .bold))
            Text(label)
                .font(.system(size: 10.5, weight: .semibold))
                .lineLimit(1)
        }
        .foregroundStyle(fg)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(bg, in: Capsule())
        .overlay(Capsule().stroke(stroke, lineWidth: 1))
    }
}
