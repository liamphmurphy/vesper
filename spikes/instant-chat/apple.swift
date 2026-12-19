// Standalone on-device diagnostic. No Vesper transport or extra model turn.
// Run with swift spikes/instant-chat/apple.swift on a supported Mac.
import Foundation
import FoundationModels

let prompts = [
    ("cafe", "My new cafe is called Juniper. In two sentences, suggest a slogan including its name and explain it.", "juniper"),
    ("books", "I run a bookshop called Marigold. Suggest a tagline with its name and explain your choice in two sentences.", "marigold"),
]

func firstWord(_ text: String) -> Bool {
    var hasLetter = false
    for c in text {
        if c.isLetter || c.isNumber { hasLetter = true }
        if c.isWhitespace && hasLetter { return true }
    }
    return false
}

func run() async throws {
    guard SystemLanguageModel.default.availability == .available else {
        throw CocoaError(.featureUnsupported)
    }
    print("round,scenario,prewarm,lead_ms,word_ms,complete_ms,snapshots,characters,status")
    for round in 1...2 {
        for (scenario, question, expected) in prompts {
            let first = (round == 1) == (scenario == "books")
            for prewarm in [first, !first] {
                let session = LanguageModelSession()
                if prewarm { session.prewarm() }
                try await Task.sleep(for: .milliseconds(500))
                let start = DispatchTime.now().uptimeNanoseconds
                func ms() -> UInt64 { (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000 }
                var word: UInt64?
                var snapshots = 0
                var answer = ""
                do {
                    for try await update in session.streamResponse(to: question) {
                        answer = update.content
                        snapshots += 1
                        if word == nil && firstWord(answer) { word = ms() }
                    }
                    let complete = ms()
                    guard let word, answer.lowercased().contains(expected) else {
                        print("\(round),\(scenario),\(prewarm),500,,,,,invalid")
                        continue
                    }
                    print("\(round),\(scenario),\(prewarm),500,\(word),\(complete),\(snapshots),\(answer.count),ok")
                } catch {
                    print("\(round),\(scenario),\(prewarm),500,,,,,failed")
                }
            }
        }
    }
}

try await run()
