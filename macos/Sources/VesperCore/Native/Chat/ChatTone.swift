import Foundation
import VesperClient

/// A tone a chat card colors something with ("positive", "warning"…), from a block's `tone` field
/// or a card's own status.
public typealias ChatTone = CcChatTone

extension CcChatTone {
    public init(_ name: String?) {
        self = ccChatToneParse(name: name)
    }

    /// The palette token the tone fills bars, dots and meters with.
    public var token: String {
        ccChatToneToken(tone: self)
    }
}
