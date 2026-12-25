import CoreGraphics
import Foundation
import VesperClient

// MARK: - Design Tree Edits & Hit Testing (thin Swift adapters over rust/vesper-client)

extension DsDevicePreset: Identifiable {}

// MARK: - Prototype Player (backed by rust/vesper-client)

extension DsPrototypeScreen: Identifiable {}

extension DesignPrototypePlayer {
    public init(start: String) {
        self.init(at: start, back: [], start: start)
    }
    public mutating func follow(to: String) {
        guard to != at else { return }
        back.append(at)
        if back.count > 100 { back.removeFirst() }
        at = to
    }
    public mutating func goBack() -> String? {
        guard let prev = back.popLast() else { return nil }
        let from = at
        at = prev
        return from
    }
    public mutating func restart() {
        at = start
        back = []
    }
}

// MARK: - Inspect Codegen (CSS / Tailwind / React) & SVG / PDF Exporters

extension DesignInspectTarget {
    public var label: String {
        switch self {
        case .css: "CSS"
        case .tailwind: "Tailwind"
        case .react: "React"
        }
    }
}

