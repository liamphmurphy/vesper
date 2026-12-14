import Foundation
import Testing
@testable import VesperCore

/// UniFFI generates `CaseIterable` for fieldless Rust enums (`generate_case_iterable_conformance`
/// in `rust/vesper-client/uniffi.toml`), in Rust declaration order. Pickers, segmented controls and
/// menus show `allCases` as-is, so reordering a Rust enum reorders the UI: these pin the order the
/// hand-written lists used to spell out.
@Suite("generated enum conformances")
struct GeneratedEnumConformanceTests {
    @Test("allCases follows Rust declaration order")
    func allCasesFollowsRustDeclarationOrder() {
        #expect(KnPrintStyle.allCases == [.clean, .editorial, .compact, .technical])
        #expect(KeTableAlignment.allCases == [.none, .left, .center, .right])
        #expect(KlPropertyType.allCases == [.text, .number, .bool, .date, .list])
        #expect(SlDash.allCases == [.solid, .dash, .dot, .dashDot, .longDash])
        #expect(NgGateKind.allCases == [.approval, .humanReply, .mockupReview])
        #expect(OqActionCategory.allCases == [.capture, .chat, .calendar, .places])
        #expect(
            ShWsResizeHandle.allCases
                == [.topLeft, .top, .topRight, .right, .bottomRight, .bottom, .bottomLeft, .left]
        )
    }
}
