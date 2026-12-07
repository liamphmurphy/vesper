import Foundation
import VesperClient

/// Thin adapter keeping `MermaidSVG.num(_:)` for `MermaidLayout.swift`.
/// The full SVG builder, text metrics, markers, and style parser live in Rust (`scenes/embeds/mermaid/svg.rs`).
enum MermaidSVG {
    static func num(_ v: Double) -> String {
        emMermaidSvgNum(v: v)
    }
}
