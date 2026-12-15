// One process per utterance. Audio stays inside the recognizer.
import AVFoundation
import Foundation
import Speech

@main
@MainActor
struct Dictation {
    static func send(_ key: String, _ value: String = "") {
        send([key: value])
    }

    static func send(_ event: [String: String]) {
        guard var data = try? JSONEncoder().encode(event) else { exit(1) }
        data.append(10)
        FileHandle.standardOutput.write(data)
    }

    static var microphoneAllowed: Bool {
        AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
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
        var live = false
        for await command in commands {
            switch command {
            case "listen", "live":
                live = command == "live"
                let monitor = live
                guard !monitor || microphoneAllowed else { return }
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
                        if monitor {
                            guard microphoneAllowed else {
                                speech.stop()
                                send("error", "Microphone permission lost.")
                                exit(1)
                            }
                            if !speech.transcript.isEmpty {
                                send([
                                    "tick": speech.transcript,
                                    "revision": String(speech.lastChange.timeIntervalSince1970.bitPattern),
                                    "silence": String(-speech.lastChange.timeIntervalSinceNow),
                                    "settled": String(speech.settled)
                                ])
                            }
                        }
                    }
                    speech.stop()
                    send("error", "Dictation timed out.")
                    exit(1)
                }
            case let request where live:
                // A queued silence decision must never commit newer speech.
                guard request == "finish \(speech.lastChange.timeIntervalSince1970.bitPattern)",
                      speech.listening, speech.problem == nil, microphoneAllowed else {
                    speech.stop()
                    return
                }
                let text = await speech.finish().value
                guard speech.problem == nil, microphoneAllowed else { return }
                send("text", text)
                return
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
