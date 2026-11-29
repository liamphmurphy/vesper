import Foundation
import SQLite3

/// Governs which API responses may be persisted to the local-first SQLite read cache.
/// Secrets, credentials, auth flows, transient streams, and temporary chats are NEVER written to disk.
public enum QueryCachePolicy {
    public static let maxEntryBytes = 2 * 1024 * 1024

    private static let excludedTopSegments: Set<String> = [
        "secrets",
        "api-secrets",
        "api-secret-approvals",
        "api-secret-proposals",
        "credentials",
        "auth",
        "sign-in",
        "sign-ins",
        "backup",
        "export",
        "events",
        "runner",
    ]

    public static func isCacheable(method: String, key: QueryKey) -> Bool {
        guard method.uppercased() == "GET" else { return false }
        guard let first = key.segments.first?.lowercased() else { return false }
        if excludedTopSegments.contains(first) { return false }
        // Exclude sensitive nested endpoints (Mail Butler credentials/config, companion pairing, secret approvals).
        if first == "mail" && key.segments.count >= 2 && key.segments[1].lowercased() == "account" {
            return false
        }
        if first == "companion" && key.segments.count >= 2 {
            let sub = key.segments[1].lowercased()
            if sub == "pair" || sub == "devices" || sub == "pairing" { return false }
        }
        if first == "runs" && key.segments.contains("events") {
            return false
        }
        if key.segments.contains("relay") || key.segments.contains("secret-approvals") || key.segments.contains("secrets") {
            return false
        }
        return true
    }

    /// Sanitizes JSON payloads before persisting and discovers temporary chat IDs that must never hit disk.
    /// Returns `nil` when the response must be excluded from disk cache.
    public static func sanitize(
        key: QueryKey,
        data: Data,
        excludedChatIDs: inout Set<String>,
        newlyExcludedChatIDs: inout [String]
    ) -> Data? {
        guard !data.isEmpty, data.count <= maxEntryBytes else { return nil }
        guard let first = key.segments.first?.lowercased() else { return data }

        if first == "chats" {
            if key.segments.count >= 2 {
                let chatId = key.segments[1].removingPercentEncoding ?? key.segments[1]
                if excludedChatIDs.contains(chatId) {
                    return nil
                }
                // Single chat session detail: detect `"temporary": true`.
                if key.segments.count == 2,
                   let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                   (obj["temporary"] as? Bool) == true {
                    if excludedChatIDs.insert(chatId).inserted {
                        newlyExcludedChatIDs.append(chatId)
                    }
                    return nil
                }
            } else if var obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                      let chats = obj["chats"] as? [[String: Any]] {
                var filtered: [[String: Any]] = []
                filtered.reserveCapacity(chats.count)
                var stripped = false
                for chat in chats {
                    if (chat["temporary"] as? Bool) == true {
                        stripped = true
                        if let id = chat["id"] as? String, !id.isEmpty, excludedChatIDs.insert(id).inserted {
                            newlyExcludedChatIDs.append(id)
                        }
                    } else {
                        filtered.append(chat)
                    }
                }
                if stripped {
                    obj["chats"] = filtered
                    return try? JSONSerialization.data(withJSONObject: obj)
                }
            }
        }
        return data
    }
}

/// Compact local SQLite snapshot cache backing `QueryStore` for sub-150ms cold starts and offline reads.
/// Uses WAL mode, `0600` file permissions, namespace isolation, and automatic LRU size capping.
public final class QuerySnapshotCache: @unchecked Sendable {
    private static let sqliteTransient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

    private let lock = NSLock()
    private let databaseURL: URL
    private let maxBytes: Int
    private var namespace: String
    private var db: OpaquePointer?
    private var excludedChatIDs: Set<String> = []
    private var writeCount = 0

    public init?(databaseURL: URL, namespace: String = "local", maxBytes: Int = 64 * 1024 * 1024) {
        self.databaseURL = databaseURL
        self.namespace = namespace
        self.maxBytes = max(1024 * 1024, maxBytes)
        do {
            try FileManager.default.createDirectory(
                at: databaseURL.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
        } catch {
            return nil
        }

        var handle: OpaquePointer?
        let flags = SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX
        guard sqlite3_open_v2(databaseURL.path, &handle, flags, nil) == SQLITE_OK, let handle else {
            if let handle { sqlite3_close(handle) }
            return nil
        }
        self.db = handle
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: databaseURL.path)

        let setupSQL = """
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA temp_store = MEMORY;
        CREATE TABLE IF NOT EXISTS query_snapshots (
            namespace  TEXT NOT NULL,
            cache_key  TEXT NOT NULL,
            payload    BLOB NOT NULL,
            updated_at REAL NOT NULL,
            size_bytes INTEGER NOT NULL,
            PRIMARY KEY (namespace, cache_key)
        );
        CREATE INDEX IF NOT EXISTS idx_query_snapshots_lru
            ON query_snapshots(namespace, updated_at);
        """
        guard sqlite3_exec(handle, setupSQL, nil, nil, nil) == SQLITE_OK else {
            sqlite3_close(handle)
            self.db = nil
            return nil
        }
    }

    deinit {
        lock.lock()
        if let db {
            sqlite3_close(db)
            self.db = nil
        }
        lock.unlock()
    }

    public var currentNamespace: String {
        lock.lock()
        defer { lock.unlock() }
        return namespace
    }

    public func switchNamespace(_ next: String) {
        lock.lock()
        defer { lock.unlock() }
        if namespace != next {
            namespace = next
            excludedChatIDs.removeAll()
        }
    }

    /// True when at least one cached snapshot exists in the active namespace.
    public var hasAnyEntries: Bool {
        lock.lock()
        defer { lock.unlock() }
        guard let db else { return false }
        var stmt: OpaquePointer?
        let sql = "SELECT 1 FROM query_snapshots WHERE namespace = ? LIMIT 1;"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let stmt else { return false }
        defer { sqlite3_finalize(stmt) }
        sqlite3_bind_text(stmt, 1, namespace, -1, Self.sqliteTransient)
        return sqlite3_step(stmt) == SQLITE_ROW
    }

    public func load(key: QueryKey) -> (data: Data, updatedAt: Date)? {
        lock.lock()
        defer { lock.unlock() }
        guard let db else { return nil }
        if key.segments.first?.lowercased() == "chats", key.segments.count >= 2 {
            let chatId = key.segments[1].removingPercentEncoding ?? key.segments[1]
            if excludedChatIDs.contains(chatId) { return nil }
        }
        var stmt: OpaquePointer?
        let sql = "SELECT payload, updated_at FROM query_snapshots WHERE namespace = ? AND cache_key = ? LIMIT 1;"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let stmt else { return nil }
        defer { sqlite3_finalize(stmt) }
        sqlite3_bind_text(stmt, 1, namespace, -1, Self.sqliteTransient)
        sqlite3_bind_text(stmt, 2, key.description, -1, Self.sqliteTransient)
        guard sqlite3_step(stmt) == SQLITE_ROW else { return nil }
        let byteCount = Int(sqlite3_column_bytes(stmt, 0))
        guard let ptr = sqlite3_column_blob(stmt, 0), byteCount > 0 else { return nil }
        let data = Data(bytes: ptr, count: byteCount)
        let ts = sqlite3_column_double(stmt, 1)
        return (data, Date(timeIntervalSince1970: ts))
    }

    public func save(key: QueryKey, method: String = "GET", data: Data, updatedAt: Date = Date()) {
        guard QueryCachePolicy.isCacheable(method: method, key: key) else { return }
        lock.lock()
        defer { lock.unlock() }
        guard let db else { return }

        var newlyExcluded: [String] = []
        let sanitized = QueryCachePolicy.sanitize(
            key: key,
            data: data,
            excludedChatIDs: &excludedChatIDs,
            newlyExcludedChatIDs: &newlyExcluded
        )
        for chatId in newlyExcluded {
            purgeChatLocked(id: chatId, db: db)
        }
        guard let payload = sanitized, !payload.isEmpty else { return }

        var stmt: OpaquePointer?
        let sql = """
        INSERT INTO query_snapshots(namespace, cache_key, payload, updated_at, size_bytes)
        VALUES(?, ?, ?, ?, ?)
        ON CONFLICT(namespace, cache_key) DO UPDATE SET
            payload = excluded.payload,
            updated_at = excluded.updated_at,
            size_bytes = excluded.size_bytes;
        """
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let stmt else { return }
        defer { sqlite3_finalize(stmt) }
        sqlite3_bind_text(stmt, 1, namespace, -1, Self.sqliteTransient)
        sqlite3_bind_text(stmt, 2, key.description, -1, Self.sqliteTransient)
        payload.withUnsafeBytes { raw in
            _ = sqlite3_bind_blob(stmt, 3, raw.baseAddress, Int32(payload.count), Self.sqliteTransient)
        }
        sqlite3_bind_double(stmt, 4, updatedAt.timeIntervalSince1970)
        sqlite3_bind_int64(stmt, 5, Int64(payload.count))
        _ = sqlite3_step(stmt)

        writeCount += 1
        if writeCount % 16 == 0 || payload.count > 128 * 1024 {
            enforceSizeCapLocked(db: db)
        }
    }

    public func purgeChat(id: String) {
        lock.lock()
        defer { lock.unlock() }
        excludedChatIDs.insert(id)
        guard let db else { return }
        purgeChatLocked(id: id, db: db)
    }

    public func clearNamespace(_ target: String? = nil) {
        lock.lock()
        defer { lock.unlock() }
        guard let db else { return }
        let ns = target ?? namespace
        var stmt: OpaquePointer?
        let sql = "DELETE FROM query_snapshots WHERE namespace = ?;"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let stmt else { return }
        defer { sqlite3_finalize(stmt) }
        sqlite3_bind_text(stmt, 1, ns, -1, Self.sqliteTransient)
        _ = sqlite3_step(stmt)
    }

    public func clearAll() {
        lock.lock()
        defer { lock.unlock() }
        excludedChatIDs.removeAll()
        guard let db else { return }
        _ = sqlite3_exec(db, "DELETE FROM query_snapshots;", nil, nil, nil)
    }

    private func purgeChatLocked(id: String, db: OpaquePointer) {
        var stmt: OpaquePointer?
        let sql = "DELETE FROM query_snapshots WHERE namespace = ? AND (cache_key = ? OR cache_key LIKE ? OR cache_key LIKE ?);"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK, let stmt else { return }
        defer { sqlite3_finalize(stmt) }
        sqlite3_bind_text(stmt, 1, namespace, -1, Self.sqliteTransient)
        sqlite3_bind_text(stmt, 2, "/chats/\(id)", -1, Self.sqliteTransient)
        sqlite3_bind_text(stmt, 3, "/chats/\(id)/%", -1, Self.sqliteTransient)
        sqlite3_bind_text(stmt, 4, "/chats/\(id)?%", -1, Self.sqliteTransient)
        _ = sqlite3_step(stmt)
    }

    private func enforceSizeCapLocked(db: OpaquePointer) {
        var sumStmt: OpaquePointer?
        let sumSQL = "SELECT COALESCE(SUM(size_bytes), 0) FROM query_snapshots WHERE namespace = ?;"
        guard sqlite3_prepare_v2(db, sumSQL, -1, &sumStmt, nil) == SQLITE_OK, let sumStmt else { return }
        sqlite3_bind_text(sumStmt, 1, namespace, -1, Self.sqliteTransient)
        var total: Int64 = 0
        if sqlite3_step(sumStmt) == SQLITE_ROW {
            total = sqlite3_column_int64(sumStmt, 0)
        }
        sqlite3_finalize(sumStmt)
        guard total > Int64(maxBytes) else { return }

        // Trim oldest entries until back under 85% of maxBytes.
        let target = Int64(Double(maxBytes) * 0.85)
        var listStmt: OpaquePointer?
        let listSQL = "SELECT cache_key, size_bytes FROM query_snapshots WHERE namespace = ? ORDER BY updated_at ASC;"
        guard sqlite3_prepare_v2(db, listSQL, -1, &listStmt, nil) == SQLITE_OK, let listStmt else { return }
        sqlite3_bind_text(listStmt, 1, namespace, -1, Self.sqliteTransient)
        var doomed: [String] = []
        while sqlite3_step(listStmt) == SQLITE_ROW && total > target {
            if let cKey = sqlite3_column_text(listStmt, 0) {
                doomed.append(String(cString: cKey))
                total -= sqlite3_column_int64(listStmt, 1)
            }
        }
        sqlite3_finalize(listStmt)

        guard !doomed.isEmpty else { return }
        var delStmt: OpaquePointer?
        let delSQL = "DELETE FROM query_snapshots WHERE namespace = ? AND cache_key = ?;"
        guard sqlite3_prepare_v2(db, delSQL, -1, &delStmt, nil) == SQLITE_OK, let delStmt else { return }
        defer { sqlite3_finalize(delStmt) }
        for k in doomed {
            sqlite3_reset(delStmt)
            sqlite3_clear_bindings(delStmt)
            sqlite3_bind_text(delStmt, 1, namespace, -1, Self.sqliteTransient)
            sqlite3_bind_text(delStmt, 2, k, -1, Self.sqliteTransient)
            _ = sqlite3_step(delStmt)
        }
    }
}
