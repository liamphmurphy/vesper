import CoreServices
import Foundation
import VesperCore

/// Watches mounted local Markdown / Obsidian folders with macOS FSEvents and
/// executes client-driven 3-way Knowledge syncs when local files or remote pages change.
///
/// Path filtering, binding reconciliation, debounce generation tracking, in-flight
/// gating, echo-suppression hashes, and pure-Rust 3-way Markdown + YAML frontmatter
/// merging live in `vesper-client-knowledge` (`KnFolderSyncEngine`, `knFolderSyncPlanThreeWay`).
@MainActor
final class FolderSyncWatcher {
    private final class StreamBox {
        let syncId: String
        let path: String
        weak var owner: FolderSyncWatcher?
        var stream: FSEventStreamRef?

        init(syncId: String, path: String, owner: FolderSyncWatcher) {
            self.syncId = syncId
            self.path = path
            self.owner = owner
        }
    }

    private struct RemoteManifestPageDTO: Decodable, Sendable {
        let pageId: String
        let relPath: String
        let versionId: String
        let sha256: String
        let content: String

        enum CodingKeys: String, CodingKey {
            case pageId = "page_id"
            case relPath = "rel_path"
            case versionId = "version_id"
            case sha256
            case content
        }
    }

    private struct RemoteManifestWatermarkDTO: Decodable, Sendable {
        let relPath: String
        let pageId: String?
        let lastDiskHash: String
        let lastVesperHash: String
        let baseContent: String?

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case pageId = "page_id"
            case lastDiskHash = "last_disk_hash"
            case lastVesperHash = "last_vesper_hash"
            case baseContent = "base_content"
        }
    }

    private struct RemoteManifestResponseDTO: Decodable, Sendable {
        let syncId: String
        let knowledgePrefix: String
        let direction: String
        let conflictPolicy: String
        let enabled: Bool
        let pages: [RemoteManifestPageDTO]
        let watermarks: [RemoteManifestWatermarkDTO]

        enum CodingKeys: String, CodingKey {
            case syncId = "sync_id"
            case knowledgePrefix = "knowledge_prefix"
            case direction
            case conflictPolicy = "conflict_policy"
            case enabled
            case pages
            case watermarks
        }
    }

    private struct BatchUpsertPageDTO: Encodable, Sendable {
        let relPath: String
        let content: String
        let diskSha256: String
        let baseVersionId: String?

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case content
            case diskSha256 = "disk_sha256"
            case baseVersionId = "base_version_id"
        }
    }

    private struct BatchDeletePageDTO: Encodable, Sendable {
        let relPath: String
        let pageId: String
        let baseVersionId: String?

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case pageId = "page_id"
            case baseVersionId = "base_version_id"
        }
    }

    private struct BatchConflictSuggestionDTO: Encodable, Sendable {
        let relPath: String
        let pageId: String?
        let localContent: String
        let remoteVersionId: String?
        let diskSha256: String?
        let vesperSha256: String?

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case pageId = "page_id"
            case localContent = "local_content"
            case remoteVersionId = "remote_version_id"
            case diskSha256 = "disk_sha256"
            case vesperSha256 = "vesper_sha256"
        }
    }

    private struct BatchWatermarkDTO: Encodable, Sendable {
        let relPath: String
        let pageId: String?
        let diskSha256: String
        let vesperSha256: String

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case pageId = "page_id"
            case diskSha256 = "disk_sha256"
            case vesperSha256 = "vesper_sha256"
        }
    }

    private struct BatchApplyRequestDTO: Encodable, Sendable {
        var upsertPages: [BatchUpsertPageDTO] = []
        var deletePages: [BatchDeletePageDTO] = []
        var conflictSuggestions: [BatchConflictSuggestionDTO] = []
        var watermarks: [BatchWatermarkDTO] = []
        var deleteWatermarks: [String] = []

        var isEmpty: Bool {
            upsertPages.isEmpty
                && deletePages.isEmpty
                && conflictSuggestions.isEmpty
                && watermarks.isEmpty
                && deleteWatermarks.isEmpty
        }

        enum CodingKeys: String, CodingKey {
            case upsertPages = "upsert_pages"
            case deletePages = "delete_pages"
            case conflictSuggestions = "conflict_suggestions"
            case watermarks
            case deleteWatermarks = "delete_watermarks"
        }
    }

    private struct BatchReportDTO: Decodable, Sendable {
        let pulled: Int64?
        let pushed: Int64?
        let deleted: Int64?
        let conflicts: Int64?
    }

    private struct BatchConflictBackupDTO: Decodable, Sendable {
        let relPath: String
        let conflictPath: String

        enum CodingKeys: String, CodingKey {
            case relPath = "rel_path"
            case conflictPath = "conflict_path"
        }
    }

    private struct BatchApplyResponseDTO: Decodable, Sendable {
        let syncId: String
        let report: BatchReportDTO?
        let conflictBackups: [BatchConflictBackupDTO]?

        enum CodingKeys: String, CodingKey {
            case syncId = "sync_id"
            case report
            case conflictBackups = "conflict_backups"
        }
    }

    nonisolated private static let maxMarkdownBytes = 2 * 1024 * 1024
    nonisolated private static let maxScannedFiles = 2_000

    private let engine = KnFolderSyncEngine.withDefaults()
    private var client: APIClient?
    private weak var store: QueryStore?
    private var activeBoxes: [String: StreamBox] = [:]
    private var debounceTasks: [String: Task<Void, Never>] = [:]
    private var refreshTask: Task<Void, Never>?

    /// Number of local folders currently watched via FSEvents.
    private(set) var watchedCount: Int = 0
    /// Notified whenever the map of watched local folder paths changes.
    var onWatchedPathsChanged: (([String: String]) -> Void)?

    /// Current watched folder paths keyed by binding ID, with `"default"` pointing at the first path.
    var watchedPaths: [String: String] {
        var map: [String: String] = [:]
        for (syncId, box) in activeBoxes {
            map[syncId] = box.path
        }
        if let first = activeBoxes.values.sorted(by: { $0.syncId < $1.syncId }).first {
            map["default"] = first.path
        }
        return map
    }

    private var pollTask: Task<Void, Never>?

    // A server binding alone must never grant access to a path on this Mac.
    private func approvalKey(_ id: String) -> String {
        "folderSync.\(client?.baseURL.absoluteString ?? "").\(id)"
    }

    func approve(id: String, path: String) {
        UserDefaults.standard.set(path, forKey: approvalKey(id))
    }

    func forget(id: String) {
        UserDefaults.standard.removeObject(forKey: approvalKey(id))
    }

    func watches(id: String, path: String) -> Bool {
        activeBoxes[id]?.path == path
    }

    nonisolated static func validRoot(_ path: String) -> Bool {
        let url = URL(fileURLWithPath: path, isDirectory: true)
        return path.hasPrefix("/") && url.resolvingSymlinksInPath().path == path
            && url.standardizedFileURL.path == path && path != NSHomeDirectory()
            && path != "/" && FileManager.default.isReadableFile(atPath: path)
            && (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
    }

    func start(client: APIClient, store: QueryStore) {
        stop()
        self.client = client
        self.store = store
        refreshBindings()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(15)) } catch { return }
                guard let self else { return }
                for id in Array(self.activeBoxes.keys) where self.debounceTasks[id] == nil {
                    self.scheduleImmediateThreeWaySync(syncId: id)
                }
            }
        }
    }

    func stop() {
        pollTask?.cancel()
        pollTask = nil
        refreshTask?.cancel()
        refreshTask = nil
        for task in debounceTasks.values {
            task.cancel()
        }
        debounceTasks.removeAll()
        for box in activeBoxes.values {
            tearDown(box)
        }
        activeBoxes.removeAll()
        engine.reset()
        watchedCount = 0
        onWatchedPathsChanged?([:])
        client = nil
        store = nil
    }

    /// Reloads the list of mounted folders from the API and reconciles active FSEvent streams.
    func refreshBindings() {
        guard let client else { return }
        refreshTask?.cancel()
        refreshTask = Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let res = try await apiFolderSyncList(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport()
                )
                guard !Task.isCancelled else { return }
                self.reconcile(syncs: res.syncs)
            } catch {
                // Non-fatal: bindings retry on reconnect or next refresh.
            }
        }
    }

    /// Reconciles active FSEvent streams against the latest folder sync bindings.
    func reconcile(syncs: [ApiKnowledgeFolderSync]) {
        reconcile(bindings: syncs.map {
            KnFolderSyncBinding(id: $0.id, localPath: $0.localPath, enabled: $0.enabled)
        })
    }

    func reconcile(syncs: [KnowledgeFolderSync]) {
        reconcile(bindings: syncs.map {
            KnFolderSyncBinding(id: $0.id, localPath: $0.localPath, enabled: $0.enabled)
        })
    }

    private func reconcile(bindings desired: [KnFolderSyncBinding]) {
        let plan = engine.reconcile(desired: desired.filter {
            UserDefaults.standard.string(forKey: approvalKey($0.id)) == $0.localPath
        })

        for id in plan.stopIds {
            if let box = activeBoxes.removeValue(forKey: id) {
                tearDown(box)
            }
            debounceTasks[id]?.cancel()
            debounceTasks.removeValue(forKey: id)
        }

        var newlyStartedIds: [String] = []
        for binding in plan.startBindings {
            guard Self.validRoot(binding.localPath) else { continue }
            if let box = makeStream(syncId: binding.id, path: binding.localPath) {
                activeBoxes[binding.id] = box
                engine.markStarted(syncId: binding.id, localPath: binding.localPath)
                newlyStartedIds.append(binding.id)
            }
        }

        watchedCount = Int(engine.watchedCount())
        onWatchedPathsChanged?(watchedPaths)

        for id in newlyStartedIds { scheduleImmediateThreeWaySync(syncId: id) }
    }

    private func scheduleImmediateThreeWaySync(syncId: String) {
        switch engine.onFsEvents(syncId: syncId, paths: ["__initial__.md"], nowMs: Self.nowMs()) {
        case .ignore:
            return
        case let .scheduleDebounce(_, generation):
            debounceTasks[syncId]?.cancel()
            debounceTasks[syncId] = Task { @MainActor [weak self] in
                guard !Task.isCancelled, let self else { return }
                await self.triggerSync(syncId: syncId, generation: generation)
            }
        }
    }

    private func makeStream(syncId: String, path: String) -> StreamBox? {
        let box = StreamBox(syncId: syncId, path: path, owner: self)
        let unmanaged = Unmanaged.passUnretained(box).toOpaque()
        var context = FSEventStreamContext(
            version: 0,
            info: unmanaged,
            retain: nil,
            release: nil,
            copyDescription: nil
        )
        let callback: FSEventStreamCallback = { _, clientCallBackInfo, numEvents, eventPaths, _, _ in
            guard let info = clientCallBackInfo else { return }
            let box = Unmanaged<StreamBox>.fromOpaque(info).takeUnretainedValue()
            let cfPaths = Unmanaged<CFArray>.fromOpaque(eventPaths).takeUnretainedValue()
            var paths: [String] = []
            paths.reserveCapacity(numEvents)
            for idx in 0..<numEvents {
                if let raw = CFArrayGetValueAtIndex(cfPaths, idx) {
                    let cfStr = Unmanaged<CFString>.fromOpaque(raw).takeUnretainedValue()
                    paths.append(cfStr as String)
                }
            }
            guard !paths.isEmpty else { return }
            let syncId = box.syncId
            Task { @MainActor [weak owner = box.owner] in
                owner?.handleFSEvents(syncId: syncId, paths: paths)
            }
        }

        let paths = [path as CFString] as CFArray
        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagUseCFTypes
                | kFSEventStreamCreateFlagFileEvents
                | kFSEventStreamCreateFlagNoDefer
        )
        guard let stream = FSEventStreamCreate(
            kCFAllocatorDefault,
            callback,
            &context,
            paths,
            FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            0.35,
            flags
        ) else {
            return nil
        }

        FSEventStreamSetDispatchQueue(stream, DispatchQueue.global(qos: .utility))
        guard FSEventStreamStart(stream) else {
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
            return nil
        }
        box.stream = stream
        return box
    }

    private func tearDown(_ box: StreamBox) {
        guard let stream = box.stream else { return }
        FSEventStreamStop(stream)
        FSEventStreamInvalidate(stream)
        FSEventStreamRelease(stream)
        box.stream = nil
    }

    private func handleFSEvents(syncId: String, paths: [String]) {
        let relevant = knFolderSyncFilterRelevantPaths(paths: paths)
        guard !relevant.isEmpty else { return }

        // Suppress delayed FSEvents deliveries matching exact SHA-256 hashes written by Vesper.
        if let rootPath = activeBoxes[syncId]?.path,
           allEventsMatchSuppressedEchoHashes(syncId: syncId, rootPath: rootPath, eventPaths: relevant)
        {
            return
        }

        switch engine.onFsEvents(syncId: syncId, paths: relevant, nowMs: Self.nowMs()) {
        case .ignore:
            return
        case let .scheduleDebounce(delayMs, generation):
            debounceTasks[syncId]?.cancel()
            debounceTasks[syncId] = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(Int64(delayMs)))
                guard !Task.isCancelled, let self else { return }
                await self.triggerSync(syncId: syncId, generation: generation)
            }
        }
    }

    private func allEventsMatchSuppressedEchoHashes(
        syncId: String,
        rootPath: String,
        eventPaths: [String]
    ) -> Bool {
        let rootURL = URL(fileURLWithPath: rootPath, isDirectory: true).standardizedFileURL
        let rootPrefix = rootURL.path.hasSuffix("/") ? rootURL.path : rootURL.path + "/"
        var checkedAny = false

        for raw in eventPaths {
            let fileURL = URL(fileURLWithPath: raw).standardizedFileURL
            guard fileURL.path.hasPrefix(rootPrefix) else { return false }
            let relPath = String(fileURL.path.dropFirst(rootPrefix.count))
            let lower = relPath.lowercased()
            guard lower.hasSuffix(".md") || lower.hasSuffix(".markdown") else { return false }
            guard let data = try? Data(contentsOf: fileURL),
                  data.count <= Self.maxMarkdownBytes,
                  let content = String(data: data, encoding: .utf8)
            else {
                return false
            }
            let digest = knFolderSyncSha256(content: content)
            guard engine.consumeEchoHash(syncId: syncId, relPath: relPath, sha256: digest) else {
                return false
            }
            checkedAny = true
        }
        return checkedAny
    }

    private func triggerSync(syncId: String, generation: UInt64) async {
        guard let client, engine.tryBeginSync(syncId: syncId, generation: generation) else { return }
        defer {
            engine.finishSync(syncId: syncId, nowMs: Self.nowMs())
        }

        defer { debounceTasks.removeValue(forKey: syncId) }
        guard let rootPath = activeBoxes[syncId]?.path else { return }
        do {
            try await runClientThreeWaySync(client: client, syncId: syncId, rootPath: rootPath)
        } catch {
            // Leave watermarks intact. The next client poll retries.
        }
    }

    func syncNow(id: String) async throws {
        guard let client, let path = activeBoxes[id]?.path,
              case let .scheduleDebounce(_, generation) = engine.onFsEvents(
                  syncId: id, paths: ["manual.md"], nowMs: UInt64.max
              ), engine.tryBeginSync(syncId: id, generation: generation)
        else { throw CocoaError(.fileReadUnknown) }
        defer { engine.finishSync(syncId: id, nowMs: Self.nowMs()) }
        try await runClientThreeWaySync(client: client, syncId: id, rootPath: path)
    }

    // MARK: - Client-Driven 3-Way Sync (`/manifest` -> `knFolderSyncPlanThreeWay` -> `/batch`)

    private func runClientThreeWaySync(
        client: APIClient,
        syncId: String,
        rootPath: String
    ) async throws {
        let escapedId = syncId.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? syncId
        let manifest: RemoteManifestResponseDTO = try await client.get(
            "/api/v1/knowledge/folder-syncs/\(escapedId)/manifest",
            as: RemoteManifestResponseDTO.self,
            timeout: 30
        )
        guard manifest.enabled, self.client === client, watches(id: syncId, path: rootPath) else { throw CancellationError() }

        let localFiles = try await Task.detached(priority: .utility) {
            try Self.scanLocalMarkdownFiles(rootPath: rootPath)
        }.value

        try Task.checkCancellation()
        guard self.client === client, watches(id: syncId, path: rootPath), Self.validRoot(rootPath) else {
            throw CancellationError()
        }
        let watermarks: [KnSyncWatermark] = manifest.watermarks.map { wm in
            let fallbackBase = self.engine.cachedBaseSnapshot(syncId: syncId, relPath: wm.relPath)
            return KnSyncWatermark(
                relPath: wm.relPath,
                pageId: wm.pageId,
                lastDiskHash: wm.lastDiskHash,
                lastVesperHash: wm.lastVesperHash,
                baseContent: wm.baseContent ?? fallbackBase
            )
        }
        let remotePages: [KnRemoteSyncPage] = manifest.pages.map { page in
            KnRemoteSyncPage(
                pageId: page.pageId,
                relPath: page.relPath,
                versionId: page.versionId,
                sha256: page.sha256,
                content: page.content
            )
        }
        let remoteHashByRel: [String: String] = Dictionary(
            uniqueKeysWithValues: manifest.pages.map { ($0.relPath, $0.sha256) }
        )
        let localContentByRel: [String: String] = Dictionary(
            uniqueKeysWithValues: localFiles.map { ($0.relPath, $0.content) }
        )

        let plan = knFolderSyncPlanThreeWay(
            watermarks: watermarks,
            localFiles: localFiles,
            remotePages: remotePages
        )

        let allowDiskToVesper = manifest.direction == "bidirectional" || manifest.direction == "pull_only"
        let allowVesperToDisk = manifest.direction == "bidirectional" || manifest.direction == "push_only"

        var batch = BatchApplyRequestDTO()
        var wroteLocalCount: UInt64 = 0
        var localContentForConflict: [String: String] = [:]

        for entry in plan.entries {
            switch entry.action {
            case .noop:
                if let converged = localContentByRel[entry.relPath] {
                    engine.recordBaseSnapshot(syncId: syncId, relPath: entry.relPath, content: converged)
                }

            case let .pushLocal(content, sha256, baseVersionId):
                guard allowDiskToVesper else { continue }
                batch.upsertPages.append(BatchUpsertPageDTO(
                    relPath: entry.relPath,
                    content: content,
                    diskSha256: sha256,
                    baseVersionId: baseVersionId
                ))
                engine.recordBaseSnapshot(syncId: syncId, relPath: entry.relPath, content: content)

            case let .deleteRemote(pageId, baseVersionId):
                guard allowDiskToVesper else { continue }
                batch.deletePages.append(BatchDeletePageDTO(
                    relPath: entry.relPath,
                    pageId: pageId,
                    baseVersionId: baseVersionId
                ))
                engine.removeBaseSnapshot(syncId: syncId, relPath: entry.relPath)

            case let .writeLocal(content, sha256, pageId, _):
                guard allowVesperToDisk else { continue }
                engine.recordEchoHash(syncId: syncId, relPath: entry.relPath, sha256: sha256)
                if Self.writeMarkdownAtomically(rootPath: rootPath, relPath: entry.relPath, content: content) {
                    engine.recordBaseSnapshot(syncId: syncId, relPath: entry.relPath, content: content)
                    batch.watermarks.append(BatchWatermarkDTO(
                        relPath: entry.relPath,
                        pageId: pageId,
                        diskSha256: sha256,
                        vesperSha256: sha256
                    ))
                    wroteLocalCount += 1
                } else { throw CocoaError(.fileWriteUnknown) }

            case .deleteLocal:
                guard allowVesperToDisk else { continue }
                if Self.removeMarkdownRegularFile(rootPath: rootPath, relPath: entry.relPath) {
                    engine.removeBaseSnapshot(syncId: syncId, relPath: entry.relPath)
                    batch.deleteWatermarks.append(entry.relPath)
                    wroteLocalCount += 1
                } else { throw CocoaError(.fileWriteUnknown) }

            case let .mergedBoth(mergedContent, mergedSha256, _, baseVersionId):
                if allowVesperToDisk {
                    engine.recordEchoHash(syncId: syncId, relPath: entry.relPath, sha256: mergedSha256)
                    guard Self.writeMarkdownAtomically(
                        rootPath: rootPath,
                        relPath: entry.relPath,
                        content: mergedContent
                    ) else { throw CocoaError(.fileWriteUnknown) }
                    wroteLocalCount += 1
                }
                if allowDiskToVesper {
                    batch.upsertPages.append(BatchUpsertPageDTO(
                        relPath: entry.relPath,
                        content: mergedContent,
                        diskSha256: mergedSha256,
                        baseVersionId: baseVersionId
                    ))
                }
                engine.recordBaseSnapshot(syncId: syncId, relPath: entry.relPath, content: mergedContent)

            case let .proposeConflictSuggestion(localContent, _, pageId, remoteVersionId):
                guard allowDiskToVesper else { continue }
                let diskHash = localContent.isEmpty ? nil : knFolderSyncSha256(content: localContent)
                if !localContent.isEmpty { localContentForConflict[entry.relPath] = localContent }
                batch.conflictSuggestions.append(BatchConflictSuggestionDTO(
                    relPath: entry.relPath,
                    pageId: pageId,
                    localContent: localContent,
                    remoteVersionId: remoteVersionId,
                    diskSha256: diskHash,
                    vesperSha256: remoteHashByRel[entry.relPath]
                ))
            }
        }

        var serverPulled: UInt64 = 0
        var serverPushed: UInt64 = wroteLocalCount
        var serverConflicts: UInt64 = 0

        if !batch.isEmpty {
            let payload = try JSONEncoder().encode(batch)
            let rawResponse = try await client.request(
                "POST",
                "/api/v1/knowledge/folder-syncs/\(escapedId)/batch",
                body: payload,
                timeout: 30
            )
            let decodedResponse = try? JSONDecoder().decode(BatchApplyResponseDTO.self, from: rawResponse)
            // The server records the backup path but never touches this folder, so
            // the local copy of each conflicted file is written here.
            for backup in decodedResponse?.conflictBackups ?? [] {
                guard let local = localContentForConflict[backup.relPath],
                      backup.conflictPath.contains(".vesper-conflict-"),
                      watches(id: syncId, path: rootPath)
                else { continue }
                _ = Self.writeMarkdownAtomically(
                    rootPath: rootPath,
                    relPath: backup.conflictPath,
                    content: local,
                    allowConflictBackup: true
                )
            }
            if let decoded = decodedResponse,
               let rep = decoded.report
            {
                serverPulled = UInt64(max(0, rep.pulled ?? 0)) + UInt64(max(0, rep.deleted ?? 0))
                serverPushed = max(serverPushed, UInt64(max(0, rep.pushed ?? 0)))
                serverConflicts = UInt64(max(0, rep.conflicts ?? 0))
            } else {
                serverPulled = UInt64(batch.upsertPages.count + batch.deletePages.count)
                serverConflicts = UInt64(batch.conflictSuggestions.count)
            }
        }

        if knFolderSyncShouldInvalidate(
            pulled: serverPulled,
            pushed: serverPushed,
            conflicts: serverConflicts
        ) {
            store?.invalidate(KnowledgeAPI.invalidation)
        }
        if let store, !batch.isEmpty || wroteLocalCount > 0 {
            _ = await store.refetch(FolderSyncAPI.list())
        }
    }

    // MARK: - Symlink-Safe Local Disk Scanning & Atomic Writes

    nonisolated static func scanLocalMarkdownFiles(rootPath: String) throws -> [KnLocalSyncFile] {
        let fm = FileManager.default
        let rootURL = URL(fileURLWithPath: rootPath, isDirectory: true).standardizedFileURL
        guard validRoot(rootPath) else { throw CocoaError(.fileReadNoPermission) }

        var results: [KnLocalSyncFile] = []
        var dirStack: [String] = [""]
        let keys: Set<URLResourceKey> = [
            .isRegularFileKey,
            .isDirectoryKey,
            .isSymbolicLinkKey,
            .fileSizeKey,
        ]

        while let relDir = dirStack.popLast() {
            let dirURL = relDir.isEmpty ? rootURL : rootURL.appendingPathComponent(relDir, isDirectory: true)
            let items = try fm.contentsOfDirectory(
                at: dirURL,
                includingPropertiesForKeys: Array(keys),
                options: [.skipsPackageDescendants]
            )

            let sorted = items.sorted { $0.lastPathComponent < $1.lastPathComponent }
            var subdirs: [String] = []

            for itemURL in sorted {
                let name = itemURL.lastPathComponent
                if name.hasPrefix(".") || name == "node_modules" || name == "__MACOSX" {
                    continue
                }
                if name.contains(".vesper-sync-") || name.contains(".vesper-conflict-") {
                    continue
                }
                let vals = try itemURL.resourceValues(forKeys: keys)
                guard vals.isSymbolicLink != true else { throw CocoaError(.fileReadNoPermission) }
                let relPath = relDir.isEmpty ? name : "\(relDir)/\(name)"

                if vals.isDirectory == true {
                    subdirs.append(relPath)
                    continue
                }
                guard vals.isRegularFile == true else { continue }

                let lower = name.lowercased()
                guard lower.hasSuffix(".md") || lower.hasSuffix(".markdown") else { continue }
                guard results.count < maxScannedFiles, (vals.fileSize ?? 0) <= maxMarkdownBytes else {
                    throw CocoaError(.fileReadTooLarge)
                }
                let data = try Data(contentsOf: itemURL)
                guard data.count <= maxMarkdownBytes, let content = String(data: data, encoding: .utf8) else {
                    throw CocoaError(.fileReadCorruptFile)
                }
                let sha256 = knFolderSyncSha256(content: content)
                results.append(KnLocalSyncFile(relPath: relPath, sha256: sha256, content: content))
            }

            for sub in subdirs.reversed() {
                dirStack.append(sub)
            }
        }

        results.sort { $0.relPath < $1.relPath }
        return results
    }

    nonisolated private static func sanitizeRelativeComponents(_ relPath: String) -> [String]? {
        let trimmed = relPath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              !trimmed.hasPrefix("/"),
              !trimmed.hasSuffix("/"),
              !trimmed.contains("\\"),
              !trimmed.contains("\0")
        else {
            return nil
        }
        let parts = trimmed.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        guard !parts.isEmpty,
              parts.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." && !$0.hasPrefix(".") })
        else {
            return nil
        }
        return parts
    }

    nonisolated private static func writeMarkdownAtomically(
        rootPath: String,
        relPath: String,
        content: String,
        allowConflictBackup: Bool = false
    ) -> Bool {
        // Conflict backups carry a name the watcher deliberately ignores, so they
        // skip the relevance filter but still go through the same path checks.
        guard validRoot(rootPath), allowConflictBackup || isRelevantMarkdownPath(relPath), let parts = sanitizeRelativeComponents(relPath) else { return false }
        let fm = FileManager.default
        var currentDir = URL(fileURLWithPath: rootPath, isDirectory: true).standardizedFileURL

        for dirComp in parts.dropLast() {
            currentDir.appendPathComponent(dirComp, isDirectory: true)
            if fm.fileExists(atPath: currentDir.path) {
                guard let vals = try? currentDir.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
                      vals.isDirectory == true,
                      vals.isSymbolicLink != true
                else {
                    return false
                }
            } else {
                do {
                    try fm.createDirectory(at: currentDir, withIntermediateDirectories: false)
                } catch {
                    return false
                }
            }
        }

        guard let fileName = parts.last else { return false }
        let dstURL = currentDir.appendingPathComponent(fileName, isDirectory: false)
        if fm.fileExists(atPath: dstURL.path) {
            guard let vals = try? dstURL.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey]),
                  vals.isRegularFile == true,
                  vals.isSymbolicLink != true
            else {
                return false
            }
        }

        let tmpURL = currentDir.appendingPathComponent(".vesper-sync-\(UUID().uuidString).tmp", isDirectory: false)
        do {
            try Data(content.utf8).write(to: tmpURL, options: .withoutOverwriting)
            if fm.fileExists(atPath: dstURL.path) {
                _ = try fm.replaceItemAt(dstURL, withItemAt: tmpURL)
            } else {
                try fm.moveItem(at: tmpURL, to: dstURL)
            }
            return true
        } catch {
            try? fm.removeItem(at: tmpURL)
            return false
        }
    }

    nonisolated private static func removeMarkdownRegularFile(rootPath: String, relPath: String) -> Bool {
        guard validRoot(rootPath), isRelevantMarkdownPath(relPath), let parts = sanitizeRelativeComponents(relPath) else { return false }
        let fm = FileManager.default
        var targetURL = URL(fileURLWithPath: rootPath, isDirectory: true).standardizedFileURL
        for comp in parts {
            targetURL.appendPathComponent(comp)
            if let vals = try? targetURL.resourceValues(forKeys: [.isSymbolicLinkKey]),
               vals.isSymbolicLink == true
            {
                return false
            }
        }
        guard fm.fileExists(atPath: targetURL.path) else { return true }
        guard let vals = try? targetURL.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey]),
              vals.isRegularFile == true,
              vals.isSymbolicLink != true
        else {
            return false
        }
        do {
            try fm.removeItem(at: targetURL)
            return true
        } catch {
            return false
        }
    }

    private static func nowMs() -> UInt64 {
        UInt64(max(0, Date().timeIntervalSince1970 * 1000))
    }

    nonisolated static func isRelevantMarkdownPath(_ rawPath: String) -> Bool {
        knFolderSyncIsRelevantPath(rawPath: rawPath)
    }
}
