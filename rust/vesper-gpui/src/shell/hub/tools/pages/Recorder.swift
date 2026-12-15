// Local microphone adapter. No session credentials enter this process.
// Only an explicit Finish returns audio to the client. Closing the dialog discards it.
import AppKit
import AVFoundation
import Speech

@main @MainActor
struct Recorder {
    static func main() async throws {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let owner = getppid()
        guard owner > 1, await AVCaptureDevice.requestAccess(for: .audio), getppid() == owner else { return }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent("meeting.m4a")
        let audio = try AVAudioRecorder(url: url, settings: [
            AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 44100,
            AVNumberOfChannelsKey: 1, AVEncoderBitRateKey: 96000])
        let panel = NSAlert()
        panel.messageText = "Recording microphone"
        panel.informativeText = "Finish to transcribe on this Mac when available. Choose Save in Recorder to upload the recording. Only record with everyone’s consent."
        panel.addButton(withTitle: "Finish")
        panel.addButton(withTitle: "Discard")
        let timer = Timer(timeInterval: 1, repeats: true) { _ in
            MainActor.assumeIsolated {
                if getppid() != owner { audio.stop(); app.abortModal() }
                let elapsed = Int(audio.currentTime)
                panel.messageText = audio.isRecording ? String(format:"Recording microphone   %02d:%02d",elapsed / 60,elapsed % 60) : "Recording stopped"
            }
        }
        RunLoop.main.add(timer, forMode: .modalPanel)
        guard audio.record(forDuration: 3600) else { return }
        app.activate(ignoringOtherApps: true)
        let response = panel.runModal()
        timer.invalidate()
        audio.stop()
        guard response == .alertFirstButtonReturn, getppid() == owner else { return }
        let file = try AVAudioFile(forReading: url)
        let ms = Int(Double(file.length) * 1000 / file.fileFormat.sampleRate)
        var transcript = ""
        if SpeechTranscriber.isAvailable, let locale = await SpeechTranscriber.supportedLocale(equivalentTo: .current),
           await SpeechTranscriber.installedLocales.contains(locale) {
            let module = SpeechTranscriber(locale: locale, preset: .transcription)
            let analysis = SpeechAnalyzer(modules: [module])
            let result = Task {
                var text = ""
                for try await segment in module.results where segment.isFinal { text += String(segment.text.characters) }
                return text
            }
            do {
                _ = try await analysis.analyzeSequence(from: file)
                try await analysis.finalizeAndFinishThroughEndOfInput()
                transcript = try await result.value
            } catch { result.cancel() }
        }
        let data = try JSONEncoder().encode(["duration": String(ms), "transcript": transcript])
        FileHandle.standardOutput.write(data + Data([10]))
        FileHandle.standardOutput.write(try Data(contentsOf: url))
    }
}
