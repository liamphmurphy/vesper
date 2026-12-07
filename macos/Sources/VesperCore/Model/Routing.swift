import Foundation
import VesperClient

// Port of desktop/src/routing.ts. Backed by the Rust core (`shell/nav/routing.rs`).

public enum NavigationKind: Sendable, Equatable {
    case vesper, playground, external, ignore
}

public let defaultPlaygroundPorts: [Int] = [8090, 8091, 8092, 8093, 8094]

/// - vesper: same origin as `serverURL`
/// - playground: matching host on a Playground port
/// - external: other http(s) and mailto URLs
/// - ignore: about:blank, javascript:, data: and anything unparsable
public func classifyNavigation(_ targetURL: String, serverURL: String, playgroundPorts: [Int] = defaultPlaygroundPorts) -> NavigationKind {
    switch shNavClassifyNavigation(
        targetUrl: targetURL,
        serverUrl: serverURL,
        playgroundPorts: playgroundPorts.map(Int64.init)
    ) {
    case .vesper: .vesper
    case .playground: .playground
    case .external: .external
    case .ignore: .ignore
    }
}

/// Strips a trailing " · Vesper", " - Vesper" or " — Vesper" so narrow tabs stay readable.
public func cleanTabTitle(_ rawTitle: String?) -> String {
    shNavCleanTabTitle(rawTitle: rawTitle)
}

/// URLs of recently closed tabs, newest last.
public struct ClosedTabStack: Sendable {
    private var stack: [String] = []
    private let maxItems: Int

    public init(maxItems: Int = 25) { self.maxItems = maxItems }

    public mutating func push(_ url: String) {
        stack = shNavClosedTabPush(stack: stack, url: url, maxItems: UInt32(max(0, maxItems)))
    }

    public mutating func pop() -> String? { stack.popLast() }
    public var size: Int { stack.count }
    public func peek() -> String? { stack.last }
}
