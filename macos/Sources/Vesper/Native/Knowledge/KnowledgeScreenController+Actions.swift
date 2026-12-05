import Foundation
import VesperCore

extension KnowledgeShellController {
    // MARK: Create Actions

    func createDocument(
        title: String = "Untitled",
        inFolder folder: String = "",
        template: String? = nil,
        in context: NativeScreenContext
    ) {
        guard !isWorking else { return }
        isWorking = true
        let cleanFolder = KnowledgeShellLogic.normalizeFolderPath(folder)
        let existing = Set(rows(in: context).map(\.path))
        let path = cleanFolder.isEmpty && title == "Untitled"
            ? nil
            : KnowledgeShellLogic.nextUntitledPath(in: cleanFolder, existingPaths: existing, baseName: title)
        let body = KnowledgePageInput(title: title, path: path, bodyMd: "", template: template)

        Task {
            defer { isWorking = false }
            do {
                let page = try await context.store.mutate(
                    KnowledgeAPI.createPage(body),
                    invalidating: KnowledgeAPI.invalidation
                )
                if !cleanFolder.isEmpty { reveal(folder: cleanFolder) }
                context.navigate(KnowledgeShellLogic.pageHref(id: page.id, title: page.title))
            } catch {
                showErrorToast(id: "knowledge.create", title: "Couldn\u{2019}t create page", error: error, in: context)
            }
        }
    }

    func createDeck(
        title: String = "Untitled deck",
        starter: API.CreateDeckBody.Starter? = nil,
        theme: API.CreateDeckBody.Theme = .light,
        brief: String? = nil,
        outline: String? = nil,
        in context: NativeScreenContext
    ) {
        guard !isWorking else { return }
        isWorking = true
        let invalidation = QueryInvalidation(
            resources: ["knowledge", "wiki", "artifacts", "slides", "canvases"],
            prefixes: [["knowledge"], ["wiki"], ["artifacts"], ["slides"]]
        )
        Task {
            defer { isWorking = false }
            do {
                let canvas = try await context.store.mutate(
                    API.createDeck(body: API.CreateDeckBody(starter: starter, theme: theme, title: title)),
                    invalidating: invalidation
                )
                let queryItems: [URLQueryItem] = [
                    brief.map { URLQueryItem(name: "brief", value: $0) },
                    outline.map { URLQueryItem(name: "outline", value: $0) },
                ].compactMap { $0 }
                let qs = APIQuery.encode(queryItems)
                let suffix = qs.isEmpty ? "" : "?\(qs)"

                context.navigate("/apps/slides/\(canvas.id)\(suffix)")
            } catch {
                showErrorToast(id: "knowledge.deck", title: "Couldn\u{2019}t make the deck", error: error, in: context)
            }
        }
    }

    func createDesign(
        starter: API.CreateDesignBody.Starter = .blank,
        title: String = "",
        brief: String? = nil,
        in context: NativeScreenContext
    ) {
        guard !isWorking else { return }
        isWorking = true
        let invalidation = QueryInvalidation(
            resources: ["knowledge", "wiki", "artifacts", "designs", "canvases"],
            prefixes: [["knowledge"], ["wiki"], ["artifacts"], ["designs"]]
        )
        Task {
            defer { isWorking = false }
            do {
                let canvas = try await context.store.mutate(
                    API.createDesign(body: API.CreateDesignBody(project: nil, starter: starter, title: title)),
                    invalidating: invalidation
                )
                let qs = brief.map { APIQuery.encode([URLQueryItem(name: "brief", value: $0)]) } ?? ""
                let suffix = qs.isEmpty ? "" : "?\(qs)"

                context.navigate("/apps/designs/\(canvas.id)\(suffix)")
            } catch {
                showErrorToast(id: "knowledge.design", title: "Couldn\u{2019}t make the design", error: error, in: context)
            }
        }
    }

    func createSheet(
        title: String = "Untitled sheet",
        description: String = "",
        in context: NativeScreenContext
    ) {
        guard !isWorking else { return }
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalTitle = cleanTitle.isEmpty ? "Untitled sheet" : cleanTitle
        let cleanDescription = description.trimmingCharacters(in: .whitespacesAndNewlines)
        isWorking = true
        let invalidation = QueryInvalidation(
            resources: ["knowledge", "wiki", "artifacts", "sheets"],
            prefixes: [["knowledge"], ["wiki"], ["artifacts"], ["sheets"]]
        )
        Task {
            defer { isWorking = false }
            do {
                let created = try await context.store.mutate(
                    SheetsAPI.createWorkbook(title: finalTitle, description: cleanDescription),
                    invalidating: invalidation
                )
                context.navigate("/sheets/\(created.workbook.id)")
            } catch {
                showErrorToast(id: "knowledge.sheet", title: "Couldn\u{2019}t make the sheet", error: error, in: context)
            }
        }
    }

    func createFolder(parent: String, name: String, in context: NativeScreenContext) async throws {
        let folder = KnowledgeShellLogic.joinPath(parent, name)
        let page = try await context.store.mutate(
            KnowledgeAPI.createPage(KnowledgePageInput(title: "Untitled", path: "\(folder)/Untitled", bodyMd: "")),
            invalidating: KnowledgeAPI.invalidation
        )
        reveal(folder: folder)
        context.navigate(KnowledgeShellLogic.pageHref(id: page.id, title: page.title))
    }

    // MARK: Rename, Move, Duplicate, Audience & Delete

    func startInlineRename(rowId: String, initial: String) {
        inlineRenameRowId = rowId
        inlineRenameText = initial
    }

    func cancelInlineRename() {
        inlineRenameRowId = nil
        inlineRenameText = ""
    }

    func commitInlineRename(in context: NativeScreenContext) {
        guard let rowId = inlineRenameRowId else { return }
        let nextName = inlineRenameText.trimmingCharacters(in: .whitespacesAndNewlines)
        inlineRenameRowId = nil
        inlineRenameText = ""

        if let err = KnowledgeShellLogic.nameError(nextName) {
            context.showToast(ToastItemModel(id: "knowledge.rename.invalid", title: err, tone: .error))
            return
        }

        if rowId.hasPrefix("p:") {
            let id = String(rowId.dropFirst(2))
            guard let row = rows(in: context).first(where: { $0.id == id }) else { return }
            Task {
                do {
                    try await renamePage(row, to: nextName, in: context)
                } catch {
                    showErrorToast(id: "knowledge.rename", title: "Couldn\u{2019}t rename page", error: error, in: context)
                }
            }
        } else if rowId.hasPrefix("f:") {
            let folderPath = String(rowId.dropFirst(2))
            Task {
                do {
                    try await renameFolder(folderPath, to: nextName, in: context)
                } catch {
                    showErrorToast(id: "knowledge.rename", title: "Couldn\u{2019}t rename folder", error: error, in: context)
                }
            }
        } else if rowId.hasPrefix("a:") {
            let id = String(rowId.dropFirst(2))
            guard let att = attachments(in: context).first(where: { $0.id == id }) else { return }
            Task {
                do {
                    try await renameAttachment(att, to: nextName, in: context)
                } catch {
                    showErrorToast(id: "knowledge.rename", title: "Couldn\u{2019}t rename attachment", error: error, in: context)
                }
            }
        }
    }

    func renamePage(_ row: KnowledgePageRow, to newName: String, in context: NativeScreenContext) async throws {
        guard let plan = KnowledgeShellLogic.planPageRename(page: row, newName: newName) else { return }
        _ = try await context.store.mutate(
            KnowledgeAPI.movePage(id: row.id, title: plan.title, path: plan.path),
            invalidating: KnowledgeAPI.invalidation
        )
    }

    func renameFolder(_ path: String, to newName: String, in context: NativeScreenContext) async throws {
        guard let plan = KnowledgeShellLogic.planFolderRename(folderPath: path, newName: newName, expanded: expandedFolders) else {
            return
        }
        _ = try await context.store.mutate(
            KnowledgeAPI.moveFolder(from: plan.from, to: plan.to, agent: viewMode == .agent),
            invalidating: KnowledgeAPI.invalidation
        )
        expandedFolders = plan.updatedExpanded
    }

    func duplicatePage(_ row: KnowledgePageRow, in context: NativeScreenContext) {
        guard let client = context.store.client else { return }
        let existingPaths = Set(rows(in: context).map(\.path))
        Task {
            do {
                let full = try await client.send(KnowledgeAPI.getPage(id: row.id))
                let input = KnowledgeShellLogic.duplicatePageInput(from: full, existingPaths: existingPaths)
                let created = try await context.store.mutate(
                    KnowledgeAPI.createPage(input),
                    invalidating: KnowledgeAPI.invalidation
                )
                reveal(folder: KnowledgeShellLogic.parentOf(created.path ?? ""))
                context.navigate(KnowledgeShellLogic.pageHref(id: created.id, title: created.title))
            } catch {
                showErrorToast(id: "knowledge.duplicate", title: "Couldn\u{2019}t duplicate page", error: error, in: context)
            }
        }
    }

    func movePage(_ row: KnowledgePageRow, toFolder folder: String, in context: NativeScreenContext) async throws {
        let dest = KnowledgeShellLogic.joinPath(folder, KnowledgeShellLogic.nameOf(row.path.isEmpty ? row.title : row.path))
        _ = try await context.store.mutate(
            KnowledgeAPI.movePage(id: row.id, path: dest),
            invalidating: KnowledgeAPI.invalidation
        )
        reveal(folder: folder)
    }

    func moveFolder(_ path: String, toFolder folder: String, in context: NativeScreenContext) async throws {
        let to = KnowledgeShellLogic.joinPath(folder, KnowledgeShellLogic.nameOf(path))
        _ = try await context.store.mutate(
            KnowledgeAPI.moveFolder(from: path, to: to, agent: viewMode == .agent),
            invalidating: KnowledgeAPI.invalidation
        )
        var next = Set(expandedFolders.map { KnowledgeShellLogic.movedPath($0, from: path, to: to) })
        next.formUnion(KnowledgeShellLogic.ancestors(of: to))
        expandedFolders = next
    }

    func handleDrop(_ payload: String, ontoFolder destinationFolder: String, in context: NativeScreenContext) -> Bool {
        guard let item = KnowledgeDragItem.decodeDragPayload(payload),
              let plan = KnowledgeShellLogic.planDrop(item: item, ontoFolder: destinationFolder, expanded: expandedFolders)
        else { return false }

        Task {
            do {
                switch plan {
                case .movePage(let id, let newPath, let title):
                    _ = try await context.store.mutate(
                        KnowledgeAPI.movePage(id: id, title: title, path: newPath),
                        invalidating: KnowledgeAPI.invalidation
                    )
                    reveal(folder: destinationFolder)
                case .moveFolder(let from, let to, let updatedExpanded):
                    _ = try await context.store.mutate(
                        KnowledgeAPI.moveFolder(from: from, to: to, agent: viewMode == .agent),
                        invalidating: KnowledgeAPI.invalidation
                    )
                    expandedFolders = updatedExpanded
                }
            } catch {
                showErrorToast(id: "knowledge.drop", title: "Couldn\u{2019}t move item", error: error, in: context)
            }
        }
        return true
    }

    func setPageAudience(_ row: KnowledgePageRow, audience: KnowledgeAudience, in context: NativeScreenContext) {
        guard row.audience != audience else { return }
        Task {
            do {
                _ = try await context.store.mutate(
                    KnowledgeAPI.savePage(id: row.id, body: KnowledgePageInput(audience: audience.rawValue)),
                    invalidating: KnowledgeAPI.invalidation
                )
            } catch {
                showErrorToast(id: "knowledge.audience", title: "Couldn\u{2019}t update audience", error: error, in: context)
            }
        }
    }

    func setPageAudience(page: KnowledgePage, audience: KnowledgeAudience, in context: NativeScreenContext) {
        guard page.audience != audience else { return }
        Task {
            do {
                let updated = try await context.store.mutate(
                    KnowledgeAPI.savePage(id: page.id, body: KnowledgePageInput(audience: audience.rawValue)),
                    invalidating: KnowledgeAPI.invalidation
                )
                if audience == .private && viewMode == .agent {
                    viewMode = .yours
                }
                publishChrome(for: context, loadedPage: updated)
                if audience == .private {
                    context.showToast(ToastItemModel(id: "knowledge.move.personal", title: "Moved to Personal", tone: .success))
                }
            } catch {
                showErrorToast(id: "knowledge.audience", title: "Couldn\u{2019}t update audience", error: error, in: context)
            }
        }
    }

    func deletePage(_ row: KnowledgePageRow, in context: NativeScreenContext) async throws {
        let res = try await context.store.mutate(
            KnowledgeAPI.deletePage(id: row.id),
            invalidating: KnowledgeAPI.invalidation
        )
        cleanupDeletedIds(res.deleted, in: context)
    }

    func deleteFolder(_ path: String, in context: NativeScreenContext) async throws {
        let res = try await context.store.mutate(
            KnowledgeAPI.deleteFolder(folder: path, agent: viewMode == .agent),
            invalidating: KnowledgeAPI.invalidation
        )
        cleanupDeletedIds(res.deleted, in: context)
    }

    func bulkMove(rowIds: [String], toFolder folder: String, in context: NativeScreenContext) async throws {
        let all = rows(in: context)
        let plan = KnowledgeShellLogic.bulkMovePlan(selectedRowIds: Set(rowIds), intoFolder: folder, allPages: all)
        for item in plan.folders {
            _ = try await context.store.mutate(
                KnowledgeAPI.moveFolder(from: item.from, to: item.to, agent: viewMode == .agent),
                invalidating: KnowledgeAPI.invalidation
            )
            expandedFolders = Set(expandedFolders.map { KnowledgeShellLogic.movedPath($0, from: item.from, to: item.to) })
        }
        for item in plan.pages {
            _ = try await context.store.mutate(
                KnowledgeAPI.movePage(id: item.id, path: item.path),
                invalidating: KnowledgeAPI.invalidation
            )
        }
        reveal(folder: folder)
        selection.clear()
        selectMode = false
    }

    func bulkDelete(rowIds: [String], in context: NativeScreenContext) async throws {
        let all = rows(in: context)
        let plan = KnowledgeShellLogic.minimalDeletePlan(selectedRowIds: Set(rowIds), allPages: all)
        var deleted: [String] = []
        for folder in plan.folders {
            let res = try await context.store.mutate(
                KnowledgeAPI.deleteFolder(folder: folder, agent: viewMode == .agent),
                invalidating: KnowledgeAPI.invalidation
            )
            deleted.append(contentsOf: res.deleted)
        }
        for pageId in plan.pageIds {
            let res = try await context.store.mutate(
                KnowledgeAPI.deletePage(id: pageId),
                invalidating: KnowledgeAPI.invalidation
            )
            deleted.append(contentsOf: res.deleted)
        }
        selection.clear()
        selectMode = false
        cleanupDeletedIds(deleted, in: context)
    }

    func bulkSetAudience(rowIds: [String], to audience: KnowledgeAudience, in context: NativeScreenContext) {
        let targets = KnowledgeShellLogic.bulkAudienceTargets(selectedRowIds: Set(rowIds), allPages: rows(in: context), to: audience)
        guard !targets.isEmpty else { return }
        Task {
            do {
                for row in targets {
                    _ = try await context.store.mutate(
                        KnowledgeAPI.savePage(id: row.id, body: KnowledgePageInput(audience: audience.rawValue)),
                        invalidating: KnowledgeAPI.invalidation
                    )
                }
                context.showToast(ToastItemModel(
                    id: "knowledge.bulk.audience",
                    title: "Updated \(targets.count) \(targets.count == 1 ? "page" : "pages") to \(audience.rawValue.capitalized)",
                    tone: .success
                ))
            } catch {
                showErrorToast(id: "knowledge.bulk.audience.err", title: "Couldn\u{2019}t update audience", error: error, in: context)
            }
        }
    }

    private func cleanupDeletedIds(_ deleted: [String], in context: NativeScreenContext) {
        let gone = Set(deleted)
        pinnedPageIds.removeAll { gone.contains($0) }
        if let active = activeDestination.activePageId, gone.contains(active) {
            context.navigate("/knowledge")
        }
    }

    // MARK: Clipboard & Refresh

    func copyPageWikilink(_ row: KnowledgePageRow, in context: NativeScreenContext) {
        let target = row.path.isEmpty ? row.title : row.path
        context.copyToClipboard("[[\(target)]]")
        context.showToast(ToastItemModel(id: "knowledge.copy.\(row.id)", title: "Wikilink copied", tone: .success))
    }

    func copyPageLink(_ row: KnowledgePageRow, in context: NativeScreenContext) {
        let href = KnowledgeShellLogic.pageHref(id: row.id, title: row.title)
        context.copyToClipboard(context.resolvedURL(href)?.absoluteString ?? href)
        context.showToast(ToastItemModel(id: "knowledge.link.\(row.id)", title: "Link copied", tone: .success))
    }

    func copyPageWikilink(page: KnowledgePage, in context: NativeScreenContext) {
        let target = (page.path ?? "").isEmpty ? page.title : (page.path ?? page.title)
        context.copyToClipboard("[[\(target)]]")
        context.showToast(ToastItemModel(id: "knowledge.copy.\(page.id)", title: "Wikilink copied", tone: .success))
    }

    func copyPageLink(page: KnowledgePage, in context: NativeScreenContext) {
        let href = KnowledgeShellLogic.pageHref(id: page.id, title: page.title)
        context.copyToClipboard(context.resolvedURL(href)?.absoluteString ?? href)
        context.showToast(ToastItemModel(id: "knowledge.link.\(page.id)", title: "Link copied", tone: .success))
    }

    func refreshAll(in context: NativeScreenContext) {
        Task {
            _ = await context.store.refetch(treeListRequest)
            _ = await context.store.refetch(Self.attachmentsRequest)
            await loadFullTreeIfNeeded(in: context)
            if case .page(let id) = activeDestination {
                _ = await context.store.refetch(KnowledgeAPI.getPage(id: id))
            }
        }
    }

    func showErrorToast(id: String, title: String, error: Error, in context: NativeScreenContext) {
        let message = (error as? APIError)?.userMessage ?? error.localizedDescription
        context.showToast(ToastItemModel(id: id, title: title, description: message, tone: .error))
    }
}
