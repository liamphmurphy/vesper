import Foundation
import VesperClient

/// Tells a persona's work notes (what it says between tool calls while it works) apart from its
/// reply, so the chat can draw notes quietly on a rail instead of as answer text.
public enum ChatWorkNoteLogic {
    /// A note's decision tag (`New approach:` / `Surprise:`) and the Markdown after it.
    public static func tagged(_ markdown: String) -> (tag: ChatIntentTag?, body: String) {
        let rust = ccChatWorkNoteTagged(markdown: markdown)
        return (rust.tag, rust.body)
    }
}
