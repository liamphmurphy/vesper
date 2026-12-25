import Foundation
import Testing
@testable import VesperCore

struct TextSizeZoomTests {
    @Test func allCasesAreStrictlyIncreasing() {
        let scales = AppearanceTextSize.allCases.map(\.scale)
        #expect(scales.first == 0.80)
        #expect(scales.last == 1.75)
        for i in 1..<scales.count {
            #expect(scales[i] > scales[i - 1])
        }
    }

    @Test func legacyPresetsKeepExactScales() {
        #expect(AppearanceTextSize.small.scale == 0.92)
        #expect(AppearanceTextSize.default.scale == 1.0)
        #expect(AppearanceTextSize.large.scale == 1.12)
        #expect(AppearanceTextSize.larger.scale == 1.25)
    }

    @Test func themeTokensUsesAppearanceTextSizeScale() {
        for size in AppearanceTextSize.allCases {
            let tokens = ThemeTokens(mode: .dark, textSize: size.rawValue)
            #expect(tokens.typeScale == size.scale)
            #expect(tokens.pointSize(.body) == ThemeTokens.TextStyle.body.metrics.size * size.scale)
        }
        #expect(ThemeTokens(mode: .dark, textSize: nil).typeScale == 1.0)
        #expect(ThemeTokens(mode: .dark, textSize: "unknown").typeScale == 1.0)
    }

    @Test func contentTextScaleClamps() {
        #expect(shSetClampContentTextScale(value: 0.1) == 0.80)
        #expect(shSetClampContentTextScale(value: 3.0) == 1.75)
        #expect(shSetClampContentTextScale(value: .nan) == 1.0)
        #expect(shSetClampContentTextScale(value: .infinity) == 1.0)
        #expect(shSetClampContentTextScale(value: 1.254) == 1.25)

        let pref = AppearancePreference(contentTextScale: 1.35)
        #expect(pref.contentTextScale == 1.35)
    }

    @Test func appearancePreferenceDecodesLegacyJSONWithoutContentTextScale() throws {
        let legacyJSON = #"{"mode":"dark","palette":"dusk","textSize":"large","custom":{"base":"neutral","dark":{},"light":{}}}"#
        let decoded = try JSONDecoder().decode(AppearancePreference.self, from: Data(legacyJSON.utf8))
        #expect(decoded.mode == .dark)
        #expect(decoded.palette == "dusk")
        #expect(decoded.textSize == .large)
        #expect(decoded.contentTextScale == 1.0)
    }

    @Test func normalizePreservesContentTextScale() {
        let normalized = AppearancePreference.normalize(["textSize": "small", "contentTextScale": 1.45])
        #expect(normalized.textSize == .small)
        #expect(normalized.contentTextScale == 1.45)

        let clamped = AppearancePreference.normalize(["contentTextScale": 9.9])
        #expect(clamped.contentTextScale == 1.75)
    }

    @Test func contentScaleIsIndependentOfInterfaceTypeScale() {
        let tokens = ThemeTokens(mode: .dark, textSize: AppearanceTextSize.xxxlarge.rawValue, contentTextScale: 1.25)
        #expect(tokens.typeScale == 1.75)
        #expect(tokens.contentScale == 1.25)
        #expect(tokens.pointSize(.body) == ThemeTokens.TextStyle.body.metrics.size * 1.75)
        #expect(tokens.contentPointSize(.body) == ThemeTokens.TextStyle.body.metrics.size * 1.25)
    }

    @Test func chatAvatarSizeMetricsAndDockedClamp() {
        #expect(AppearanceChatAvatarSize.small.points == 24)
        #expect(AppearanceChatAvatarSize.small.gutterSpacing == 8)
        #expect(AppearanceChatAvatarSize.small.bodyLeadingInset == 32)

        #expect(AppearanceChatAvatarSize.medium.points == 36)
        #expect(AppearanceChatAvatarSize.medium.gutterSpacing == 10)
        #expect(AppearanceChatAvatarSize.medium.bodyLeadingInset == 46)

        #expect(AppearanceChatAvatarSize.large.points == 48)
        #expect(AppearanceChatAvatarSize.large.gutterSpacing == 12)
        #expect(AppearanceChatAvatarSize.large.bodyLeadingInset == 60)

        #expect(AppearanceChatAvatarSize.small.resolved(docked: true) == .small)
        #expect(AppearanceChatAvatarSize.medium.resolved(docked: true) == .medium)
        #expect(AppearanceChatAvatarSize.large.resolved(docked: true) == .medium)
        #expect(AppearanceChatAvatarSize.large.resolved(docked: false) == .large)
    }

    @Test func chatAvatarSizeDefaultsToMediumAndSurvivesPersistence() throws {
        #expect(AppearancePreference().chatAvatarSize == .medium)
        #expect(ThemeTokens(mode: .dark).chatAvatarSize == .medium)

        // Legacy JSON without chatAvatarSize decodes to .medium.
        let legacyJSON = #"{"mode":"dark","palette":"dusk","textSize":"default","custom":{"base":"neutral","dark":{},"light":{}}}"#
        let decodedLegacy = try JSONDecoder().decode(AppearancePreference.self, from: Data(legacyJSON.utf8))
        #expect(decodedLegacy.chatAvatarSize == .medium)

        // Round-trip encode/decode preserves non-default size.
        let encoded = try JSONEncoder().encode(AppearancePreference(chatAvatarSize: .large))
        let decodedLarge = try JSONDecoder().decode(AppearancePreference.self, from: encoded)
        #expect(decodedLarge.chatAvatarSize == .large)

        // normalize parses valid values and ignores invalid ones.
        let normalized = AppearancePreference.normalize(["chatAvatarSize": "small"])
        #expect(normalized.chatAvatarSize == .small)
        let ignored = AppearancePreference.normalize(["chatAvatarSize": "giant"])
        #expect(ignored.chatAvatarSize == .medium)
    }
}
