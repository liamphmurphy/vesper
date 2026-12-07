import Foundation
import VesperClient

/// Status pill representation for a registered media provider.
public struct MediaProviderStatus: Sendable, Equatable {
    public let tone: SettingsBadgeTone
    public let label: String

    public init(tone: SettingsBadgeTone, label: String) {
        self.tone = tone
        self.label = label
    }
}

/// Active-engine overview for one media capability (music, video, tts, ...).
public struct MediaCapabilityGroup: Sendable, Equatable, Identifiable {
    public let capability: API.MediaCapability
    public let label: String
    public let providers: [API.MediaProvider]
    public let active: API.MediaProvider?
    public let selectedId: String?

    public var id: String { capability.rawValue }

    public init(
        capability: API.MediaCapability,
        label: String,
        providers: [API.MediaProvider],
        active: API.MediaProvider?,
        selectedId: String?
    ) {
        self.capability = capability
        self.label = label
        self.providers = providers
        self.active = active
        self.selectedId = selectedId
    }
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

    private static func ffiProvider(_ provider: API.MediaProvider) -> ShSetMediaProviderInput {
        ShSetMediaProviderInput(
            id: provider.id,
            capabilities: provider.capabilities.map(\.rawValue),
            available: provider.available,
            enabled: provider.enabled,
            comingSoon: provider.comingSoon,
            settings: provider.settings,
            fields: provider.fields.map(ffiField)
        )
    }

    /// Human-readable label for a capability pill or heading.
    public static func capabilityLabel(_ cap: API.MediaCapability) -> String {
        shSetMediaCapabilityLabel(capability: cap.rawValue)
    }

    /// Short pill label shown on provider cards.
    public static func capabilityPillLabel(_ cap: API.MediaCapability) -> String {
        shSetMediaCapabilityPillLabel(capability: cap.rawValue)
    }

    /// Merges field defaults, saved settings, and unsaved draft edits for non-secret fields.
    public static func effectiveSettings(
        for provider: API.MediaProvider,
        draftSettings: [String: String] = [:]
    ) -> [String: String] {
        shSetMediaEffectiveSettings(
            fields: provider.fields.map(ffiField),
            savedSettings: provider.settings,
            draftSettings: draftSettings
        )
    }

    /// True when every condition in `field.showWhen` matches the effective setting value.
    public static func isFieldVisible(_ field: API.MediaFieldSpec, settings: [String: String]) -> Bool {
        shSetMediaIsFieldVisible(showWhen: field.showWhen, settings: settings)
    }

    /// Visible fields in descriptor order for the given effective settings.
    public static func visibleFields(
        for provider: API.MediaProvider,
        settings: [String: String]
    ) -> [API.MediaFieldSpec] {
        let indices = shSetMediaVisibleFieldIndices(fields: provider.fields.map(ffiField), settings: settings)
        return indices.map { provider.fields[Int($0)] }
    }

    /// All providers advertising `capability`, in server registration order.
    public static func providers(
        for capability: API.MediaCapability,
        in data: API.MediaProvidersResponse?
    ) -> [API.MediaProvider] {
        guard let data else { return [] }
        return data.providers.filter { $0.capabilities.contains(capability) }
    }

    /// Resolved active provider for `capability`: workspace default when ready, else first available enabled provider.
    public static func activeProvider(
        for capability: API.MediaCapability,
        in data: API.MediaProvidersResponse?
    ) -> API.MediaProvider? {
        guard let data else { return nil }
        let idx = shSetMediaActiveProviderIndex(
            capability: capability.rawValue,
            providers: data.providers.map(ffiProvider),
            defaults: data.defaults
        )
        return idx.map { data.providers[Int($0)] }
    }

    /// Capability groups in display order for every capability with at least one registered provider.
    public static func capabilityGroups(in data: API.MediaProvidersResponse?) -> [MediaCapabilityGroup] {
        guard let data else { return [] }
        let plans = shSetMediaCapabilityGroups(
            knownCapabilities: API.MediaCapability.allKnown.map(\.rawValue),
            providers: data.providers.map(ffiProvider),
            defaults: data.defaults
        )
        return plans.map { plan in
            MediaCapabilityGroup(
                capability: API.MediaCapability(rawValue: plan.capability),
                label: plan.label,
                providers: plan.providerIndices.map { data.providers[Int($0)] },
                active: plan.activeIndex.map { data.providers[Int($0)] },
                selectedId: plan.selectedId
            )
        }
    }

    /// Status badge tone and label for a provider card.
    public static func providerStatus(_ provider: API.MediaProvider) -> MediaProviderStatus {
        let s = shSetMediaProviderStatus(
            available: provider.available,
            enabled: provider.enabled,
            comingSoon: provider.comingSoon
        )
        return MediaProviderStatus(tone: SettingsBadgeTone(ffi: s.tone), label: s.label)
    }

    /// True when any non-secret effective value differs from the saved config or any secret draft has non-whitespace input.
    public static func hasDirtyChanges(
        for provider: API.MediaProvider,
        draftSettings: [String: String],
        draftSecrets: [String: String]
    ) -> Bool {
        shSetMediaHasDirtyChanges(
            fields: provider.fields.map(ffiField),
            savedSettings: provider.settings,
            draftSettings: draftSettings,
            draftSecrets: draftSecrets
        )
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
