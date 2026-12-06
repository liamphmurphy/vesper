import Foundation

/// A source/workspace file reference parsed from Markdown (`path/to/file.swift:42-68`,
/// `file:///workspace/server/go.mod#L10-L20`, or an internal `vesper-file:` link).
public struct WorkspaceFileReference: Sendable, Equatable, Hashable {
    public var path: String
    public var line: Int?
    public var endLine: Int?
    public var column: Int?

    public init(path: String, line: Int? = nil, endLine: Int? = nil, column: Int? = nil) {
        self.path = path
        self.line = line
        self.endLine = (line != nil && endLine != nil && endLine! >= line!) ? endLine : nil
        self.column = column
    }

    /// Compact `basename` or `basename:line(-end)` label for toasts and menus.
    public var displayLabel: String {
        let base = path.split(separator: "/").last.map(String.init) ?? path
        return Self.appendLocation(to: base, line: line, endLine: endLine, column: column)
    }

    /// Full `path` with optional `:line(-end)` for clipboard copy.
    public var copyableReference: String {
        Self.appendLocation(to: path, line: line, endLine: endLine, column: column)
    }

    /// Hover tooltip describing what clicking the link will open.
    public var tooltip: String {
        if let line {
            if let endLine, endLine > line {
                return "Open \(path) (lines \(line)–\(endLine))"
            }
            return "Open \(path) at line \(line)"
        }
        return "Open \(path)"
    }

    /// Internal `vesper-file:` URL encoding path and optional line/range/column.
    public var url: URL {
        var encoded = MarkdownSource.workspaceFileScheme + MarkdownSource.encodeURIComponent(path)
        var query: [String] = []
        if let line { query.append("line=\(line)") }
        if let endLine, endLine > (line ?? 0) { query.append("end=\(endLine)") }
        if let column { query.append("col=\(column)") }
        if !query.isEmpty { encoded += "?" + query.joined(separator: "&") }
        return URL(string: encoded)!
    }

    /// Decodes an internal `vesper-file:` URL produced by `WorkspaceFileReference.url`.
    public init?(workspaceFileURL url: URL) {
        guard url.scheme?.lowercased() == "vesper-file" else { return nil }
        let raw = url.absoluteString
        let afterScheme = String(raw.dropFirst(MarkdownSource.workspaceFileScheme.count))
        let parts = afterScheme.split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)
        guard let rawPath = parts.first,
              let decodedPath = String(rawPath).removingPercentEncoding,
              !decodedPath.isEmpty else {
            return nil
        }
        var line: Int?
        var endLine: Int?
        var column: Int?
        if parts.count == 2 {
            for item in parts[1].split(separator: "&") {
                let kv = item.split(separator: "=", maxSplits: 1)
                guard kv.count == 2, let n = Int(kv[1]), n > 0 else { continue }
                switch kv[0] {
                case "line": line = n
                case "end": endLine = n
                case "col": column = n
                default: break
                }
            }
        }
        self.init(path: decodedPath, line: line, endLine: endLine, column: column)
    }

    /// Decodes a `file://` URL (e.g. `file:///workspace/server/go.mod#L10-L20` or
    /// `file:///Users/alice/notes.md#L5`), stripping a leading `/workspace/` container prefix.
    public init?(fileURL url: URL) {
        guard url.isFileURL else { return nil }
        var rawPath = url.path
        guard !rawPath.isEmpty, rawPath != "/" else { return nil }
        var line: Int?
        var endLine: Int?
        var column: Int?

        if let fragment = url.fragment, !fragment.isEmpty {
            let loc = Self.parseLineAnchor(fragment)
            line = loc.line
            endLine = loc.endLine
            column = loc.column
        }
        if line == nil, let stripped = Self.splitLineSuffix(rawPath) {
            rawPath = stripped.path
            line = stripped.line
            endLine = stripped.endLine
            column = stripped.column
        }

        // Normalize microVM container root `/workspace/<rel>` to repo-relative `<rel>`.
        if rawPath.hasPrefix("/workspace/") {
            rawPath = String(rawPath.dropFirst("/workspace/".count))
        }
        guard !rawPath.isEmpty else { return nil }
        self.init(path: rawPath, line: line, endLine: endLine, column: column)
    }

    /// Parses a workspace-relative file reference from chat prose or an inline code span,
    /// rejecting URLs, domains, versions, MIME types, `/api/...` routes, and `..` traversal.
    public static func parse(_ raw: String) -> WorkspaceFileReference? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              trimmed.count <= 260,
              !trimmed.contains(where: { $0.isWhitespace }),
              !trimmed.contains("://"),
              !trimmed.hasPrefix("/"),
              !trimmed.hasPrefix("~") else {
            return nil
        }

        var pathPart = trimmed
        var line: Int?
        var endLine: Int?
        var column: Int?

        if let hashIdx = pathPart.firstIndex(of: "#") {
            let fragment = String(pathPart[pathPart.index(after: hashIdx)...])
            let loc = parseLineAnchor(fragment)
            guard loc.line != nil else { return nil }
            line = loc.line
            endLine = loc.endLine
            column = loc.column
            pathPart = String(pathPart[..<hashIdx])
        } else if let split = splitLineSuffix(pathPart) {
            pathPart = split.path
            line = split.line
            endLine = split.endLine
            column = split.column
        }

        while pathPart.hasPrefix("./") {
            pathPart = String(pathPart.dropFirst(2))
        }
        guard !pathPart.isEmpty,
              !pathPart.hasPrefix("/"),
              !pathPart.hasSuffix("/"),
              !pathPart.contains("//"),
              !pathPart.contains("\\") else {
            return nil
        }

        let segments = pathPart.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        guard !segments.isEmpty,
              segments.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." }) else {
            return nil
        }

        // Reject hostname/module prefixes like `github.com/org/repo`, `golang.org/x/net`, `www.example.com/a.html`.
        if segments.count > 1, looksLikeDomain(segments[0]) {
            return nil
        }
        // Reject MIME types like `application/json` or `text/plain` (two segments, no dot, not extensionless file).
        if segments.count == 2, mimeTopLevelTypes.contains(segments[0].lowercased()), !segments[1].contains(".") {
            return nil
        }

        let fileName = segments.last!
        let hasValidName = isRecognizedFileName(fileName)
        guard hasValidName else { return nil }

        // Require either a directory separator (`dir/file.ext`) or an explicit line anchor (`File.swift:42`)
        // so standalone prose words or filenames without location don't become noisy false-positive links.
        if segments.count == 1 && line == nil {
            return nil
        }

        return WorkspaceFileReference(path: pathPart, line: line, endLine: endLine, column: column)
    }

    private static func appendLocation(to base: String, line: Int?, endLine: Int?, column: Int?) -> String {
        guard let line else { return base }
        if let endLine, endLine > line { return "\(base):\(line)-\(endLine)" }
        if let column { return "\(base):\(line):\(column)" }
        return "\(base):\(line)"
    }

    private static func parseLineAnchor(_ fragment: String) -> (line: Int?, endLine: Int?, column: Int?) {
        let s = fragment.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return (nil, nil, nil) }
        // Supports `#L42`, `#L42-L68`, `#L42-68`, `#42`, `#42-68`.
        let stripped = (s.hasPrefix("L") || s.hasPrefix("l")) ? String(s.dropFirst()) : s
        let parts = stripped.split(separator: "-", maxSplits: 1, omittingEmptySubsequences: false)
        guard let start = Int(parts[0]), start > 0 else { return (nil, nil, nil) }
        if parts.count == 2 {
            let rhs = String(parts[1])
            let rhsClean = (rhs.hasPrefix("L") || rhs.hasPrefix("l")) ? String(rhs.dropFirst()) : rhs
            guard let end = Int(rhsClean), end >= start else { return (nil, nil, nil) }
            return (start, end, nil)
        }
        return (start, nil, nil)
    }

    private static func splitLineSuffix(_ input: String) -> (path: String, line: Int, endLine: Int?, column: Int?)? {
        guard let firstColon = input.firstIndex(of: ":") else { return nil }
        let base = String(input[..<firstColon])
        let suffix = String(input[input.index(after: firstColon)...])
        guard !base.isEmpty, !suffix.isEmpty else { return nil }
        // Support `:42`, `:42-68`, `:42:10` (and reject URLs or arbitrary colon text).
        if let dashIdx = suffix.firstIndex(of: "-") {
            let lhs = String(suffix[..<dashIdx])
            let rhs = String(suffix[suffix.index(after: dashIdx)...])
            guard let start = Int(lhs), start > 0, let end = Int(rhs), end >= start else { return nil }
            return (base, start, end, nil)
        }
        let colonParts = suffix.split(separator: ":", omittingEmptySubsequences: false)
        if colonParts.count == 1, let line = Int(colonParts[0]), line > 0 {
            return (base, line, nil, nil)
        }
        if colonParts.count == 2,
           let line = Int(colonParts[0]), line > 0,
           let col = Int(colonParts[1]), col > 0 {
            return (base, line, nil, col)
        }
        return nil
    }

    private static func looksLikeDomain(_ segment: String) -> Bool {
        let lower = segment.lowercased()
        if lower.hasPrefix("www.") { return true }
        guard let dot = lower.lastIndex(of: ".") else { return false }
        let tld = String(lower[lower.index(after: dot)...])
        return domainTLDs.contains(tld)
    }

    private static func isRecognizedFileName(_ name: String) -> Bool {
        if knownExtensionlessFiles.contains(name) { return true }
        // Match compound names like `kernel.Dockerfile` or `docker-compose.yml`.
        if let dot = name.lastIndex(of: ".") {
            let stem = name[..<dot]
            let ext = String(name[name.index(after: dot)...]).lowercased()
            if !stem.isEmpty && knownExtensions.contains(ext) { return true }
            if !stem.isEmpty && knownExtensionlessFiles.contains(String(name[name.index(after: dot)...])) { return true }
        }
        return false
    }

    private static let domainTLDs: Set<String> = [
        "com", "org", "net", "io", "dev", "ai", "app", "co", "gov", "edu", "google", "internal", "local", "localhost", "cloud",
    ]

    private static let mimeTopLevelTypes: Set<String> = [
        "application", "audio", "font", "image", "message", "model", "multipart", "text", "video",
    ]

    private static let knownExtensionlessFiles: Set<String> = [
        "Dockerfile", "Makefile", "GNUmakefile", "Justfile", "Procfile", "Brewfile", "Gemfile",
        "Podfile", "Vagrantfile", "Rakefile", "CMakeLists.txt", "LICENSE", "COPYING", "VERSION",
        "CODEOWNERS", "CHANGELOG",
    ]

    private static let knownExtensions: Set<String> = [
        "swift", "go", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "yaml", "yml", "toml",
        "md", "markdown", "mdx", "sql", "sh", "bash", "zsh", "py", "rb", "rs", "java", "kt", "kts",
        "c", "h", "cc", "cpp", "cxx", "hpp", "m", "mm", "cs", "php", "css", "scss", "less",
        "html", "htm", "xml", "svg", "nix", "txt", "env", "mod", "sum", "lock", "plist",
        "pbxproj", "entitlements", "xcconfig", "config", "conf", "cfg", "ini", "csv", "tsv",
        "graphql", "gql", "proto", "dockerfile", "makefile", "gradle", "cmake", "tf", "hcl",
        "pdf", "png", "jpg", "jpeg", "webp", "gif", "zip",
    ]
}

/// What a link in rendered markdown does when clicked, decoded from the URL the renderer put on it.
public enum MarkdownLinkTarget: Sendable, Equatable {
    /// An in-app path ("/tickets/PAY-1"), including resolved wiki links.
    case path(String)
    /// An http(s) or mailto link.
    case external(URL)
    /// "#section": a heading in the same document.
    case anchor(String)
    /// A wiki link that resolves to nothing yet; clicking creates the page (the web's ghost link).
    case ghost(target: String)
    /// A workspace/source file reference (`path/to/file.swift:42`, `file:///workspace/...#L10`).
    case workspaceFile(WorkspaceFileReference)
    /// A citation marker; the screen showing the reply brings that source into view.
    case citation(Int)
    /// A footnote reference, or the ↩ back from footnote n to its first reference.
    case footnote(Int)
    case footnoteReference(Int)
    /// A chat code block's Copy and Show more/less.
    case copyCode(Int)
    case toggleCode(Int)

    /// The scheme of the renderer's own controls (copy, expand, footnotes).
    static let actionScheme = "vesper-markdown"

    public init?(url: URL) {
        let string = url.absoluteString
        if string.hasPrefix("/") && !string.hasPrefix("//") {
            self = .path(string)
            return
        }
        if string.hasPrefix("#") {
            self = .anchor(String(string.dropFirst()).removingPercentEncoding ?? String(string.dropFirst()))
            return
        }
        switch url.scheme?.lowercased() {
        case "http", "https", "mailto":
            self = .external(url)
        case "file":
            guard let ref = WorkspaceFileReference(fileURL: url) else { return nil }
            self = .workspaceFile(ref)
        case "vesper-file":
            guard let ref = WorkspaceFileReference(workspaceFileURL: url) else { return nil }
            self = .workspaceFile(ref)
        case "cite":
            guard let n = Int(string.dropFirst(MarkdownSource.citeScheme.count)) else { return nil }
            self = .citation(n)
        case "wikilink":
            let ref = String(string.dropFirst(MarkdownSource.wikiLinkScheme.count)).removingPercentEncoding ?? ""
            let target = MarkdownSource.wikiRefs("[[\(ref)]]").first?.target ?? ref
            self = .ghost(target: target)
        case Self.actionScheme:
            let parts = string.dropFirst(Self.actionScheme.count + 1).split(separator: "/")
            guard parts.count == 2, let n = Int(parts[1]) else { return nil }
            switch parts[0] {
            case "copy": self = .copyCode(n)
            case "toggle": self = .toggleCode(n)
            case "footnote": self = .footnote(n)
            case "fnref": self = .footnoteReference(n)
            default: return nil
            }
        default:
            return nil
        }
    }

    static func action(_ name: String, _ n: Int) -> URL {
        URL(string: "\(actionScheme):\(name)/\(n)")!
    }
}

/// What a `[[link]]` resolved to (GET /knowledge/resolve), as the web's WikiLink renders it.
public enum MarkdownLinkState: Sendable, Equatable {
    /// A page, ticket, epic…: links to `href`; `title` is the tooltip ("Ticket · PAY-1 · Title").
    case resolved(href: String, title: String)
    /// Nothing by that name: a ghost link that creates the page.
    case unresolved
}

extension MarkdownLinkState {
    /// The state for a resolved target, as `WikiLink` picks between a link and a ghost.
    public init(_ target: API.LinkTarget) {
        guard target.kind != .unresolved, let href = target.href, !href.isEmpty else {
            self = .unresolved
            return
        }
        self = .resolved(href: href, title: [Self.kindLabel(target), target.displayId ?? "", target.title].filter { !$0.isEmpty }.joined(separator: " · "))
    }

    /// wikilink.tsx `kindLabel`.
    static func kindLabel(_ t: API.LinkTarget) -> String {
        switch t.kind {
        case .artifact, .section: return t.artifactType?.rawValue == "note" ? "Page" : (t.artifactType?.rawValue ?? "").uppercased()
        case .ticket: return "Ticket"
        case .agent: return "Agent"
        case .epic: return "Epic"
        default: return ""
        }
    }
}

/// Heading ids as web/lib/slug.ts makes them (and server/internal/artifacts/outline.go), so
/// "#section" links find their heading.
public enum MarkdownAnchors {
    public static func slug(_ s: String) -> String {
        var out = ""
        var dash = false
        for ch in s.lowercased() {
            if ch.isLetter || ch.unicodeScalars.allSatisfy({ $0.properties.numericType == .decimal }) {
                if dash && !out.isEmpty { out += "-" }
                out.append(ch)
                dash = false
            } else {
                dash = true
            }
        }
        return out.isEmpty ? "section" : out
    }

    /// Dedupes anchors in document order: notes, notes-2, notes-3.
    public struct Anchorer {
        private var seen: [String: Int] = [:]

        public init() {}

        public mutating func next(_ text: String) -> String {
            let base = slug(text)
            let n = seen[base] ?? 0
            seen[base] = n + 1
            return n == 0 ? base : "\(base)-\(n + 1)"
        }
    }
}

/// Where the find bar's query occurs in rendered text, matched as `NativeFindModel.matches` does.
public enum MarkdownFind {
    public static func ranges(of query: String, in text: String, caseSensitive: Bool) -> [NSRange] {
        guard FindLogic.shouldSearch(query: query) else { return [] }
        let ns = text as NSString
        let options: NSString.CompareOptions = caseSensitive ? [] : [.caseInsensitive, .diacriticInsensitive]
        var out: [NSRange] = []
        var search = NSRange(location: 0, length: ns.length)
        while search.length > 0 {
            let found = ns.range(of: query, options: options, range: search)
            if found.location == NSNotFound || found.length == 0 { break }
            out.append(found)
            let next = found.location + found.length
            search = NSRange(location: next, length: ns.length - next)
        }
        return out
    }
}
