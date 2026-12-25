import Foundation
import VesperClient

/// Pure logic for reusable prompt templates / custom `/` and `#` commands.
public enum ChatPromptTemplateLogic {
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
