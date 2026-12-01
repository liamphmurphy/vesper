import SwiftUI
import VesperCore

// MARK: - Live Entity Cards

/// The `[[page:…]]` and `[[Wiki Page]]` references in a reply as live cards: each resolves through
/// the link API to the entity's current title and status and opens on the phone's own screen for it.
struct ChatEntityCardsStripView: View {
    let refs: [ChatEntityRef]
    let client: APIClient?

    var body: some View {
        if !refs.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(refs) { ref in
                    switch ref {
                    case .page(let pageRef):
                        ChatLiveEntityCardView(ref: pageRef, client: client)
                    }
                }
            }
        }
    }
}

private struct ChatLiveEntityCardView: View {
    let ref: String
    let client: APIClient?

    private enum Phase {
        case loading
        case resolved(API.LinkTarget, page: API.Artifact?)
        case missing
    }

    @State private var phase: Phase = .loading

    var body: some View {
        Group {
            switch phase {
            case .loading:
                fallbackChip(suffix: nil, loading: true)
            case .missing:
                fallbackChip(suffix: "not found", loading: false)
            case .resolved(let target, let page):
                resolvedCard(target, page: page)
            }
        }
        .task(id: ref) { await resolve() }
    }

    @ViewBuilder
    private func resolvedCard(_ target: API.LinkTarget, page: API.Artifact?) -> some View {
        let destination = CompanionChatCardsLogic.destination(kind: target.kind.rawValue, id: target.id, href: target.href)
        let title = page?.title ?? target.title
        let folder = ChatEntityRefExtractor.folderPath(from: page?.path ?? target.path)
        let row = HStack(spacing: 8) {
            Image(systemName: icon(target.kind))
                .font(.caption)
                .foregroundStyle(Color.accentColor)
            VStack(alignment: .leading, spacing: 1) {
                Text(title.isEmpty ? ref : title)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                HStack(spacing: 4) {
                    if let folder {
                        Text(folder).lineLimit(1)
                    }
                    if let status = target.status, !status.isEmpty {
                        Text(status.replacingOccurrences(of: "_", with: " ").capitalized)
                    }
                    if let updated = page?.updatedAt {
                        Text("edited \(APIDate.shortAgo(updated))")
                    }
                }
                .font(.caption2)
                .foregroundStyle(.secondary)
            }
            Spacer(minLength: 6)
            if destination != nil {
                Image(systemName: "chevron.right")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(Color.accentColor.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))

        if let destination {
            Button {
                open(destination, title: title)
            } label: {
                row
            }
            .buttonStyle(.plain)
        } else {
            row
        }
    }

    private func fallbackChip(suffix: String?, loading: Bool) -> some View {
        HStack(spacing: 6) {
            Image(systemName: "doc.text")
                .font(.caption)
                .foregroundStyle(.secondary)
            Text(ref)
                .font(.caption.monospaced())
                .foregroundStyle(.secondary)
                .lineLimit(1)
            if let suffix {
                Text("· \(suffix)")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }
            Spacer(minLength: 4)
            if loading {
                ProgressView().controlSize(.mini)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(Color.secondary.opacity(0.35), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
        )
    }

    private func icon(_ kind: API.LinkTarget.Kind) -> String {
        switch kind {
        case .run: "bolt.horizontal.circle"
        case .chat: "bubble.left.and.bubble.right"
        case .ticket, .epic: "checklist"
        case .persona, .agent: "person.crop.circle"
        case .canvas: "rectangle.and.pencil.and.ellipsis"
        default: "doc.text.fill"
        }
    }

    private func open(_ destination: CompanionChatCardsLogic.EntityDestination, title: String) {
        switch destination {
        case .knowledgePage(let id): AppRouter.shared.openKnowledgePage(id: id)
        case .run(let id): AppRouter.shared.openRun(id: id)
        case .chat(let id): AppRouter.shared.openChat(id: id, title: title)
        }
    }

    private func resolve() async {
        guard let client else {
            phase = .missing
            return
        }
        guard let resolved = try? await client.send(API.resolveLinks(ref: [ref])),
              let target = resolved.links.first?.target,
              target.kind != .unresolved else {
            if !Task.isCancelled { phase = .missing }
            return
        }
        // The page itself carries the folder and last edit; the resolved link alone doesn't.
        var page: API.Artifact?
        if let path = target.path, !path.isEmpty {
            page = try? await client.send(API.getWikiPage(path: path))
        }
        phase = .resolved(target, page: page)
    }
}
