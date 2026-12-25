import Foundation
import VesperClient

// MARK: - Persona helpers

extension PersonaToneInfo: Identifiable {
    public var id: String { value.rawValue }
}

// MARK: - Provider & API Secrets helpers

extension ProviderConnection: Identifiable {
    public var id: String { name }
}

extension ShSetApiSecretOAuthPreset: Identifiable {
    public var id: String { value }
}

// MARK: - Workspace Setup & Image Engine helpers

extension ShSetSetupChecklistItem: Identifiable {}

extension ImageEngineChoice: Identifiable {
    public var id: String { value.rawValue }
}

