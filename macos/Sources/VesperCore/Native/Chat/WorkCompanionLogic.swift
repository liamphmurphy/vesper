import Foundation
import VesperClient

public typealias DockedChatStarter = CcChatDockedStarter

extension CcChatDockedStarter: Identifiable {}

/// Pure formatting, context-marker, and starter helpers for native Companion Chat
/// (`app:work`) and Knowledge Chat (`app:knowledge` / `page:<id>`).
public enum WorkCompanionLogic {
    /// Server cuts message text at this marker (`rust/crates/vesper-runner-runs/src/runs/chat_personas.rs`).
    public static let knowledgeContextMarker = "\n\n<!-- vesper:knowledge-context -->\n"

    public static func companionWelcome() -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        let rust = ccChatWorkCompanionWelcome()
        return (rust.whereText, rust.intro, rust.starters)
    }

    public static func knowledgeContextBody(
        _ body: String,
        pagePath: String?,
        pageTitle: String?,
        screen: String?,
        unsavedDraft: String? = nil,
        savedBody: String? = nil
    ) -> String {
        ccChatWorkCompanionKnowledgeContextBody(
            body: body,
            pagePath: pagePath,
            pageTitle: pageTitle,
            screen: screen,
            unsavedDraft: unsavedDraft,
            savedBody: savedBody
        )
    }

    public static func knowledgeWelcome(pageTitle: String?, screen: String?) -> (whereText: String, intro: String, starters: [DockedChatStarter]) {
        let rust = ccChatWorkCompanionKnowledgeWelcome(pageTitle: pageTitle, screen: screen)
        return (rust.whereText, rust.intro, rust.starters)
    }
}
