import Foundation

/// When the person talking over a persona's spoken answer should cut it short (full-duplex Live
/// Voice, where the microphone stays open behind echo cancellation while the persona speaks).
/// Echo cancellation leaves faint residue of the persona's own voice, which the transcriber can
/// occasionally turn into a stray word, so a barge-in needs more than one recognized word and a
/// voice clearly louder than that residue.
public enum LiveVoiceBargeIn {
    /// Recognized words needed before the answer stops.
    public static let minimumWords = 2
    /// Peak microphone level (0…1, the Live Voice meter's scale) the person's speech must reach.
    public static let minimumLevel: Float = 0.35

    /// Whether what the microphone picked up during the answer is the person speaking over it.
    /// `peakLevel` is the loudest the microphone has been since it opened for the answer.
    public static func shouldInterrupt(transcript: String, peakLevel: Float) -> Bool {
        guard peakLevel >= minimumLevel else { return false }
        return words(in: transcript) >= minimumWords
    }

    static func words(in transcript: String) -> Int {
        transcript.split { $0.isWhitespace || $0.isNewline }
            .filter { $0.contains { $0.isLetter || $0.isNumber } }
            .count
    }
}
