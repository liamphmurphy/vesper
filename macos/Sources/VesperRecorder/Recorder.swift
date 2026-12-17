// Local meeting audio adapter. No session credentials enter this process.
// Only an explicit Finish returns audio to the client. Closing the dialog discards it.
import AppKit
import AVFoundation
import Speech
import VesperClient
import ScreenCaptureKit

// The stream delivers only audio. Keep all file access on the sample queue.
private final class SystemAudio: NSObject, SCStreamOutput, @unchecked Sendable {
    private let queue = DispatchQueue(label: "vesper.audio.system")
    private var sink: AVAudioFile?
    private let url: URL
    private var capture: SCStream?
    private var started = false
    private var failed = false
    init(_ url: URL) { self.url = url }

    func start() async throws {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard let display = content.displays.first else { throw CocoaError(.featureUnsupported) }
        let config = SCStreamConfiguration()
        config.capturesAudio = true
        config.excludesCurrentProcessAudio = true
        config.channelCount = 2
        config.sampleRate = 48000
        let filter = SCContentFilter(display: display, excludingWindows: [])
        let stream = SCStream(filter: filter, configuration: config, delegate: nil)
        try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: queue)
        try await stream.startCapture()
        capture = stream
    }

    func begin() { queue.sync { started = true } }
    func pause() { queue.sync { started = false } }

    func stop() async -> Bool {
        pause()
        try? await capture?.stopCapture()
        capture = nil
        return queue.sync {
            defer { sink = nil }
            return !failed && (sink?.length ?? 0) > 0
        }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard started, !failed, type == .audio, let desc = sample.formatDescription,
              let stream = CMAudioFormatDescriptionGetStreamBasicDescription(desc),
              let format = AVAudioFormat(streamDescription: stream),
              sample.numSamples > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(sample.numSamples))
        else { return }
        buffer.frameLength = buffer.frameCapacity
        guard CMSampleBufferCopyPCMDataIntoAudioBufferList(sample, at: 0, frameCount: Int32(sample.numSamples),
                                                          into: buffer.mutableAudioBufferList) == noErr else { return }
        do {
            if sink == nil {
                sink = try AVAudioFile(forWriting: url, settings: format.settings,
                                       commonFormat: format.commonFormat, interleaved: format.isInterleaved)
            }
            try sink?.write(from: buffer)
        } catch { failed = true }
    }
}

private struct Segment: Encodable, Sendable {
    let id: String
    let start_ms: Int
    let end_ms: Int
    var speaker: String
    let text: String
}
private struct Metadata: Encodable {
    let duration: String
    let segments: [Segment]
    let clusters: [LocalCluster]
    let notes: String
    let transcript: String
    let combined: Bool
    let levels: [Int]
}

@main @MainActor
struct Recorder {
    static func main() async throws {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        if CommandLine.arguments.contains("--models") {
            let ready = CoreMLSpeakerModelStore.areAllModelsInstalled()
            let alert = NSAlert()
            alert.messageText = ready ? "Speaker models installed" : "Separate speakers on this Mac"
            alert.informativeText = "WeSpeaker and Pyannote run locally. Download about 32 MB from Hugging Face. Without models, Vesper labels microphone and system audio separately."
            alert.addButton(withTitle: ready ? "Done" : "Download models")
            if !ready { alert.addButton(withTitle: "Cancel") }
            app.activate(ignoringOtherApps: true)
            guard alert.runModal() == .alertFirstButtonReturn, !ready else { return }
            let progress = NSPanel(contentRect: NSRect(x:0,y:0,width:390,height:80),styleMask:[.titled],backing:.buffered,defer:false)
            let bar = NSProgressIndicator(frame:NSRect(x:20,y:26,width:350,height:20))
            bar.isIndeterminate = false
            bar.maxValue = 1
            progress.contentView?.addSubview(bar)
            progress.title = "Preparing speaker models"
            progress.center()
            progress.makeKeyAndOrderFront(nil)
            do {
                _ = try await CoreMLSpeakerModelStore.downloadAllModels { value, detail in
                    Task { @MainActor in bar.doubleValue = value; progress.title = detail }
                }
                progress.orderOut(nil)
                let done = NSAlert()
                done.messageText = "Speaker models ready"
                done.runModal()
            } catch {
                progress.orderOut(nil)
                NSAlert(error:error).runModal()
            }
            return
        }
        let owner = getppid()
        app.activate(ignoringOtherApps: true)
        guard owner > 1 else { return }
        let mode = NSAlert()
        mode.messageText = "Choose meeting audio"
        mode.informativeText = "Record only with everyone’s consent. System audio includes other apps and requires separate permission. Nothing uploads until you save in Recorder."
        mode.addButton(withTitle: "Microphone only")
        mode.addButton(withTitle: "Include system audio")
        mode.addButton(withTitle: "Cancel")
        let choice = mode.runModal()
        guard [.alertFirstButtonReturn, .alertSecondButtonReturn].contains(choice),
              getppid() == owner, await AVCaptureDevice.requestAccess(for: .audio), getppid() == owner else { return }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent("meeting.m4a")
        let audio = try AVAudioRecorder(url: url, settings: [
            AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 44100,
            AVNumberOfChannelsKey: 1, AVEncoderBitRateKey: 96000])
        let remote = folder.appendingPathComponent("system.caf")
        let system = SystemAudio(remote)
        var combined = choice == .alertSecondButtonReturn
        if combined {
            do { try await system.start() }
            catch {
                guard allowFallback("System audio permission or capture is unavailable.") else { return }
                combined = false
            }
        }
        let source = combined ? "Microphone + system audio" : "Microphone"
        let panel = NSAlert()
        panel.messageText = source
        panel.informativeText = "Mic level and private scratchpad. Finish to review your notes locally. Choose whether to attach them before uploading."
        let meter = NSLevelIndicator(frame: NSRect(x: 0, y: 0, width: 310, height: 12))
        meter.levelIndicatorStyle = .continuousCapacity
        meter.maxValue = 60
        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 310, height: 110))
        scroll.hasVerticalScroller = true
        let notes = NSTextView(frame: scroll.bounds)
        notes.isRichText = false
        notes.isAutomaticSpellingCorrectionEnabled = false
        notes.isContinuousSpellCheckingEnabled = false
        scroll.documentView = notes
        let speech = LiveSpeechRecognizer()
        let caption = NSTextField(wrappingLabelWithString: "Preparing on-device captions…")
        caption.preferredMaxLayoutWidth = 310
        caption.maximumNumberOfLines = 3
        let stack = NSStackView(views: [meter, caption, scroll])
        stack.orientation = .vertical
        stack.frame = NSRect(x: 0, y: 0, width: 310, height: 201)
        panel.accessoryView = stack
        audio.isMeteringEnabled = true
        panel.addButton(withTitle: "Finish")
        panel.addButton(withTitle: "Discard")
        var lastCaption = ""
        var levels = [Int]()
        let timer = Timer(timeInterval: 0.2, repeats: true) { _ in
            MainActor.assumeIsolated {
                if getppid() != owner { audio.stop(); app.abortModal() }
                if !audio.isRecording { system.pause() }
                let words = String(speech.transcript.suffix(260))
                if words != lastCaption {
                    lastCaption = words
                    caption.stringValue = String(words.suffix(110))
                    // Only the local GPUI process receives caption updates.
                    if let bytes = try? JSONEncoder().encode(words) {
                        FileHandle.standardError.write(Data("CAPTION ".utf8) + bytes + Data([10]))
                    }
                } else if let problem = speech.problem { caption.stringValue = problem.message }
                audio.updateMeters()
                meter.doubleValue = max(0, 60 + Double(audio.averagePower(forChannel: 0)))
                if audio.isRecording { levels.append(Int(meter.doubleValue)) }
                let elapsed = Int(audio.currentTime)
                panel.messageText = audio.isRecording ? source + String(format: "   %02d:%02d", elapsed / 60, elapsed % 60) : "Recording stopped"
            }
        }
        RunLoop.main.add(timer, forMode: .modalPanel)
        guard getppid() == owner, audio.record() else {
            _ = await system.stop()
            return
        }
        if combined { system.begin() }
        app.activate(ignoringOtherApps: true)
        let live = Task { @MainActor in
            if await speech.prepare(), !Task.isCancelled, audio.isRecording { speech.start() }
        }
        let response = panel.runModal()
        live.cancel()
        speech.stop()
        timer.invalidate()
        audio.stop()
        let hasSystem = await system.stop()
        guard response == .alertFirstButtonReturn, getppid() == owner else { return }
        let file = try AVAudioFile(forReading: url)
        let ms = Int(Double(file.length) * 1000 / file.fileFormat.sampleRate)
        let mix = folder.appendingPathComponent("combined.m4a")
        if combined {
            do {
                guard hasSystem else { throw CocoaError(.fileReadUnknown) }
                try await combine([url, remote], output: mix, duration: ms)
            } catch {
                guard allowFallback("System audio could not be saved.") else { return }
                combined = false
            }
        }
        var turns = await transcribe(url, speaker: "Microphone", duration: ms)
        if combined {
            let systemTurns = await transcribe(remote, speaker: "System", duration: ms)
            let bleed = PeBleedSuppressor(remoteActiveRmsThreshold:0.015,remoteActivityWindowMs:450,bleedRatioThreshold:0.65,bargeInMicRmsThreshold:0.14,transcriptOverlapLagMs:3500,transcriptOverlapLeadMs:2500)
            var next = 0
            turns.removeAll { mic in
                while next < systemTurns.count && systemTurns[next].start_ms <= mic.end_ms + 2500 {
                    let s = systemTurns[next]
                    bleed.recordRemoteFinal(text:s.text,startMs:Int64(s.start_ms),endMs:Int64(s.end_ms))
                    next += 1
                }
                return bleed.shouldSuppressMicFinal(text:mic.text,startMs:Int64(mic.start_ms),endMs:Int64(mic.end_ms))
            }
            turns += systemTurns
            turns.sort { $0.start_ms < $1.start_ms }
        }
        var clusters = [LocalCluster]()
        if let extractor = try? CoreMLWeSpeakerEmbedder(compiledModelURL: CoreMLSpeakerModelStore.modelDirectoryURL()) {
            let segmentation = try? CoreMLPyannoteSegmenter(compiledModelURL: CoreMLSpeakerModelStore.segmentationModelDirectoryURL())
            for (track, channel) in [(url, "Microphone"), (remote, "System")] where turns.contains(where: { $0.speaker == channel }) {
                guard let stream = try? AVAudioFile(forReading: track),
                      let buffer = AVAudioPCMBuffer(pcmFormat: stream.processingFormat, frameCapacity: 4096) else { continue }
                let diarizer = OnDeviceSpeakerDiarizer(extractor: extractor, segmenter: segmentation, synchronousInference: true)
                while stream.framePosition < stream.length {
                    try stream.read(into: buffer)
                    if buffer.frameLength == 0 { break }
                    let ms = Int64(Double(stream.framePosition) * 1000 / stream.processingFormat.sampleRate)
                    _ = diarizer.processAudioBuffer(buffer, atMs: ms)
                }
                let voices = diarizer.clusterEmbeddings()
                guard !voices.isEmpty else { continue }
                clusters += voices.map { LocalCluster(clusterLabel: channel + " · " + $0.clusterLabel, embedding: $0.embedding) }
                for i in turns.indices where turns[i].speaker == channel {
                    let name = diarizer.dominantSpeakerLabel(from: Int64(turns[i].start_ms), to: Int64(turns[i].end_ms))
                    turns[i].speaker = channel + " · " + name
                }
            }
        }
        let meta = Metadata(duration: String(ms), segments: turns, clusters: clusters,
                            notes: notes.string, transcript: turns.map(\.text).joined(separator: "\n"), combined: combined, levels: levels)
        guard getppid() == owner else { return }
        FileHandle.standardOutput.write(try JSONEncoder().encode(meta) + Data([10]))
        FileHandle.standardOutput.write(try Data(contentsOf: combined ? mix : url))
    }

    private static func allowFallback(_ reason: String) -> Bool {
        let alert = NSAlert()
        alert.messageText = reason
        alert.addButton(withTitle: "Continue with microphone only")
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn
    }

    private static func combine(_ inputs: [URL], output: URL, duration: Int) async throws {
        let composition = AVMutableComposition()
        for url in inputs {
            let asset = AVURLAsset(url: url)
            guard let source = try await asset.loadTracks(withMediaType: .audio).first,
                  let track = composition.addMutableTrack(withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid)
            else { throw CocoaError(.fileReadUnknown) }
            let range = try await source.load(.timeRange)
            let length = min(range.duration, CMTime(value: Int64(duration), timescale: 1000))
            try track.insertTimeRange(CMTimeRange(start: range.start, duration: length), of: source, at: .zero)
        }
        guard let export = AVAssetExportSession(asset: composition, presetName: AVAssetExportPresetAppleM4A)
        else { throw CocoaError(.fileWriteUnknown) }
        try await export.export(to: output, as: .m4a)
    }

    private static func transcribe(_ url: URL, speaker: String, duration: Int) async -> [Segment] {
        guard SpeechTranscriber.isAvailable, let locale = await SpeechTranscriber.supportedLocale(equivalentTo: .current),
              await SpeechTranscriber.installedLocales.contains(locale),
              let file = try? AVAudioFile(forReading: url) else { return [] }
        let module = SpeechTranscriber(locale: locale, preset: .transcription)
        let analysis = SpeechAnalyzer(modules: [module])
        let result = Task {
            var turns: [Segment] = []
            for try await segment in module.results where segment.isFinal {
                let start = segment.range.start.seconds * 1000
                let end = segment.range.end.seconds * 1000
                guard start.isFinite, end.isFinite, start >= 0, start < Double(duration), end > start else { continue }
                turns.append(Segment(id: UUID().uuidString, start_ms: Int(start),
                                     end_ms: Int(min(end, Double(duration))), speaker: speaker,
                                     text: String(segment.text.characters)))
            }
            return turns
        }
        do {
            _ = try await analysis.analyzeSequence(from: file)
            try await analysis.finalizeAndFinishThroughEndOfInput()
            return try await result.value
        } catch {
            result.cancel()
            return []
        }
    }
}
