import XCTest
@testable import VesperCore

/// Tones color small text on the chat cards (risk pills, stances, test counts), so the text form of
/// each must read at 4.5:1 on the card and on the pill tinted behind it.
final class ChatToneTests: XCTestCase {
    private let light = ThemeTokens(mode: .light, colors: PaletteTokens.duskLight)
    private let dark = ThemeTokens(mode: .dark, colors: PaletteTokens.duskDark)

    private func assertReadable(_ tone: ChatTone, in theme: ThemeTokens, file: StaticString = #filePath, line: UInt = #line) throws {
        let text = try XCTUnwrap(tone.textHex(in: theme), file: file, line: line)
        let card = try XCTUnwrap(theme.colors["surface-sunken"], file: file, line: line)
        let pill = PaletteTokens.mix(card, text, weight: ChatTone.pillTint)
        XCTAssertGreaterThanOrEqual(PaletteTokens.contrast(text, card), 4.5, "\(tone) on the card", file: file, line: line)
        XCTAssertGreaterThanOrEqual(PaletteTokens.contrast(text, pill), 4.5, "\(tone) on its pill", file: file, line: line)
    }

    func testDuskLightTonesReadAsText() throws {
        let card = try XCTUnwrap(light.colors["surface-sunken"])
        // The fills the pills used to draw their text with.
        XCTAssertLessThan(PaletteTokens.contrast(try XCTUnwrap(light.colors["state-progress"]), card), 4.5)
        XCTAssertLessThan(PaletteTokens.contrast(try XCTUnwrap(light.colors["state-done"]), card), 4.5)
        for tone in [ChatTone.positive, .warning, .negative, .accent, .neutral] {
            try assertReadable(tone, in: light)
        }
    }

    func testLightModeTextIsTheFillDarkenedNotAnotherHue() throws {
        let fill = try XCTUnwrap(light.colors["state-progress"])
        let text = try XCTUnwrap(ChatTone.warning.textHex(in: light))
        XCTAssertLessThan(PaletteTokens.luminance(text), PaletteTokens.luminance(fill))
        let rgb = try XCTUnwrap(RGBA(hex: text))
        XCTAssertTrue(rgb.red > rgb.green && rgb.green > rgb.blue, "\(text) should still be amber")
    }

    func testDarkModeKeepsFillsThatAlreadyRead() throws {
        for tone in [ChatTone.positive, .warning, .negative] {
            let fill = try XCTUnwrap(dark.colors[tone.token])
            XCTAssertEqual(tone.textHex(in: dark), fill.lowercased(), "\(tone)")
            try assertReadable(tone, in: dark)
        }
    }

    func testToneNamesAndMissingTokens() {
        XCTAssertEqual(ChatTone("Success"), .positive)
        XCTAssertEqual(ChatTone("green"), .positive)
        XCTAssertEqual(ChatTone("amber"), .warning)
        XCTAssertEqual(ChatTone("caution"), .warning)
        XCTAssertEqual(ChatTone("failed"), .negative)
        XCTAssertEqual(ChatTone("info"), .accent)
        XCTAssertEqual(ChatTone(nil), .neutral)
        XCTAssertEqual(ChatTone("teal"), .neutral)
        XCTAssertNil(ChatTone.warning.textHex(in: ThemeTokens(mode: .light)), "no palette yet, so the card falls back to the fill")
    }
}
