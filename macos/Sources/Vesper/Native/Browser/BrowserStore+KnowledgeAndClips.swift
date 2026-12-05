import AppKit
import Foundation
import UniformTypeIdentifiers
import VesperCore

extension BrowserStore {
    // MARK: Knowledge Backlinks & Persistent Web Highlights

    func refreshKnowledgeIndex(force: Bool = false) async {
        guard let apiClient = app?.system.store.client else { return }
        if !force, let last = lastKnowledgeRefreshAt, Date().timeIntervalSince(last) < 20, !knowledgePages.isEmpty {
            return
        }
        guard !isRefreshingKnowledge else { return }
        isRefreshingKnowledge = true
        defer { isRefreshingKnowledge = false }
        do {
            let table = try await apiClient.send(KnowledgeAPI.listPages(limit: 200))
            knowledgePages = table.rows
            lastKnowledgeRefreshAt = Date()
        } catch {
            vlog("browser knowledge index refresh failed: \(error)")
        }
    }

    func backlinks(for urlString: String) -> [BrowserKnowledgeBacklink] {
        BrowserKnowledgeMatcher.matchingPages(for: urlString, in: knowledgePages)
    }

    func highlights(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> [BrowserWebHighlight] {
        let target = runtime ?? currentRuntime
        guard let key = BrowserURLNormalizer.canonicalPageKey(for: urlString) else { return [] }
        return target.highlights.filter { $0.url == key }
    }

    func highlightSelection(
        in tab: BrowserTabSession? = nil,
        color: BrowserHighlightColor = .yellow,
        note: String? = nil
    ) async {
        guard let target = tab ?? activeTab, target.hasLoadedPage else {
            showToast("Open a web page first", tone: .error)
            return
        }
        if target.isPrivate {
            showToast("Highlights aren't saved on Private tabs", tone: .neutral)
            return
        }
        guard let pageKey = BrowserURLNormalizer.canonicalPageKey(for: target.urlString) else {
            showToast("Highlights are only available on web pages", tone: .neutral)
            return
        }
        let ctx = await target.extractSelectionContext()
        guard !ctx.quote.isEmpty else {
            showToast("Select text on the page to highlight", tone: .neutral)
            return
        }

        let runtime = runtimes.first(where: { $0.id == target.profileID }) ?? currentRuntime
        var highlight = BrowserWebHighlight(
            url: pageKey,
            originalURL: target.urlString,
            quote: ctx.quote,
            prefix: ctx.prefix,
            suffix: ctx.suffix,
            note: note,
            color: color
        )
        runtime.highlights.append(highlight)
        scheduleSave()
        await target.applyHighlights([highlight])

        // Sync the highlight to an existing Knowledge page for this URL, or create one in the Space/Clippings folder.
        guard let apiClient = app?.system.store.client else {
            showToast("Highlighted passage on page", tone: .success)
            return
        }

        if knowledgePages.isEmpty {
            await refreshKnowledgeIndex(force: true)
        }
        let exactMatch = backlinks(for: target.urlString).first(where: { $0.matchKind == .exactURL })
        let existingPageId = exactMatch?.id ?? runtime.highlights.first(where: { $0.url == pageKey && $0.knowledgePageId != nil })?.knowledgePageId

        do {
            let savedPage: KnowledgePage
            if let existingPageId {
                let page = try await apiClient.send(KnowledgeAPI.getPage(id: existingPageId))
                let updatedBody = BrowserHighlightFormatter.appendHighlightMarkdown(
                    existingBody: page.bodyMd,
                    pageTitle: target.displayTitle,
                    pageURL: target.urlString,
                    highlight: highlight
                )
                savedPage = try await apiClient.send(KnowledgeAPI.savePage(
                    id: page.id,
                    body: KnowledgePageInput(bodyMd: updatedBody)
                ))
            } else {
                let space = boundSpaceSummary(for: target)
                let folder = BrowserSpaceRoutingLogic.clipFolder(for: space)
                let host = BrowserURLResolver.displayHost(for: target.urlString)
                let noteTitle = target.displayTitle.isEmpty ? host : target.displayTitle
                let body = BrowserHighlightFormatter.appendHighlightMarkdown(
                    existingBody: nil,
                    pageTitle: noteTitle,
                    pageURL: target.urlString,
                    highlight: highlight
                )
                let props = BrowserSpaceRoutingLogic.clipProperties(
                    url: target.urlString,
                    title: noteTitle,
                    host: host,
                    space: space,
                    clippedFrom: "browser_highlight"
                )
                savedPage = try await apiClient.send(KnowledgeAPI.createPage(KnowledgePageInput(
                    title: noteTitle,
                    path: "\(folder)/\(Self.safeFileSegment(noteTitle))-\(Int(Date().timeIntervalSince1970))",
                    bodyMd: body,
                    properties: props
                )))
            }

            highlight.knowledgePageId = savedPage.id
            if let idx = runtime.highlights.firstIndex(where: { $0.id == highlight.id }) {
                runtime.highlights[idx].knowledgePageId = savedPage.id
            }
            scheduleSave()
            app?.system.store.invalidate(KnowledgeAPI.invalidation)
            Task { await self.refreshKnowledgeIndex(force: true) }

            let folderLabel = (savedPage.path ?? "").split(separator: "/").dropLast().joined(separator: "/")
            let dest = folderLabel.isEmpty ? "Knowledge" : "Knowledge › \(folderLabel)"
            showToast("Highlighted & synced to \(dest)", tone: .success, actionLabel: "Open") { [weak self] event in
                if event == .action {
                    self?.app?.openVesperTab(path: "/knowledge/\(savedPage.id)", nextTo: self?.app?.keyController?.window)
                }
            }
        } catch {
            showToast("Highlighted locally (Knowledge sync failed: \(error.localizedDescription))", tone: .neutral)
        }
    }

    func deleteHighlight(id: UUID, in tab: BrowserTabSession? = nil) {
        let runtime = tab.flatMap { t in runtimes.first(where: { $0.id == t.profileID }) } ?? currentRuntime
        guard let idx = runtime.highlights.firstIndex(where: { $0.id == id }) else { return }
        let removed = runtime.highlights.remove(at: idx)
        scheduleSave()
        if let tab {
            tab.removeHighlightMark(id: id)
        } else {
            for t in runtime.tabs where BrowserURLNormalizer.canonicalPageKey(for: t.urlString) == removed.url {
                t.removeHighlightMark(id: id)
            }
        }
        showToast("Removed highlight", tone: .neutral)
    }

    func triggerKnowledgePopover() {
        openKnowledgePopoverTick &+= 1
    }

    // MARK: Ask, Clip, Screenshot (Viewport & Region) & Quote Actions

    func askAboutPage(tab: BrowserTabSession, prompt: String, personaId: String?, openInCompanion: Bool = true) async {
        guard let client = makeExtensionClient() else {
            showToast("Connect Vesper to ask a persona", tone: .error)
            return
        }
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            showToast(check.reason ?? "This page can't be shared", tone: .error)
            return
        }
        let resolvedPersonaId = personaId ?? boundSpace(for: tab)?.personaId
        let extracted = await tab.extractPageContent()
        let req = BrowserAskRequest(
            personaId: resolvedPersonaId,
            prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Explain this." : prompt,
            url: extracted.url,
            title: extracted.title,
            selection: extracted.selection,
            incognito: tab.isPrivate
        )
        do {
            let reply = try await client.ask(req)
            if openInCompanion {
                app?.keyController?.openCompanionChat(reply.chatId)
            } else {
                app?.keyController?.send(.navigate(path: reply.href))
            }
            showToast("Asked persona about \(tab.displayTitle)", tone: .success)
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func askPersonaFromContextMenu(tab: BrowserTabSession) async {
        let spacePersona = boundSpace(for: tab)?.personaId
        let defaultPersona = spacePersona ?? (extensionConfig.personas.first(where: \.isDefault) ?? extensionConfig.personas.first)?.id
        await askAboutPage(tab: tab, prompt: "Explain this.", personaId: defaultPersona, openInCompanion: true)
    }

    func clipToKnowledge(tab: BrowserTabSession, includeSelectionOnlyIfPresent: Bool = true) async {
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            showToast(check.reason ?? "This page can't be clipped", tone: .error)
            return
        }
        let extracted = await tab.extractPageContent()
        let selection = includeSelectionOnlyIfPresent ? extracted.selection : ""

        // When the tab belongs to a Space-linked tab group or profile, route directly into that Space's Knowledge folder.
        if let space = boundSpaceSummary(for: tab), let apiClient = app?.system.store.client {
            let folder = BrowserSpaceRoutingLogic.clipFolder(for: space)
            let host = BrowserURLResolver.displayHost(for: extracted.url)
            let noteTitle = extracted.title.isEmpty ? host : extracted.title
            let body = BrowserHighlightFormatter.noteBodyForClip(
                title: noteTitle,
                url: extracted.url,
                selection: selection
            )
            let props = BrowserSpaceRoutingLogic.clipProperties(
                url: extracted.url,
                title: noteTitle,
                host: host,
                space: space,
                clippedFrom: "browser"
            )
            do {
                let page = try await apiClient.send(KnowledgeAPI.createPage(KnowledgePageInput(
                    title: noteTitle,
                    path: "\(folder)/\(Self.safeFileSegment(noteTitle))-\(Int(Date().timeIntervalSince1970))",
                    bodyMd: body,
                    properties: props
                )))
                app?.system.store.invalidate(KnowledgeAPI.invalidation)
                Task { await self.refreshKnowledgeIndex(force: true) }
                showToast(
                    selection.isEmpty ? "Saved page to Knowledge › \(folder)" : "Saved selection to Knowledge › \(folder)",
                    tone: .success,
                    actionLabel: "Open"
                ) { [weak self] event in
                    if event == .action {
                        self?.app?.openVesperTab(path: "/knowledge/\(page.id)", nextTo: self?.app?.keyController?.window)
                    }
                }
            } catch {
                showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
            }
            return
        }

        guard let client = makeExtensionClient() else {
            showToast("Connect Vesper to clip pages", tone: .error)
            return
        }
        do {
            let reply = try await client.clip(BrowserClipRequest(
                as: .note,
                url: extracted.url,
                title: extracted.title,
                selection: selection,
                incognito: tab.isPrivate
            ))
            app?.system.store.invalidate(KnowledgeAPI.invalidation)
            Task { await self.refreshKnowledgeIndex(force: true) }
            showToast(
                selection.isEmpty ? "Saved page to Knowledge › Clippings" : "Saved selection to Knowledge › Clippings",
                tone: .success,
                actionLabel: "Open"
            ) { [weak self] event in
                if event == .action {
                    self?.app?.openVesperTab(path: reply.href, nextTo: self?.app?.keyController?.window)
                }
            }
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func saveToReadingList(tab: BrowserTabSession) async {
        guard let client = makeExtensionClient() else {
            showToast("Connect Vesper to save links", tone: .error)
            return
        }
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            showToast(check.reason ?? "This page can't be saved", tone: .error)
            return
        }
        let extracted = await tab.extractPageContent()
        do {
            let reply = try await client.clip(BrowserClipRequest(
                as: .link,
                url: extracted.url,
                title: extracted.title,
                selection: extracted.selection,
                incognito: tab.isPrivate
            ))
            app?.system.store.invalidate(QueryInvalidation(resources: ["library"]))
            let msg = reply.state == "already_saved" ? "Already in Saved Links" : "Saved to Reading List"
            showToast(msg, tone: .success)
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func copyMarkdownQuote(tab: BrowserTabSession) async {
        let selection = await tab.extractSelection()
        let quote = BrowserKnowledgeFormatter.markdownQuote(
            selection: selection,
            title: tab.displayTitle,
            url: tab.urlString
        )
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(quote, forType: .string)
        showToast(selection.isEmpty ? "Copied Markdown link" : "Copied Markdown quote", tone: .neutral)
    }

    func screenshotToKnowledge(tab: BrowserTabSession, rect: CGRect? = nil, caption: String? = nil) async {
        guard let apiClient = app?.system.store.client else {
            showToast("Connect Vesper to save screenshots", tone: .error)
            return
        }
        guard tab.hasLoadedPage else {
            showToast("Open a web page first", tone: .error)
            return
        }
        guard let pngData = await tab.captureScreenshotPNG(rect: rect) else {
            showToast("Couldn't capture page screenshot", tone: .error)
            return
        }
        let filename = Screenshot.fileName(Date())
        do {
            let uploaded = try await apiClient.send(KnowledgeAPI.uploadAsset(data: pngData, filename: filename))
            let host = BrowserURLResolver.displayHost(for: tab.urlString)
            let noteTitle = tab.displayTitle.isEmpty ? "Screenshot of \(host)" : "\(tab.displayTitle) (Screenshot)"
            let body = BrowserKnowledgeFormatter.screenshotNoteBody(
                title: tab.displayTitle,
                url: tab.urlString,
                assetRef: uploaded.ref,
                caption: caption
            )
            let space = boundSpaceSummary(for: tab)
            let folder = BrowserSpaceRoutingLogic.clipFolder(for: space)
            let props = BrowserSpaceRoutingLogic.clipProperties(
                url: tab.urlString,
                title: tab.displayTitle,
                host: host,
                space: space,
                clippedFrom: "browser"
            )
            let page = try await apiClient.send(KnowledgeAPI.createPage(KnowledgePageInput(
                title: noteTitle,
                path: "\(folder)/\(Self.safeFileSegment(noteTitle))-\(Int(Date().timeIntervalSince1970))",
                bodyMd: body,
                properties: props
            )))
            app?.system.store.invalidate(KnowledgeAPI.invalidation)
            Task { await self.refreshKnowledgeIndex(force: true) }
            showToast("Saved screenshot to Knowledge › \(folder)", tone: .success, actionLabel: "Open") { [weak self] event in
                if event == .action {
                    self?.app?.openVesperTab(path: "/knowledge/\(page.id)", nextTo: self?.app?.keyController?.window)
                }
            }
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func screenshotToChat(tab: BrowserTabSession, rect: CGRect? = nil) async {
        guard tab.hasLoadedPage else {
            showToast("Open a web page first", tone: .error)
            return
        }
        guard let pngData = await tab.captureScreenshotPNG(rect: rect) else {
            showToast("Couldn't capture page screenshot", tone: .error)
            return
        }
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-browser-shot-\(UUID().uuidString.prefix(8))", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            let fileURL = dir.appendingPathComponent(Screenshot.fileName(Date()))
            try pngData.write(to: fileURL, options: .atomic)
            app?.aux.files.offer([fileURL.path], cleanup: {
                try? FileManager.default.removeItem(at: dir)
            })
        } catch {
            showToast("Couldn't prepare screenshot: \(error.localizedDescription)", tone: .error)
        }
    }

    func copyScreenshot(tab: BrowserTabSession, rect: CGRect? = nil) async {
        guard tab.hasLoadedPage, let pngData = await tab.captureScreenshotPNG(rect: rect), let image = NSImage(data: pngData) else {
            showToast("Couldn't capture page screenshot", tone: .error)
            return
        }
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.writeObjects([image])
        showToast(rect == nil ? "Copied page screenshot" : "Copied region screenshot", tone: .neutral)
    }

    func completeRegionCapture(tab: BrowserTabSession, rect: CGRect, destination: BrowserRegionCaptureDestination) async {
        regionCaptureTabId = nil
        switch destination {
        case .knowledge:
            await screenshotToKnowledge(tab: tab, rect: rect)
        case .chat:
            await screenshotToChat(tab: tab, rect: rect)
        case .clipboard:
            await copyScreenshot(tab: tab, rect: rect)
        }
    }

    func saveFullPagePDF(tab: BrowserTabSession) async {
        guard tab.hasLoadedPage, let pdfData = await tab.captureFullPagePDF() else {
            showToast("Couldn't render PDF for this page", tone: .error)
            return
        }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        panel.nameFieldStringValue = "\(Self.safeFileSegment(tab.displayTitle)).pdf"
        let response: NSApplication.ModalResponse
        if let window = app?.keyController?.window {
            response = await panel.beginSheetModal(for: window)
        } else {
            response = panel.runModal()
        }
        guard response == .OK, let dest = panel.url else { return }
        do {
            try pdfData.write(to: dest, options: .atomic)
            showToast("Saved PDF", tone: .success)
        } catch {
            showToast("Couldn't save PDF: \(error.localizedDescription)", tone: .error)
        }
    }

    private static func safeFileSegment(_ raw: String) -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_ "))
        let filtered = raw.unicodeScalars.map { allowed.contains($0) ? Character($0) : "-" }
        let collapsed = String(filtered)
            .split(whereSeparator: { $0.isWhitespace })
            .joined(separator: " ")
            .trimmingCharacters(in: CharacterSet(charactersIn: "- "))
        let prefix = String(collapsed.prefix(64))
        return prefix.isEmpty ? "page" : prefix
    }
}
