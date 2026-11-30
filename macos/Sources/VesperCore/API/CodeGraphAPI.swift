import Foundation

// MARK: - Repositories

public struct CodeGraphRepo: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var source: String
    public var name: String
    public var localPath: String
    public var defaultBranch: String
    public var currentBranch: String
    public var commit: String
    public var fileCount: Int
    public var symbolCount: Int
    public var lastIndexedAt: String?

    public var isWatched: Bool { source == "watched" }

    enum CodingKeys: String, CodingKey {
        case id, source, name, commit
        case localPath = "local_path"
        case defaultBranch = "default_branch"
        case currentBranch = "current_branch"
        case fileCount = "file_count"
        case symbolCount = "symbol_count"
        case lastIndexedAt = "last_indexed_at"
    }

    public init(
        id: String,
        source: String = "workspace",
        name: String,
        localPath: String,
        defaultBranch: String = "main",
        currentBranch: String = "",
        commit: String = "",
        fileCount: Int = 0,
        symbolCount: Int = 0,
        lastIndexedAt: String? = nil
    ) {
        self.id = id
        self.source = source
        self.name = name
        self.localPath = localPath
        self.defaultBranch = defaultBranch
        self.currentBranch = currentBranch
        self.commit = commit
        self.fileCount = fileCount
        self.symbolCount = symbolCount
        self.lastIndexedAt = lastIndexedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "workspace"
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        localPath = try c.decodeIfPresent(String.self, forKey: .localPath) ?? ""
        defaultBranch = try c.decodeIfPresent(String.self, forKey: .defaultBranch) ?? "main"
        currentBranch = try c.decodeIfPresent(String.self, forKey: .currentBranch) ?? ""
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        fileCount = try c.decodeIfPresent(Int.self, forKey: .fileCount) ?? 0
        symbolCount = try c.decodeIfPresent(Int.self, forKey: .symbolCount) ?? 0
        lastIndexedAt = try c.decodeIfPresent(String.self, forKey: .lastIndexedAt)
    }
}

public struct CodeGraphReposResponse: Codable, Sendable, Equatable, Hashable {
    public var repos: [CodeGraphRepo]

    public init(repos: [CodeGraphRepo] = []) {
        self.repos = repos
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        repos = try c.decodeIfPresent([CodeGraphRepo].self, forKey: .repos) ?? []
    }
}

public struct CodeGraphAddRepoInput: Codable, Sendable, Equatable, Hashable {
    public var name: String?
    public var localPath: String
    public var defaultBranch: String?

    enum CodingKeys: String, CodingKey {
        case name
        case localPath = "local_path"
        case defaultBranch = "default_branch"
    }

    public init(name: String? = nil, localPath: String, defaultBranch: String? = nil) {
        self.name = name
        self.localPath = localPath
        self.defaultBranch = defaultBranch
    }
}

// MARK: - Architecture Package Graph

public struct CodeGraphPackageNode: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var dir: String
    public var language: String
    public var fileCount: Int
    public var symbolCount: Int
    public var exportedCount: Int
    public var inDegree: Int
    public var outDegree: Int
    public var inCycle: Bool
    public var sampleFiles: [String]

    enum CodingKeys: String, CodingKey {
        case id, name, dir, language
        case fileCount = "file_count"
        case symbolCount = "symbol_count"
        case exportedCount = "exported_count"
        case inDegree = "in_degree"
        case outDegree = "out_degree"
        case inCycle = "in_cycle"
        case sampleFiles = "sample_files"
    }

    public init(
        id: String,
        name: String,
        dir: String,
        language: String = "",
        fileCount: Int = 0,
        symbolCount: Int = 0,
        exportedCount: Int = 0,
        inDegree: Int = 0,
        outDegree: Int = 0,
        inCycle: Bool = false,
        sampleFiles: [String] = []
    ) {
        self.id = id
        self.name = name
        self.dir = dir
        self.language = language
        self.fileCount = fileCount
        self.symbolCount = symbolCount
        self.exportedCount = exportedCount
        self.inDegree = inDegree
        self.outDegree = outDegree
        self.inCycle = inCycle
        self.sampleFiles = sampleFiles
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        dir = try c.decodeIfPresent(String.self, forKey: .dir) ?? ""
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        fileCount = try c.decodeIfPresent(Int.self, forKey: .fileCount) ?? 0
        symbolCount = try c.decodeIfPresent(Int.self, forKey: .symbolCount) ?? 0
        exportedCount = try c.decodeIfPresent(Int.self, forKey: .exportedCount) ?? 0
        inDegree = try c.decodeIfPresent(Int.self, forKey: .inDegree) ?? 0
        outDegree = try c.decodeIfPresent(Int.self, forKey: .outDegree) ?? 0
        inCycle = try c.decodeIfPresent(Bool.self, forKey: .inCycle) ?? false
        sampleFiles = try c.decodeIfPresent([String].self, forKey: .sampleFiles) ?? []
    }
}

public struct CodeGraphPackageEdge: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var from: String
    public var to: String
    public var weight: Int
    public var kind: String
    public var inCycle: Bool

    public var id: String { "\(from)->\(to)" }

    enum CodingKeys: String, CodingKey {
        case from, to, weight, kind
        case inCycle = "in_cycle"
    }

    public init(
        from: String,
        to: String,
        weight: Int = 1,
        kind: String = "import",
        inCycle: Bool = false
    ) {
        self.from = from
        self.to = to
        self.weight = weight
        self.kind = kind
        self.inCycle = inCycle
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        from = try c.decodeIfPresent(String.self, forKey: .from) ?? ""
        to = try c.decodeIfPresent(String.self, forKey: .to) ?? ""
        weight = try c.decodeIfPresent(Int.self, forKey: .weight) ?? 1
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "import"
        inCycle = try c.decodeIfPresent(Bool.self, forKey: .inCycle) ?? false
    }
}

public struct PackageGraphResult: Codable, Sendable, Equatable, Hashable {
    public var commit: String
    public var totalPackages: Int
    public var totalEdges: Int
    public var cycleCount: Int
    public var nodes: [CodeGraphPackageNode]
    public var edges: [CodeGraphPackageEdge]
    public var cycles: [[String]]

    enum CodingKeys: String, CodingKey {
        case commit, nodes, edges, cycles
        case totalPackages = "total_packages"
        case totalEdges = "total_edges"
        case cycleCount = "cycle_count"
    }

    public init(
        commit: String = "",
        totalPackages: Int = 0,
        totalEdges: Int = 0,
        cycleCount: Int = 0,
        nodes: [CodeGraphPackageNode] = [],
        edges: [CodeGraphPackageEdge] = [],
        cycles: [[String]] = []
    ) {
        self.commit = commit
        self.totalPackages = totalPackages
        self.totalEdges = totalEdges
        self.cycleCount = cycleCount
        self.nodes = nodes
        self.edges = edges
        self.cycles = cycles
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        totalPackages = try c.decodeIfPresent(Int.self, forKey: .totalPackages) ?? 0
        totalEdges = try c.decodeIfPresent(Int.self, forKey: .totalEdges) ?? 0
        cycleCount = try c.decodeIfPresent(Int.self, forKey: .cycleCount) ?? 0
        nodes = try c.decodeIfPresent([CodeGraphPackageNode].self, forKey: .nodes) ?? []
        edges = try c.decodeIfPresent([CodeGraphPackageEdge].self, forKey: .edges) ?? []
        cycles = try c.decodeIfPresent([[String]].self, forKey: .cycles) ?? []
    }
}

public struct CodeGraphPackagesResponse: Codable, Sendable, Equatable, Hashable {
    public var repo: CodeGraphRepo
    public var graph: PackageGraphResult

    public init(repo: CodeGraphRepo, graph: PackageGraphResult) {
        self.repo = repo
        self.graph = graph
    }
}

// MARK: - Blast Radius

public struct BlastRadiusInput: Codable, Sendable, Equatable, Hashable {
    public var repo: String?
    public var changedFiles: [String]?
    public var symbol: String?
    public var container: String?
    public var gitBase: String?
    public var maxDepth: Int?

    enum CodingKeys: String, CodingKey {
        case repo, symbol, container
        case changedFiles = "changed_files"
        case gitBase = "git_base"
        case maxDepth = "max_depth"
    }

    public init(
        repo: String? = nil,
        changedFiles: [String]? = nil,
        symbol: String? = nil,
        container: String? = nil,
        gitBase: String? = nil,
        maxDepth: Int? = nil
    ) {
        self.repo = repo
        self.changedFiles = changedFiles
        self.symbol = symbol
        self.container = container
        self.gitBase = gitBase
        self.maxDepth = maxDepth
    }
}

public struct BlastImpactFile: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var path: String
    public var language: String
    public var role: String
    public var minHop: Int
    public var triggerSymbols: [String]
    public var referenceCount: Int

    public var id: String { path }

    enum CodingKeys: String, CodingKey {
        case path, language, role
        case minHop = "min_hop"
        case triggerSymbols = "trigger_symbols"
        case referenceCount = "reference_count"
    }

    public init(
        path: String,
        language: String = "",
        role: String = "other",
        minHop: Int = 1,
        triggerSymbols: [String] = [],
        referenceCount: Int = 0
    ) {
        self.path = path
        self.language = language
        self.role = role
        self.minHop = minHop
        self.triggerSymbols = triggerSymbols
        self.referenceCount = referenceCount
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? "other"
        minHop = try c.decodeIfPresent(Int.self, forKey: .minHop) ?? 1
        triggerSymbols = try c.decodeIfPresent([String].self, forKey: .triggerSymbols) ?? []
        referenceCount = try c.decodeIfPresent(Int.self, forKey: .referenceCount) ?? 0
    }
}

public struct BlastImpactSymbol: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var symbol: String
    public var container: String
    public var file: String
    public var line: Int
    public var hop: Int
    public var viaSymbol: String
    public var kind: String

    public var id: String { "\(file):\(line):\(container).\(symbol)@\(viaSymbol):\(hop)" }

    public var qualifiedName: String {
        container.isEmpty ? symbol : "\(container).\(symbol)"
    }

    enum CodingKeys: String, CodingKey {
        case symbol, container, file, line, hop, kind
        case viaSymbol = "via_symbol"
    }

    public init(
        symbol: String,
        container: String = "",
        file: String,
        line: Int = 0,
        hop: Int = 1,
        viaSymbol: String = "",
        kind: String = "call"
    ) {
        self.symbol = symbol
        self.container = container
        self.file = file
        self.line = line
        self.hop = hop
        self.viaSymbol = viaSymbol
        self.kind = kind
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        symbol = try c.decodeIfPresent(String.self, forKey: .symbol) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        hop = try c.decodeIfPresent(Int.self, forKey: .hop) ?? 1
        viaSymbol = try c.decodeIfPresent(String.self, forKey: .viaSymbol) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "call"
    }
}

public struct BlastRadiusResult: Codable, Sendable, Equatable, Hashable {
    public var commit: String
    public var seedFiles: [String]
    public var seedSymbols: [String]
    public var maxDepth: Int
    public var directCallers: [BlastImpactSymbol]
    public var transitiveImpact: [BlastImpactSymbol]
    public var affectedFiles: [BlastImpactFile]
    public var affectedTests: [String]
    public var impactScore: Int
    public var riskLevel: String

    enum CodingKeys: String, CodingKey {
        case commit
        case seedFiles = "seed_files"
        case seedSymbols = "seed_symbols"
        case maxDepth = "max_depth"
        case directCallers = "direct_callers"
        case transitiveImpact = "transitive_impact"
        case affectedFiles = "affected_files"
        case affectedTests = "affected_tests"
        case impactScore = "impact_score"
        case riskLevel = "risk_level"
    }

    public init(
        commit: String = "",
        seedFiles: [String] = [],
        seedSymbols: [String] = [],
        maxDepth: Int = 3,
        directCallers: [BlastImpactSymbol] = [],
        transitiveImpact: [BlastImpactSymbol] = [],
        affectedFiles: [BlastImpactFile] = [],
        affectedTests: [String] = [],
        impactScore: Int = 0,
        riskLevel: String = "low"
    ) {
        self.commit = commit
        self.seedFiles = seedFiles
        self.seedSymbols = seedSymbols
        self.maxDepth = maxDepth
        self.directCallers = directCallers
        self.transitiveImpact = transitiveImpact
        self.affectedFiles = affectedFiles
        self.affectedTests = affectedTests
        self.impactScore = impactScore
        self.riskLevel = riskLevel
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        seedFiles = try c.decodeIfPresent([String].self, forKey: .seedFiles) ?? []
        seedSymbols = try c.decodeIfPresent([String].self, forKey: .seedSymbols) ?? []
        maxDepth = try c.decodeIfPresent(Int.self, forKey: .maxDepth) ?? 3
        directCallers = try c.decodeIfPresent([BlastImpactSymbol].self, forKey: .directCallers) ?? []
        transitiveImpact = try c.decodeIfPresent([BlastImpactSymbol].self, forKey: .transitiveImpact) ?? []
        affectedFiles = try c.decodeIfPresent([BlastImpactFile].self, forKey: .affectedFiles) ?? []
        affectedTests = try c.decodeIfPresent([String].self, forKey: .affectedTests) ?? []
        impactScore = try c.decodeIfPresent(Int.self, forKey: .impactScore) ?? 0
        riskLevel = try c.decodeIfPresent(String.self, forKey: .riskLevel) ?? "low"
    }
}

public struct CodeGraphBlastRadiusResponse: Codable, Sendable, Equatable, Hashable {
    public var repo: CodeGraphRepo
    public var blastRadius: BlastRadiusResult

    enum CodingKeys: String, CodingKey {
        case repo
        case blastRadius = "blast_radius"
    }

    public init(repo: CodeGraphRepo, blastRadius: BlastRadiusResult) {
        self.repo = repo
        self.blastRadius = blastRadius
    }
}

// MARK: - Dead Exported Symbols

public struct CodeGraphDeadSymbol: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var symbol: String
    public var kind: String
    public var container: String
    public var file: String
    public var line: Int
    public var language: String
    public var signature: String

    public var id: String { "\(file):\(line):\(container).\(symbol)" }

    public var qualifiedName: String {
        container.isEmpty ? symbol : "\(container).\(symbol)"
    }

    public init(
        symbol: String,
        kind: String = "",
        container: String = "",
        file: String,
        line: Int = 0,
        language: String = "",
        signature: String = ""
    ) {
        self.symbol = symbol
        self.kind = kind
        self.container = container
        self.file = file
        self.line = line
        self.language = language
        self.signature = signature
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        symbol = try c.decodeIfPresent(String.self, forKey: .symbol) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        signature = try c.decodeIfPresent(String.self, forKey: .signature) ?? ""
    }
}

public struct CodeGraphDeadSymbolsResult: Codable, Sendable, Equatable, Hashable {
    public var commit: String
    public var total: Int
    public var symbols: [CodeGraphDeadSymbol]

    public init(commit: String = "", total: Int = 0, symbols: [CodeGraphDeadSymbol] = []) {
        self.commit = commit
        self.total = total
        self.symbols = symbols
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? 0
        symbols = try c.decodeIfPresent([CodeGraphDeadSymbol].self, forKey: .symbols) ?? []
    }
}

public struct CodeGraphDeadSymbolsResponse: Codable, Sendable, Equatable, Hashable {
    public var repo: CodeGraphRepo
    public var dead: CodeGraphDeadSymbolsResult

    public init(repo: CodeGraphRepo, dead: CodeGraphDeadSymbolsResult) {
        self.repo = repo
        self.dead = dead
    }
}

// MARK: - Symbols & Definitions

public struct CodeGraphSymbol: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var name: String
    public var kind: String
    public var container: String
    public var signature: String
    public var doc: String
    public var file: String
    public var line: Int
    public var endLine: Int
    public var exported: Bool
    public var language: String
    public var implements: [String]
    public var methods: [String]

    public var id: String { "\(file):\(line):\(container).\(name):\(kind)" }

    public var qualifiedName: String {
        container.isEmpty ? name : "\(container).\(name)"
    }

    enum CodingKeys: String, CodingKey {
        case name, kind, container, signature, doc, file, line, exported, language, implements, methods
        case endLine = "end_line"
    }

    public init(
        name: String,
        kind: String = "",
        container: String = "",
        signature: String = "",
        doc: String = "",
        file: String,
        line: Int = 0,
        endLine: Int = 0,
        exported: Bool = false,
        language: String = "",
        implements: [String] = [],
        methods: [String] = []
    ) {
        self.name = name
        self.kind = kind
        self.container = container
        self.signature = signature
        self.doc = doc
        self.file = file
        self.line = line
        self.endLine = endLine
        self.exported = exported
        self.language = language
        self.implements = implements
        self.methods = methods
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        signature = try c.decodeIfPresent(String.self, forKey: .signature) ?? ""
        doc = try c.decodeIfPresent(String.self, forKey: .doc) ?? ""
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        endLine = try c.decodeIfPresent(Int.self, forKey: .endLine) ?? 0
        exported = try c.decodeIfPresent(Bool.self, forKey: .exported) ?? false
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        implements = try c.decodeIfPresent([String].self, forKey: .implements) ?? []
        methods = try c.decodeIfPresent([String].self, forKey: .methods) ?? []
    }
}

public struct CodeGraphSymbolsResult: Codable, Sendable, Equatable, Hashable {
    public var commit: String
    public var dirtyFiles: Int
    public var cacheHit: Bool
    public var total: Int
    public var symbols: [CodeGraphSymbol]

    enum CodingKeys: String, CodingKey {
        case commit, total, symbols
        case dirtyFiles = "dirty_files"
        case cacheHit = "cache_hit"
    }

    public init(
        commit: String = "",
        dirtyFiles: Int = 0,
        cacheHit: Bool = false,
        total: Int = 0,
        symbols: [CodeGraphSymbol] = []
    ) {
        self.commit = commit
        self.dirtyFiles = dirtyFiles
        self.cacheHit = cacheHit
        self.total = total
        self.symbols = symbols
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        dirtyFiles = try c.decodeIfPresent(Int.self, forKey: .dirtyFiles) ?? 0
        cacheHit = try c.decodeIfPresent(Bool.self, forKey: .cacheHit) ?? false
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? 0
        symbols = try c.decodeIfPresent([CodeGraphSymbol].self, forKey: .symbols) ?? []
    }
}

public struct CodeGraphSymbolsResponse: Codable, Sendable, Equatable, Hashable {
    public var repo: CodeGraphRepo
    public var symbols: CodeGraphSymbolsResult

    public init(repo: CodeGraphRepo, symbols: CodeGraphSymbolsResult) {
        self.repo = repo
        self.symbols = symbols
    }
}

public struct CodeGraphReference: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var symbol: String
    public var container: String
    public var file: String
    public var line: Int
    public var caller: String
    public var kind: String
    public var snippet: String

    public var id: String { "\(file):\(line):\(symbol):\(caller):\(kind)" }

    public init(
        symbol: String,
        container: String = "",
        file: String,
        line: Int = 0,
        caller: String = "",
        kind: String = "call",
        snippet: String = ""
    ) {
        self.symbol = symbol
        self.container = container
        self.file = file
        self.line = line
        self.caller = caller
        self.kind = kind
        self.snippet = snippet
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        symbol = try c.decodeIfPresent(String.self, forKey: .symbol) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        caller = try c.decodeIfPresent(String.self, forKey: .caller) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? "call"
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
    }
}

public struct CodeGraphDefinitionDetail: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var name: String
    public var kind: String
    public var container: String
    public var signature: String
    public var doc: String
    public var file: String
    public var line: Int
    public var endLine: Int
    public var exported: Bool
    public var language: String
    public var implements: [String]
    public var methods: [String]
    public var members: [CodeGraphSymbol]
    public var implementers: [CodeGraphSymbol]

    public var id: String { "\(file):\(line):\(container).\(name):\(kind)" }

    public var qualifiedName: String {
        container.isEmpty ? name : "\(container).\(name)"
    }

    enum CodingKeys: String, CodingKey {
        case name, kind, container, signature, doc, file, line, exported, language, implements, methods
        case members, implementers
        case endLine = "end_line"
    }

    public init(
        name: String,
        kind: String = "",
        container: String = "",
        signature: String = "",
        doc: String = "",
        file: String,
        line: Int = 0,
        endLine: Int = 0,
        exported: Bool = false,
        language: String = "",
        implements: [String] = [],
        methods: [String] = [],
        members: [CodeGraphSymbol] = [],
        implementers: [CodeGraphSymbol] = []
    ) {
        self.name = name
        self.kind = kind
        self.container = container
        self.signature = signature
        self.doc = doc
        self.file = file
        self.line = line
        self.endLine = endLine
        self.exported = exported
        self.language = language
        self.implements = implements
        self.methods = methods
        self.members = members
        self.implementers = implementers
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        signature = try c.decodeIfPresent(String.self, forKey: .signature) ?? ""
        doc = try c.decodeIfPresent(String.self, forKey: .doc) ?? ""
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        endLine = try c.decodeIfPresent(Int.self, forKey: .endLine) ?? 0
        exported = try c.decodeIfPresent(Bool.self, forKey: .exported) ?? false
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        implements = try c.decodeIfPresent([String].self, forKey: .implements) ?? []
        methods = try c.decodeIfPresent([String].self, forKey: .methods) ?? []
        members = try c.decodeIfPresent([CodeGraphSymbol].self, forKey: .members) ?? []
        implementers = try c.decodeIfPresent([CodeGraphSymbol].self, forKey: .implementers) ?? []
    }
}

public struct CodeGraphCallerGroup: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var file: String
    public var role: String
    public var references: [CodeGraphReference]

    public var id: String { file }

    public init(file: String, role: String = "other", references: [CodeGraphReference] = []) {
        self.file = file
        self.role = role
        self.references = references
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
        role = try c.decodeIfPresent(String.self, forKey: .role) ?? "other"
        references = try c.decodeIfPresent([CodeGraphReference].self, forKey: .references) ?? []
    }
}

public struct CodeGraphSymbolTreeResult: Codable, Sendable, Equatable, Hashable {
    public var commit: String
    public var symbol: String
    public var container: String
    public var definitions: [CodeGraphDefinitionDetail]
    public var totalCallers: Int
    public var callerGroups: [CodeGraphCallerGroup]

    enum CodingKeys: String, CodingKey {
        case commit, symbol, container, definitions
        case totalCallers = "total_callers"
        case callerGroups = "caller_groups"
    }

    public init(
        commit: String = "",
        symbol: String = "",
        container: String = "",
        definitions: [CodeGraphDefinitionDetail] = [],
        totalCallers: Int = 0,
        callerGroups: [CodeGraphCallerGroup] = []
    ) {
        self.commit = commit
        self.symbol = symbol
        self.container = container
        self.definitions = definitions
        self.totalCallers = totalCallers
        self.callerGroups = callerGroups
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
        symbol = try c.decodeIfPresent(String.self, forKey: .symbol) ?? ""
        container = try c.decodeIfPresent(String.self, forKey: .container) ?? ""
        definitions = try c.decodeIfPresent([CodeGraphDefinitionDetail].self, forKey: .definitions) ?? []
        totalCallers = try c.decodeIfPresent(Int.self, forKey: .totalCallers) ?? 0
        callerGroups = try c.decodeIfPresent([CodeGraphCallerGroup].self, forKey: .callerGroups) ?? []
    }
}

public struct CodeGraphDefinitionResponse: Codable, Sendable, Equatable, Hashable {
    public var repo: CodeGraphRepo
    public var tree: CodeGraphSymbolTreeResult

    public init(repo: CodeGraphRepo, tree: CodeGraphSymbolTreeResult) {
        self.repo = repo
        self.tree = tree
    }
}

// MARK: - API Request Builders

public enum CodeGraphAPI: Sendable {
    /// GET /api/v1/codegraph/repos
    public static func listRepos() -> APIRequest<CodeGraphReposResponse> {
        APIRequest(
            method: "GET",
            template: "/codegraph/repos",
            path: "/api/v1/codegraph/repos",
            decode: .json
        )
    }

    /// POST /api/v1/codegraph/repos
    public static func addRepo(_ input: CodeGraphAddRepoInput) -> APIRequest<CodeGraphRepo> {
        APIRequest(
            method: "POST",
            template: "/codegraph/repos",
            path: "/api/v1/codegraph/repos",
            body: .json(input),
            decode: .json
        )
    }

    /// DELETE /api/v1/codegraph/repos/{id}
    public static func deleteRepo(id: String) -> APIRequest<APIEmpty> {
        let escaped = APIPath.escape(id)
        return APIRequest(
            method: "DELETE",
            template: "/codegraph/repos/{id}",
            path: "/api/v1/codegraph/repos/\(escaped)",
            decode: .empty
        )
    }

    /// GET /api/v1/codegraph/packages
    public static func packageGraph(repo: String? = nil, prefix: String? = nil) -> APIRequest<CodeGraphPackagesResponse> {
        var params: [URLQueryItem] = []
        if let repo, !repo.isEmpty { APIQuery.append(&params, "repo", repo) }
        if let prefix, !prefix.isEmpty { APIQuery.append(&params, "prefix", prefix) }
        return APIRequest(
            method: "GET",
            template: "/codegraph/packages",
            path: "/api/v1/codegraph/packages",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/codegraph/blast-radius
    public static func blastRadius(_ input: BlastRadiusInput) -> APIRequest<CodeGraphBlastRadiusResponse> {
        APIRequest(
            method: "POST",
            template: "/codegraph/blast-radius",
            path: "/api/v1/codegraph/blast-radius",
            body: .json(input),
            decode: .json
        )
    }

    /// GET /api/v1/codegraph/dead-symbols
    public static func deadSymbols(
        repo: String? = nil,
        prefix: String? = nil,
        language: String? = nil,
        includeTests: Bool = false,
        limit: Int? = nil
    ) -> APIRequest<CodeGraphDeadSymbolsResponse> {
        var params: [URLQueryItem] = []
        if let repo, !repo.isEmpty { APIQuery.append(&params, "repo", repo) }
        if let prefix, !prefix.isEmpty { APIQuery.append(&params, "prefix", prefix) }
        if let language, !language.isEmpty { APIQuery.append(&params, "language", language) }
        if includeTests { APIQuery.append(&params, "include_tests", true) }
        if let limit, limit > 0 { APIQuery.append(&params, "limit", limit) }
        return APIRequest(
            method: "GET",
            template: "/codegraph/dead-symbols",
            path: "/api/v1/codegraph/dead-symbols",
            query: params,
            decode: .json
        )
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
        var params: [URLQueryItem] = []
        if let repo, !repo.isEmpty { APIQuery.append(&params, "repo", repo) }
        if let query, !query.isEmpty { APIQuery.append(&params, "query", query) }
        if let kind, !kind.isEmpty { APIQuery.append(&params, "kind", kind) }
        if let prefix, !prefix.isEmpty { APIQuery.append(&params, "prefix", prefix) }
        if exportedOnly { APIQuery.append(&params, "exported_only", true) }
        if let limit, limit > 0 { APIQuery.append(&params, "limit", limit) }
        return APIRequest(
            method: "GET",
            template: "/codegraph/symbols",
            path: "/api/v1/codegraph/symbols",
            query: params,
            decode: .json
        )
    }

    /// GET /api/v1/codegraph/definition
    public static func definition(
        repo: String? = nil,
        symbol: String,
        container: String? = nil,
        path: String? = nil
    ) -> APIRequest<CodeGraphDefinitionResponse> {
        var params: [URLQueryItem] = []
        if let repo, !repo.isEmpty { APIQuery.append(&params, "repo", repo) }
        APIQuery.append(&params, "symbol", symbol)
        if let container, !container.isEmpty { APIQuery.append(&params, "container", container) }
        if let path, !path.isEmpty { APIQuery.append(&params, "path", path) }
        return APIRequest(
            method: "GET",
            template: "/codegraph/definition",
            path: "/api/v1/codegraph/definition",
            query: params,
            decode: .json
        )
    }
}
