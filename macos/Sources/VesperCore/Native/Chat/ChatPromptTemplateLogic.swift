import Foundation
import VesperClient

/// Pure logic for reusable prompt templates / custom `/` and `#` commands.
public enum ChatPromptTemplateLogic {
    /// Normalizes a user-provided label or slug into a valid lowercase command trigger
    /// (letters, digits, hyphens, starting with a letter, max 48 characters).
    public static func normalizeSlug(_ raw: String) -> String {
        ccChatPromptTemplateNormalizeSlug(raw: raw)
    }

    /// Suggests a short title and slug from an existing chat message body.
    public static func suggestFromMessage(_ body: String) -> (title: String, slug: String) {
        let rust = ccChatPromptTemplateSuggestFromMessage(body: body)
        return (title: rust.title, slug: rust.slug)
    }

    /// Returns templates applicable to the current persona and space, deduplicating by slug
    /// in favor of the most specific scope: Persona+Space > Space > Persona > Personal.
    public static func applicableTemplates(
        _ templates: [API.PromptTemplate],
        personaId: String?,
        spaceId: String?
    ) -> [API.PromptTemplate] {
        let byId = Dictionary(templates.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let ids = ccChatPromptTemplateApplicableIds(
            templates: templates.map(rustInput),
            personaId: personaId,
            spaceId: spaceId
        )
        return ids.compactMap { byId[$0] }
    }

    /// Matches applicable templates for a completion query typed after `/` or `#`.
    public static func matchingTemplates(
        _ templates: [API.PromptTemplate],
        query: String,
        personaId: String?,
        spaceId: String?
    ) -> [API.PromptTemplate] {
        let byId = Dictionary(templates.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let ids = ccChatPromptTemplateMatchingIds(
            templates: templates.map(rustInput),
            query: query,
            personaId: personaId,
            spaceId: spaceId
        )
        return ids.compactMap { byId[$0] }
    }

    /// Parses a `#slug [arg]` single-line prompt template invocation (in addition to `/slug [arg]`).
    public static func parseHashTrigger(_ text: String) -> ChatParsedCommand? {
        guard let rust = ccChatPromptTemplateParseHashTrigger(text: text) else { return nil }
        return ChatParsedCommand(name: rust.name, arg: rust.arg)
    }

    /// Detects an active `#query` menu at the start of a single-line composer draft.
    public static func hashMenuQuery(for text: String) -> String? {
        ccChatPromptTemplateHashMenuQuery(text: text)
    }

    /// True if the template body references `{{input}}` (with optional whitespace inside braces).
    public static func hasInputPlaceholder(_ body: String) -> Bool {
        ccChatPromptTemplateHasInputPlaceholder(body: body)
    }

    /// Expands `{{input}}` and `{{clipboard}}` placeholders in a template body.
    public static func expand(body: String, input: String, clipboard: String?) -> String {
        ccChatPromptTemplateExpand(body: body, input: input, clipboard: clipboard)
    }

    /// Human-readable scope badge for a template in the composer completion menu and Settings.
    public static func scopeLabel(
        template: API.PromptTemplate,
        personas: [API.Persona],
        spaces: [API.ChatSpace]
    ) -> String {
        let pName = template.personaId?.value.flatMap { pid in personas.first(where: { $0.id == pid })?.name }
        let sName = template.spaceId?.value.flatMap { sid in spaces.first(where: { $0.id == sid })?.name }
        return ccChatPromptTemplateScopeLabel(personaName: pName, spaceName: sName)
    }

    private static func rustInput(_ tpl: API.PromptTemplate) -> CcChatPromptTemplateInput {
        CcChatPromptTemplateInput(
            id: tpl.id,
            slug: tpl.slug,
            title: tpl.title,
            description: tpl.description,
            personaId: tpl.personaId?.value,
            spaceId: tpl.spaceId?.value
        )
    }
}
