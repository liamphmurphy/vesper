import Foundation
import VesperClient

/// Why a mockup's CSS can't be turned into presentation attributes. The message names the rule,
/// selector or property in the server's words, so the person (or agent) can fix the source.
public struct MockupSVGNormalizeError: Error, Sendable, Equatable, CustomStringConvertible {
    public let message: String

    public init(message: String) { self.message = message }

    public var description: String { message }
}

/// Rewrites simple CSS (`<style>` rules with type, class, id and `*` selectors, and `style`
/// attributes) into presentation attributes, then removes every `<style>` element and `class` and
/// `style` attribute, so CSS-styled SVGs can enter mockup SVG profile v1.
///
/// Backed by `rust/vesper-client` (`scenes::mockup_svg::normalizer`).
public enum MockupSVGNormalizer {
    public static func normalize(_ source: String) throws(MockupSVGNormalizeError) -> String {
        do {
            return try msNormalizeSvg(source: source)
        } catch let MsError.Normalize(message) {
            throw MockupSVGNormalizeError(message: message)
        } catch {
            throw MockupSVGNormalizeError(message: String(describing: error))
        }
    }
}

/// Thin adapter exposing strict selector/stylesheet validation for unit tests.
struct MockupSVGCSS {
    let strict: Bool

    init(strict: Bool) { self.strict = strict }

    mutating func parseSelectorList(_ list: String) throws(MockupSVGNormalizeError) {
        do {
            try msValidateCssSelectorList(list: list)
        } catch let MsError.Normalize(message) {
            throw MockupSVGNormalizeError(message: message)
        } catch {
            throw MockupSVGNormalizeError(message: String(describing: error))
        }
    }

    mutating func parseStylesheet(_ text: String) throws(MockupSVGNormalizeError) {
        do {
            try msValidateCssStylesheet(text: text)
        } catch let MsError.Normalize(message) {
            throw MockupSVGNormalizeError(message: message)
        } catch {
            throw MockupSVGNormalizeError(message: String(describing: error))
        }
    }
}
