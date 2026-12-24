import Foundation
import VesperClient

/// Active-engine overview for one media capability (music, video, tts, ...).
extension MediaCapabilityGroup: Identifiable {
    public var id: String { capability.rawValue }
}

/// Pure helpers for schema-driven media provider settings (Swift adapter over Rust `shell/settings/media_provider.rs`).
public enum MediaProviderHelpers {
    private static func ffiField(_ field: API.MediaFieldSpec) -> ShSetMediaFieldSpec {
        ShSetMediaFieldSpec(
            key: field.key,
            isSecret: field.kind == .secret,
            defaultValue: field.default,
            showWhen: field.showWhen
        )
    }

    /// Human-readable label for a capability pill or heading.
    public static func capabilityLabel(_ cap: API.MediaCapability) -> String {
        shSetMediaCapabilityLabel(capability: cap.rawValue)
    }

    /// All providers advertising `capability`, in server registration order.
    public static func providers(
        for capability: API.MediaCapability,
        in data: API.MediaProvidersResponse?
    ) -> [API.MediaProvider] {
        guard let data else { return [] }
        return data.providers.filter { $0.capabilities.contains(capability) }
    }

    /// Builds a `PUT /media/providers/{id}` payload, omitting `secrets` when no secret draft is non-empty.
    public static func buildProviderPatch(
        for provider: API.MediaProvider,
        draftSettings: [String: String],
        draftSecrets: [String: String]
    ) -> API.UpdateMediaProviderRequest {
        let patch = shSetMediaBuildProviderPatch(
            fields: provider.fields.map(ffiField),
            savedSettings: provider.settings,
            draftSettings: draftSettings,
            draftSecrets: draftSecrets
        )
        return API.UpdateMediaProviderRequest(secrets: patch.secrets, settings: patch.settings)
    }
}
