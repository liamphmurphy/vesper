import Foundation
import VesperClient

// MARK: - Repositories

extension CodeGraphRepo {
    public var isWatched: Bool { source == "watched" }
}


// MARK: - Architecture Package Graph


extension CodeGraphPackageEdge: Identifiable {
    public var id: String { "\(from)->\(to)" }
}


// MARK: - Blast Radius


extension BlastImpactFile: Identifiable {
    public var id: String { path }
}

extension BlastImpactSymbol: Identifiable {
    public var id: String { "\(file):\(line):\(container).\(symbol)@\(viaSymbol):\(hop)" }
    public var qualifiedName: String {
        container.isEmpty ? symbol : "\(container).\(symbol)"
    }
}


// MARK: - Dead Exported Symbols

extension CodeGraphDeadSymbol: Identifiable {
    public var id: String { "\(file):\(line):\(container).\(symbol)" }
    public var qualifiedName: String {
        container.isEmpty ? symbol : "\(container).\(symbol)"
    }
}


// MARK: - Symbols & Definitions

extension CodeGraphSymbol: Identifiable {
    public var id: String { "\(file):\(line):\(container).\(name):\(kind)" }
    public var qualifiedName: String {
        container.isEmpty ? name : "\(container).\(name)"
    }
}


extension CodeGraphReference: Identifiable {
    public var id: String { "\(file):\(line):\(symbol):\(caller):\(kind)" }
}

extension CodeGraphDefinitionDetail: Identifiable {
    public var id: String { "\(file):\(line):\(container).\(name):\(kind)" }
    public var qualifiedName: String {
        container.isEmpty ? name : "\(container).\(name)"
    }
}

extension CodeGraphCallerGroup: Identifiable {
    public var id: String { file }
}


// MARK: - API Request Builders

public enum CodeGraphAPI: Sendable {
    private static func rustPath(_ route: String, id: String? = nil, fallback: String) -> String {
        enApiCodegraphPath(route: route, id: id) ?? fallback
    }

    /// GET /api/v1/codegraph/repos
    public static func listRepos() -> APIRequest<CodeGraphReposResponse> {
        .get(rustPath("repos", fallback: "/codegraph/repos"))
    }

    /// POST /api/v1/codegraph/repos
    public static func addRepo(_ input: CodeGraphAddRepoInput) -> APIRequest<CodeGraphRepo> {
        .post(rustPath("repos", fallback: "/codegraph/repos"), body: .json(input))
    }

    /// DELETE /api/v1/codegraph/repos/{id}
    public static func deleteRepo(id: String) -> APIRequest<APIEmpty> {
        .delete(
            rustPath("delete_repo", id: id, fallback: "/codegraph/repos/\(APIPath.escape(id))"),
            template: "/codegraph/repos/{id}",
            decode: .empty
        )
    }

    /// GET /api/v1/codegraph/packages
    public static func packageGraph(repo: String? = nil, prefix: String? = nil) -> APIRequest<CodeGraphPackagesResponse> {
        .get(rustPath("packages", fallback: "/codegraph/packages"), query: APIQuery.items(
            ("repo", repo.flatMap { $0.isEmpty ? nil : $0 }),
            ("prefix", prefix.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }

    /// POST /api/v1/codegraph/blast-radius
    public static func blastRadius(_ input: BlastRadiusInput) -> APIRequest<CodeGraphBlastRadiusResponse> {
        .post(rustPath("blast_radius", fallback: "/codegraph/blast-radius"), body: .json(input))
    }

    /// GET /api/v1/codegraph/dead-symbols
    public static func deadSymbols(
        repo: String? = nil,
        prefix: String? = nil,
        language: String? = nil,
        includeTests: Bool = false,
        limit: Int? = nil
    ) -> APIRequest<CodeGraphDeadSymbolsResponse> {
        .get(rustPath("dead_symbols", fallback: "/codegraph/dead-symbols"), query: APIQuery.items(
            ("repo", repo.flatMap { $0.isEmpty ? nil : $0 }),
            ("prefix", prefix.flatMap { $0.isEmpty ? nil : $0 }),
            ("language", language.flatMap { $0.isEmpty ? nil : $0 }),
            ("include_tests", includeTests ? true : nil),
            ("limit", limit.flatMap { $0 > 0 ? $0 : nil })
        ))
    }

    /// GET /api/v1/codegraph/symbols
    public static func searchSymbols(
        repo: String? = nil,
        query: String? = nil,
        kind: String? = nil,
        prefix: String? = nil,
        exportedOnly: Bool = false,
        limit: Int? = nil
    ) -> APIRequest<CodeGraphSymbolsResponse> {
        .get(rustPath("symbols", fallback: "/codegraph/symbols"), query: APIQuery.items(
            ("repo", repo.flatMap { $0.isEmpty ? nil : $0 }),
            ("query", query.flatMap { $0.isEmpty ? nil : $0 }),
            ("kind", kind.flatMap { $0.isEmpty ? nil : $0 }),
            ("prefix", prefix.flatMap { $0.isEmpty ? nil : $0 }),
            ("exported_only", exportedOnly ? true : nil),
            ("limit", limit.flatMap { $0 > 0 ? $0 : nil })
        ))
    }

    /// GET /api/v1/codegraph/definition
    public static func definition(
        repo: String? = nil,
        symbol: String,
        container: String? = nil,
        path: String? = nil
    ) -> APIRequest<CodeGraphDefinitionResponse> {
        .get(rustPath("definition", fallback: "/codegraph/definition"), query: APIQuery.items(
            ("repo", repo.flatMap { $0.isEmpty ? nil : $0 }),
            ("symbol", symbol),
            ("container", container.flatMap { $0.isEmpty ? nil : $0 }),
            ("path", path.flatMap { $0.isEmpty ? nil : $0 })
        ))
    }
}
