import Foundation
import Testing
@testable import VesperCore

/// Defaults that used to live on Swift forwarders are declared on the Rust export
/// (`#[uniffi::export(default(...))]`), so callers that omit an argument must get exactly the value
/// the forwarder supplied.
@Suite("Rust export defaults")
struct RustExportDefaultsTests {
    @Test("omitted arguments take the Rust-declared default")
    func omittedArgumentsTakeTheDeclaredDefault() {
        #expect(knShellPageHref(id: "p1") == knShellPageHref(id: "p1", title: ""))
        #expect(
            ccChatRichBlockKnowledgeSegment(raw: "   ")
                == ccChatRichBlockKnowledgeSegment(raw: "   ", fallback: "Untitled")
        )
        #expect(shSetDockNewChatHref() == shSetDockNewChatHref(personaId: nil))
        #expect(
            csScrollDistanceFromBottom(contentHeight: 900, containerHeight: 300, contentOffsetY: 100)
                == csScrollDistanceFromBottom(
                    contentHeight: 900, containerHeight: 300, contentOffsetY: 100, contentInsetBottom: 0
                )
        )
        #expect(
            csScrollShouldAutoScrollWhileStreaming(isNearBottom: true)
                == csScrollShouldAutoScrollWhileStreaming(isNearBottom: true, isActiveTab: true)
        )
    }
}
