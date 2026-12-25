import SwiftUI
import VesperCore

/// Reads one Knowledge page: title, properties and tags, the markdown body with the chat's rich
/// blocks and tappable `[[links]]`, and its backlinks. Edits open a plain-markdown sheet, and an
/// Inbox capture can be filed into a folder.
struct KnowledgePageView: View {
    let connection: CompanionConnectionManager
    let store: KnowledgeStore
    let pageId: String
    let open: (KnowledgeRoute) -> Void

    @State private var page: KnowledgePage?
    @State private var backlinks: [API.Mention] = []
    @State private var errorMessage: String?
    @State private var linkMessage: String?
    @State private var editing = false
    @State private var filing = false
    @State private var refreshTick = 0

    private var request: APIRequest<KnowledgePage> { KnowledgeAPI.getPage(id: pageId) }
    private var client: APIClient? { connection.apiClient }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                if let page {
                    header(page)
                    Divider()
                    KnowledgePageBodyView(page: page, client: client)
                    if !linkedBacklinks.isEmpty {
                        backlinksSection
                    }
                } else if errorMessage == nil {
                    ProgressView()
                        .frame(maxWidth: .infinity, minHeight: 200)
                }
            }
            .padding()
        }
        .environment(\.openURL, OpenURLAction { url in
            guard let target = CompanionKnowledgeLogic.Wikilinks.target(from: url) else { return .systemAction }
            Task { await follow(target) }
            return .handled
        })
        .navigationTitle(page?.title ?? "Page")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let page {
                ToolbarItemGroup(placement: .topBarTrailing) {
                    if ccCompKnowledgeIsInboxCapture(path: page.path ?? "") {
                        Button {
                            filing = true
                        } label: {
                            Label("File into Folder", systemImage: "folder.badge.plus")
                        }
                    }
                    Button("Edit") { editing = true }
                        .disabled(client == nil || page.kind != .document)
                }
            }
        }
        .sheet(isPresented: $editing) {
            if let page {
                KnowledgeEditSheet(connection: connection, page: page) { saved in
                    apply(saved)
                }
            }
        }
        .sheet(isPresented: $filing) {
            if let page {
                KnowledgeFileCaptureSheet(connection: connection, store: store, page: page) { filed in
                    apply(filed)
                }
            }
        }
        .alert(
            "Link Not Found",
            isPresented: Binding(get: { linkMessage != nil }, set: { if !$0 { linkMessage = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(linkMessage ?? "")
        }
        .refreshable { await load() }
        .task(id: "\(pageId)|\(connection.state)|\(refreshTick)") {
            if refreshTick > 0 { try? await Task.sleep(for: .seconds(1)) }
            guard !Task.isCancelled else { return }
            await load(silent: refreshTick > 0)
        }
        .onChange(of: connection.eventVersion) { _, _ in
            // Don't swap the page out from under an open editor.
            if !editing { refreshTick += 1 }
        }
    }

    private var linkedBacklinks: [API.Mention] {
        backlinks.filter { $0.source.kind == .artifact && $0.source.id != nil && $0.source.id != pageId }
    }

    @ViewBuilder
    private func header(_ page: KnowledgePage) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(page.title)
                .font(.title2.bold())
            if let path = page.path, !knShellParentOf(path: path).isEmpty {
                Label(knShellParentOf(path: path), systemImage: "folder")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            let tags = KnowledgeShellLogic.tags(of: page.properties)
            if !tags.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(tags, id: \.self) { tag in
                            Text("#\(tag)")
                                .font(.caption.weight(.medium))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(Color.accentColor.opacity(0.14), in: Capsule())
                        }
                    }
                }
            }
            let properties = CompanionKnowledgeLogic.Pages.properties(page.properties)
            if !properties.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(properties) { property in
                        HStack(alignment: .firstTextBaseline) {
                            Text(property.key)
                                .foregroundStyle(.secondary)
                                .frame(width: 96, alignment: .leading)
                            Text(property.value)
                                .textSelection(.enabled)
                        }
                        .font(.caption)
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            }
            if !page.reviews.isEmpty {
                Label("\(page.reviews.count) change\(page.reviews.count == 1 ? "" : "s") waiting for your review in Needs You", systemImage: "text.badge.checkmark")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
        }
    }

    private var backlinksSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Divider()
            Text("Linked from")
                .font(.headline)
            ForEach(Array(linkedBacklinks.enumerated()), id: \.offset) { _, mention in
                Button {
                    if let id = mention.source.id { open(.page(id)) }
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(mention.source.title)
                            .font(.subheadline.weight(.medium))
                        if let snippet = mention.snippets.first, !snippet.isEmpty {
                            Text(snippet)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(2)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func load(silent: Bool = false) async {
        let queryStore = connection.queryStore
        if page == nil { page = queryStore.entry(request).data }
        guard let client else {
            if page == nil { errorMessage = "Vesper isn't reachable." }
            return
        }
        let entry = await queryStore.refetch(request)
        if let data = entry.data, entry.error == nil {
            page = data
            errorMessage = nil
        } else if !silent || page == nil {
            errorMessage = entry.error?.userMessage ?? "Couldn't load this page."
        }
        if let mentions = try? await client.send(API.getBacklinks(kind: .artifact, id: pageId)) {
            backlinks = mentions.linked
        }
    }

    private func apply(_ updated: KnowledgePage) {
        page = updated
        connection.queryStore.setData(updated, for: KnowledgeAPI.getPage(id: updated.id))
        Task { await store.load(silent: true) }
    }

    private func follow(_ target: String) async {
        if let id = await store.resolve(target) {
            open(.page(id))
        } else {
            linkMessage = "No page named \u{201C}\(target)\u{201D} yet."
        }
    }
}

/// A page body: image embeds drawn in place, everything else through the chat's markdown and
/// rich-block renderers with `[[links]]` made tappable.
struct KnowledgePageBodyView: View {
    let page: KnowledgePage
    let client: APIClient?

    var body: some View {
        let markdown = page.bodyMd ?? ""
        if markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            Text("This page is empty.")
                .foregroundStyle(.secondary)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(Array(CompanionKnowledgeLogic.Reader.blocks(markdown, embeds: page.embeds).enumerated()), id: \.offset) { _, block in
                    switch block {
                    case .image(let path, _):
                        AuthenticatedRemoteImage(client: client, path: path, maxHeight: 320)
                    case .markdown(let text):
                        let linked = ccCompKnowledgeLinkified(markdown: text)
                        ForEach(Array(ChatTranscriptLogic.parseSegments(linked).enumerated()), id: \.offset) { _, segment in
                            KnowledgeSegmentView(segment: segment, client: client)
                        }
                    }
                }
            }
        }
    }
}

/// The chat's renderer for one parsed segment. Blocks that only make sense inside a chat (choices,
/// workflow runs, canvases, research plans, interactive checklists) have nothing to act on here.
private struct KnowledgeSegmentView: View {
    let segment: ChatMessageSegment
    let client: APIClient?

    var body: some View {
        switch segment {
        case .markdown(let text): ChatRichMarkdownView(markdown: text)
        case .embedded(let kind, let source, let info, _): ChatEmbeddedBlockView(kind: kind, source: source, info: info, client: client)
        case .chart(let spec): ChatChartCardView(spec: spec)
        case .stats(let spec): ChatStatsCardView(spec: spec)
        case .diff(let spec): ChatDiffCardView(spec: spec)
        case .compare(let spec): ChatCompareCardView(spec: spec)
        case .timeline(let spec): ChatTimelineCardView(spec: spec)
        case .tree(let spec): ChatTreeCardView(spec: spec)
        case .compareImages(let spec): ChatCompareImagesCardView(spec: spec, client: client)
        case .graph(let spec): ChatGraphCardView(spec: spec)
        case .plot(let spec): ChatPlotCardView(spec: spec)
        case .map(let spec): ChatMapCardView(spec: spec)
        case .dataTable(let spec): ChatDataTableCardView(spec: spec)
        case .codeGroup(let spec): ChatCodeGroupCardView(spec: spec)
        case .kv(let spec): ChatKVCardView(spec: spec)
        case .jsonTree(let spec): ChatJSONTreeCardView(spec: spec)
        case .http(let spec): ChatHTTPCardView(spec: spec)
        case .tabs(let spec): ChatTabsCardView(spec: spec)
        case .details(let spec): ChatDetailsCardView(spec: spec)
        case .recommend(let cards): ChatRecommendCardsView(cards: cards)
        case .gallery(let spec): ChatGalleryCardView(spec: spec)
        case .product(let spec): ChatProductCardView(spec: spec)
        case .pdf(let id): ChatPDFCardView(itemId: id, client: client)
        case .callout(let callout): ChatCalloutCardView(callout: callout)
        case .composed(let source): ChatComposedLayoutView(source: source)
        case .richBlock(let block, _, _): ChatRichBlockFallbackView(block: block)
        case .invalidBlock(let kind, let error, let source): ChatInvalidBlockCardView(kind: kind, error: error, source: source)
        case .choices, .workflowRun, .canvas, .researchPlan, .checklist: EmptyView()
        }
    }
}
