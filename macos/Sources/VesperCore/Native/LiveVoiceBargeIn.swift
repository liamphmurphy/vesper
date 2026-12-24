import Foundation
import VesperClient

/// When the person talking over a persona's spoken answer should cut it short (full-duplex Live
/// Voice, where the microphone stays open behind echo cancellation while the persona speaks).
/// Echo cancellation leaves faint residue of the persona's own voice, which the transcriber can
/// occasionally turn into a stray word, so a barge-in needs more than one recognized word and a
/// voice clearly louder than that residue.
public enum LiveVoiceBargeIn {
    static func words(in transcript: String) -> Int {
        Int(ccCompLiveVoiceBargeInWords(transcript: transcript))
    }
}
