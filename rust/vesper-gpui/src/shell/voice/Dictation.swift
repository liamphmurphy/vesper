// One process per consent. Only the transcript crosses the pipe.
import Foundation
import Speech

@main
@MainActor
struct Dictation {
    static func send(_ key: String, _ value: String = "") {
        guard var data = try? JSONEncoder().encode([key: value]) else { return }
        data.append(10)
        FileHandle.standardOutput.write(data)
    }

    static func main() async {
        guard readLine() == "start" else { return }
        // Losing the parent must also close the microphone during preparation.
        let commands = AsyncStream<String> { stream in
            DispatchQueue.global().async {
                while let command = readLine() { stream.yield(command) }
                exit(0)
            }
        }
        guard SpeechTranscriber.isAvailable,
              let locale = await SpeechTranscriber.supportedLocale(equivalentTo: .current),
              await SpeechTranscriber.installedLocales.contains(locale) else {
            send("error", "Install an on-device dictation language in System Settings first.")
            return
        }
        let speech = LiveSpeechRecognizer()
        guard await speech.prepare() else {
            send("error", speech.problem?.message ?? "Dictation unavailable.")
            return
        }
        // Ask the foreground composer to recheck its state after the OS prompt.
        send("ready")
        for await command in commands {
            switch command {
            case "listen":
                speech.start()
                guard speech.listening else {
                    send("error", speech.problem?.message ?? "The microphone could not start.")
                    return
                }
                send("listening")
                Task {
                    for _ in 0..<1200 {
                        try? await Task.sleep(for: .milliseconds(100))
                        if let problem = speech.problem {
                            send("error", problem.message)
                            exit(1)
                        }
                        if !speech.listening { return }
                    }
                    speech.stop()
                    send("error", "Dictation timed out.")
                    exit(1)
                }
            case "finish":
                send("text", await speech.finish().value)
                return
            default:
                speech.stop()
                return
            }
        }
    }
}
