import Foundation
import VesperClient

/// The bridge from the Rust core's rich-block parsers (`rust/vesper-client/src/rich_blocks`) to
/// the specs the cards draw. Each spec's `parse` calls its Rust parser and maps the `Rb*` record
/// onto the spec's own shape, so views and tests keep using the spec.
enum RustRichBlock {
    /// Runs a Rust parser, turning its error into the message the card shows.
    static func parse<Record>(
        _ parser: () throws -> Record
    ) -> Result<Record, ChatVisualizationError> {
        parse(parser, map: { $0 })
    }

    /// Runs a Rust parser and maps its record, turning its error into the message the card shows.
    static func parse<Record, Spec>(
        _ parser: () throws -> Record,
        map: (Record) -> Spec
    ) -> Result<Spec, ChatVisualizationError> {
        do {
            return .success(map(try parser()))
        } catch let RbError.Invalid(message) {
            return .failure(ChatVisualizationError(message))
        } catch {
            return .failure(ChatVisualizationError(error.localizedDescription))
        }
    }
}
