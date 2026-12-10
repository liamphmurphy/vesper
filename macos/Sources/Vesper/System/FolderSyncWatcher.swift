import CoreServices
import Foundation
import VesperCore

/// Watches mounted local Markdown / Obsidian folders with macOS FSEvents and
/// triggers immediate two-way Knowledge syncs when local files change.
///
/// The Rust server also runs a 15-second fallback polling loop; this watcher gives
/// sub-second responsiveness when editing notes in Neovim, Obsidian, or any
/// desktop editor on macOS.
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

    private var client: APIClient?
    private weak var store: QueryStore?
    private var activeBoxes: [String: StreamBox] = [:]
    private var debounceTasks: [String: Task<Void, Never>] = [:]
    private var inFlightSyncIds: Set<String> = []
    private var lastSyncCompletedAt: [String: Date] = [:]
    private var refreshTask: Task<Void, Never>?

    /// Number of local folders currently watched via FSEvents.
    private(set) var watchedCount: Int = 0

    func start(client: APIClient, store: QueryStore) {
        stop()
        self.client = client
        self.store = store
        refreshBindings()
    }

    func stop() {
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
        inFlightSyncIds.removeAll()
        watchedCount = 0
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
                let res = try await client.send(FolderSyncAPI.list())
                guard !Task.isCancelled else { return }
                self.reconcile(syncs: res.syncs)
            } catch {
                // Non-fatal: the server's 15s polling loop remains active.
            }
        }
    }

    /// Reconciles active FSEvent streams against the latest folder sync bindings.
    func reconcile(syncs: [KnowledgeFolderSync]) {
        let enabled = syncs.filter { $0.enabled && !$0.localPath.isEmpty }
        let desiredById = Dictionary(uniqueKeysWithValues: enabled.map { ($0.id, $0.localPath) })

        // Stop removed or changed paths.
        for (id, box) in activeBoxes {
            if desiredById[id] != box.path {
                tearDown(box)
                activeBoxes.removeValue(forKey: id)
                debounceTasks[id]?.cancel()
                debounceTasks.removeValue(forKey: id)
            }
        }

        // Start new streams.
        for (id, path) in desiredById {
            guard activeBoxes[id] == nil else { continue }
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir), isDir.boolValue else {
                continue
            }
            if let box = makeStream(syncId: id, path: path) {
                activeBoxes[id] = box
            }
        }

        watchedCount = activeBoxes.count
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
            var relevant = false
            for idx in 0..<numEvents {
                if let raw = CFArrayGetValueAtIndex(cfPaths, idx) {
                    let cfStr = Unmanaged<CFString>.fromOpaque(raw).takeUnretainedValue()
                    let path = cfStr as String
                    if FolderSyncWatcher.isRelevantMarkdownPath(path) {
                        relevant = true
                        break
                    }
                }
            }
            guard relevant else { return }
            let syncId = box.syncId
            Task { @MainActor [weak owner = box.owner] in
                owner?.scheduleSync(for: syncId)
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

    private func scheduleSync(for syncId: String) {
        // Ignore our own echo writes immediately after completing a sync.
        if let completedAt = lastSyncCompletedAt[syncId], Date().timeIntervalSince(completedAt) < 1.2 {
            return
        }
        debounceTasks[syncId]?.cancel()
        debounceTasks[syncId] = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(650))
            guard !Task.isCancelled, let self else { return }
            await self.triggerSync(syncId: syncId)
        }
    }

    private func triggerSync(syncId: String) async {
        guard let client, !inFlightSyncIds.contains(syncId) else { return }
        inFlightSyncIds.insert(syncId)
        defer {
            inFlightSyncIds.remove(syncId)
            lastSyncCompletedAt[syncId] = Date()
        }
        do {
            let res = try await client.send(FolderSyncAPI.syncNow(id: syncId))
            if let report = res.report, (report.pulled > 0 || report.pushed > 0 || report.conflicts > 0) {
                store?.invalidate(KnowledgeAPI.invalidation)
            }
            if let store {
                _ = await store.refetch(FolderSyncAPI.list())
            }
        } catch {
            // Leave error reporting to the sync record itself.
        }
    }

    nonisolated static func isRelevantMarkdownPath(_ rawPath: String) -> Bool {
        let components = rawPath.split(separator: "/")
        for comp in components {
            if comp.hasPrefix(".") {
                return false
            }
            if comp.contains(".vesper-sync-") || comp.contains(".vesper-conflict-") {
                return false
            }
        }
        let lower = rawPath.lowercased()
        if lower.hasSuffix(".md") || lower.hasSuffix(".markdown") {
            return true
        }
        // Directory create/rename events don't carry an extension; allow them so new subfolders sync.
        let last = components.last.map(String.init) ?? ""
        return !last.contains(".")
    }
}
