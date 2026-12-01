import XCTest
@testable import VesperCore

final class LiveVoiceBargeInTests: XCTestCase {
    func testTwoSpokenWordsAtAClearLevelInterrupt() {
        XCTAssertTrue(LiveVoiceBargeIn.shouldInterrupt(transcript: "wait, stop", peakLevel: 0.6))
    }

    func testASingleStrayWordDoesNotInterrupt() {
        XCTAssertFalse(LiveVoiceBargeIn.shouldInterrupt(transcript: "the", peakLevel: 0.9), "echo residue can yield one word")
    }

    func testQuietSpeechDoesNotInterrupt() {
        XCTAssertFalse(LiveVoiceBargeIn.shouldInterrupt(transcript: "hold on there", peakLevel: LiveVoiceBargeIn.minimumLevel - 0.01))
        XCTAssertTrue(LiveVoiceBargeIn.shouldInterrupt(transcript: "hold on there", peakLevel: LiveVoiceBargeIn.minimumLevel))
    }

    func testPunctuationAndSpacingAreNotWords() {
        XCTAssertEqual(LiveVoiceBargeIn.words(in: "  um …  -  "), 1)
        XCTAssertFalse(LiveVoiceBargeIn.shouldInterrupt(transcript: "… ?", peakLevel: 1))
        XCTAssertEqual(LiveVoiceBargeIn.words(in: "set 2 timers"), 3)
    }
}
