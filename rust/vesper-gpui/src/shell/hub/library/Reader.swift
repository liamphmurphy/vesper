// AppKit adapter for PDFKit selection, printing and local AVKit playback.
// No credentials or server URL cross this boundary.
import AppKit
import AVKit
import PDFKit
import MapKit

@main @MainActor
final class LibraryReader: NSObject, NSWindowDelegate, MKMapViewDelegate {
    private struct Geography: Decodable {
        struct Pin: Decodable { let lat, lon: Double; let label: String; let detail: String? }
        struct Route: Decodable { let points: [[Double]]; let color: UInt32 }
        let pins: [Pin]
        let routes: [Route]
        let start: Double
    }
    private var colors: [ObjectIdentifier: NSColor] = [:]
    func mapView(_ mapView: MKMapView, rendererFor overlay: MKOverlay) -> MKOverlayRenderer {
        guard let line = overlay as? MKPolyline else { return MKOverlayRenderer(overlay: overlay) }
        let renderer = MKPolylineRenderer(polyline: line)
        renderer.lineWidth = 4
        renderer.strokeColor = colors[ObjectIdentifier(line)] ?? .systemPurple
        return renderer
    }

    private func presentMap(_ bytes: Data) throws {
        let data = try JSONDecoder().decode(Geography.self, from: bytes)
        let map = MKMapView(frame: window.contentView!.bounds)
        map.delegate = self
        map.showsCompass = true
        map.showsScale = true
        map.showsZoomControls = true
        // Match the offline plot's longitude seam, including short Pacific routes.
        var rect = MKMapRect.null
        func projected(_ coordinate: CLLocationCoordinate2D) -> MKMapPoint {
            var point = MKMapPoint(coordinate)
            if coordinate.longitude < data.start { point.x += MKMapSize.world.width }
            rect = rect.union(MKMapRect(x: point.x, y: point.y, width: 1, height: 1))
            return point
        }
        for (index, pin) in data.pins.enumerated() {
            let mark = MKPointAnnotation()
            mark.coordinate = CLLocationCoordinate2D(latitude: pin.lat, longitude: pin.lon)
            guard CLLocationCoordinate2DIsValid(mark.coordinate) else { continue }
            mark.title = "\(index + 1) · \(pin.label)"
            mark.subtitle = pin.detail
            map.addAnnotation(mark)
            _ = projected(mark.coordinate)
        }
        for route in data.routes {
            let points = route.points.compactMap { pair -> MKMapPoint? in
                guard pair.count == 2 else { return nil }
                let c = CLLocationCoordinate2D(latitude: pair[0], longitude: pair[1])
                return CLLocationCoordinate2DIsValid(c) ? projected(c) : nil
            }
            guard points.count > 1 else { continue }
            let line = MKPolyline(points: points, count: points.count)
            let color = route.color
            colors[ObjectIdentifier(line)] = NSColor(srgbRed: CGFloat((color >> 16) & 255)/255,
                green: CGFloat((color >> 8) & 255)/255, blue: CGFloat(color & 255)/255, alpha: 1)
            map.addOverlay(line)
        }
        if !rect.isNull {
            map.setVisibleMapRect(rect.insetBy(dx: -300, dy: -300),
                edgePadding: NSEdgeInsets(top: 68, left: 48, bottom: 48, right: 48), animated: false)
        }
        window.contentView = map
        window.center()
        window.makeKeyAndOrderFront(nil)
    }

    private let pdf = PDFView()
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 680),
                                  styleMask: [.titled, .closable, .miniaturizable, .resizable],
                                  backing: .buffered, defer: false)
    private var temporaryDirectory: URL?
    private var session: [String: Any]?
    private var savedPosition = ""
    private var notes: [(PDFPage, String)] = []


    static func main() throws {
        if CommandLine.arguments.dropFirst(2).first == "--speak" {
            let voice = MessageVoice()
            try voice.start()
            withExtendedLifetime(voice) { RunLoop.main.run() }
            return
        }
        // Render one bounded page without opening a window or writing the PDF to disk.
        if CommandLine.arguments.count == 3, CommandLine.arguments[1] == "--inline-page" {
            let data = FileHandle.standardInput.readDataToEndOfFile()
            guard let number = Int(CommandLine.arguments[2]), number > 0,
                  let document = PDFDocument(data: data), !document.isLocked,
                  number <= document.pageCount, let page = document.page(at: number - 1)
            else { exit(1) }
            let bounds = page.bounds(for: .cropBox)
            guard bounds.width.isFinite, bounds.height.isFinite, bounds.width > 0, bounds.height > 0
            else { exit(1) }
            let thumb = page.thumbnail(of: NSSize(width: 1440, height: 1440), for: .cropBox)
            guard let bitmap = thumb.tiffRepresentation.flatMap({ NSBitmapImageRep(data: $0) }),
                  let png = bitmap.representation(using: .png, properties: [:])
            else { exit(1) }
            let output = FileHandle.standardOutput
            output.write(Data("\(document.pageCount)\n".utf8))
            output.write(png)
            return
        }
        if CommandLine.arguments.dropFirst(2).first == "--render-document" {
            let source = FileHandle.standardInput.readDataToEndOfFile()
            let bytes = try printDocument(source, title: CommandLine.arguments[1])
            FileHandle.standardOutput.write(bytes)
            return
        }
        if CommandLine.arguments.dropFirst(2).first == "--export-images" {
            let images = try JSONDecoder().decode([Data].self, from: FileHandle.standardInput.readDataToEndOfFile())
            let result = NSMutableData()
            guard let consumer = CGDataConsumer(data: result as CFMutableData),
                  let context = CGContext(consumer: consumer, mediaBox: nil, nil) else { exit(1) }
            for bytes in images {
                guard let bitmap = NSBitmapImageRep(data: bytes), let image = bitmap.cgImage else { exit(1) }
                var rect = CGRect(x: 0, y: 0, width: image.width, height: image.height)
                let box = NSData(bytes: &rect, length: MemoryLayout<CGRect>.size)
                context.beginPDFPage([kCGPDFContextMediaBox as String: box] as CFDictionary)
                context.draw(image, in: rect)
                context.endPDFPage()
            }
            context.closePDF()
            FileHandle.standardOutput.write(result as Data)
            return
        }
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let reader = LibraryReader()
        defer { if let dir = reader.temporaryDirectory { try? FileManager.default.removeItem(at: dir) } }
        var data = FileHandle.standardInput.readDataToEndOfFile()
        if CommandLine.arguments.dropFirst(2).first == "--study" {
            guard let split = data.firstIndex(of: 10) else { exit(1) }
            reader.session = try JSONSerialization.jsonObject(with: data.prefix(upTo: split)) as? [String: Any]
            data = Data(data.dropFirst(split + 1))
        }
        let name = CommandLine.arguments.dropFirst().first ?? "Library"
        try reader.present(data, name)
        app.activate(ignoringOtherApps: true)
        withExtendedLifetime(reader) { app.run() }
    }

    // Preview and print the same pages. Never fetch an attachment while printing.
    private static func printDocument(_ data: Data, title: String) throws -> Data {
        let bytes = NSMutableData()
        var page = CGRect(x: 0, y: 0, width: 612, height: 792)
        guard let consumer = CGDataConsumer(data: bytes),
              let context = CGContext(consumer: consumer, mediaBox: &page, nil)
        else { throw CocoaError(.fileWriteUnknown) }
        struct PrintJob: Decodable {
            let markdown, style: String
            let metadata: Bool
            let images: [String: Data]
        }
        let job = try? JSONDecoder().decode(PrintJob.self, from: data)
        let contentBox = page.insetBy(dx: 48, dy: 54)
        var height = contentBox.height
        var started = false
        func begin() {
            if !started { context.beginPDFPage(nil); started = true }
        }
        func end() {
            if started { context.endPDFPage(); started = false }
            height = contentBox.height
        }
        let document = NSMutableAttributedString(string: title + "\n\n", attributes: [
            .font: NSFont.boldSystemFont(ofSize: 22), .foregroundColor: NSColor.black])
        if job?.metadata == true {
            document.append(NSAttributedString(string: "Vesper · " + Date().formatted() + "\n\n",
                attributes: [.font: NSFont.systemFont(ofSize: 10), .foregroundColor: NSColor.darkGray]))
        }
        func flush() throws {
            let setter = CTFramesetterCreateWithAttributedString(document)
            var start = 0
            while start < document.length {
                let rect = CGRect(x: contentBox.minX, y: contentBox.minY, width: contentBox.width, height: height)
                let path = CGPath(rect: rect, transform: nil)
                let frame = CTFramesetterCreateFrame(setter, CFRange(location: start, length: 0), path, nil)
                let count = CTFrameGetVisibleStringRange(frame).length
                if count == 0 && started { end(); continue }
                guard count > 0 else { throw CocoaError(.fileWriteUnknown) }
                begin()
                context.textMatrix = .identity
                CTFrameDraw(frame, context)
                start += count
                if start < document.length { end() }
                else {
                    let used = CTFramesetterSuggestFrameSizeWithConstraints(setter,
                        CFRange(location: start - count, length: count), nil,
                        CGSize(width: rect.width, height: .greatestFiniteMagnitude), nil)
                    height = max(0, height - ceil(used.height) - 8)
                    if height < 32 { end() }
                }
            }
            document.mutableString.setString("")
        }
        var code = false
        let source = job?.markdown ?? String(decoding: data, as: UTF8.self)
        for line in source.components(separatedBy: "\n") {
            let raw = line.trimmingCharacters(in: .whitespaces)
            if raw.hasPrefix("```") { code.toggle(); continue }
            if !code && (raw == "<!-- pagebreak -->" || raw == "\u{c}") {
                try flush()
                end()
                continue
            }
            if !code, let bytes = job?.images[raw], let image = NSBitmapImageRep(data: bytes)?.cgImage {
                try flush()
                let scale = min(contentBox.width / CGFloat(image.width), (contentBox.height - 16) / CGFloat(image.height), 1)
                let size = CGSize(width: CGFloat(image.width)*scale, height: CGFloat(image.height)*scale)
                if size.height > height { end() }
                begin()
                height -= size.height
                context.draw(image, in: CGRect(origin: CGPoint(x: contentBox.midX - size.width/2, y: contentBox.minY + height), size: size))
                height -= 12
                if height < 32 { end() }
                continue
            }
            let table = !code && raw.hasPrefix("|") && raw.hasSuffix("|")
            if table && raw.allSatisfy({ "|-: ".contains($0) }) { continue }
            let literal = code || table
            let level = line.prefix(while: { $0 == "#" }).count
            let heading = !literal && (1...6).contains(level) && line.dropFirst(level).first == " "
            let content = heading ? String(line.dropFirst(level + 1)) : line
            let safe = table ? raw.dropFirst().dropLast().split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }.joined(separator: "\t") : literal ? line : content.replacingOccurrences(of: "![", with: "📎 [")
            let style = NSMutableParagraphStyle()
            if table {
                let count = max(1, safe.components(separatedBy: "\t").count)
                style.tabStops = []
                style.defaultTabInterval = contentBox.width / CGFloat(count)
            }
            style.paragraphSpacing = literal ? 2 : 5
            style.lineBreakMode = literal ? .byCharWrapping : .byWordWrapping
            let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
            let parsed = literal ? nil : try? AttributedString(markdown: safe, options: options)
            let value = NSMutableAttributedString(attributedString: NSAttributedString(parsed ?? AttributedString(safe)))
            value.append(NSAttributedString(string: "\n"))
            let font = heading ? NSFont.boldSystemFont(ofSize: CGFloat(20 - level)) : NSFont.systemFont(ofSize: job?.style == "Large" ? 16 : job?.style == "Compact" ? 10 : 12)
            let face = literal ? NSFont.monospacedSystemFont(ofSize: 10, weight: .regular) : font
            value.addAttributes([.font: face, .foregroundColor: NSColor.black, .paragraphStyle: style],
                                range: NSRange(location: 0, length: value.length))
            document.append(value)
        }
        try flush()
        end()
        context.closePDF()
        return bytes as Data
    }

    private func present(_ data: Data, _ name: String) throws {
        window.delegate = self
        window.isReleasedWhenClosed = false
        window.title = name
        if CommandLine.arguments.dropFirst(2).first == "--map" { try presentMap(data); return }
        let printing = CommandLine.arguments.dropFirst(2).first == "--print-preview"
        let bytes = printing ? try Self.printDocument(data, title: name) : data
        if bytes.starts(with: Data("%PDF-".utf8)), let document = PDFDocument(data: bytes) {
            pdf.document = document
            pdf.autoScales = true
            let bar = NSStackView(views: [
                NSButton(title: "Copy", target: self, action: #selector(copyText)),
                NSButton(title: "Highlight", target: self, action: #selector(highlight)),
                NSButton(title: "Save annotated copy…", target: self, action: #selector(save)),
                NSButton(title: "Print…", target: self, action: #selector(printPDF))
            ])
            if session?["restoreFailed"] as? Bool == true {
                window.subtitle = "Couldn’t restore reading progress. Reopen to retry. Position sync paused."
            } else if session?["marksFailed"] as? Bool == true {
                window.subtitle = "Couldn’t load annotations. Reopen to retry."
            }
            if session != nil {
                bar.addArrangedSubview(NSButton(title: "Margin note…", target: self, action: #selector(note)))
                bar.addArrangedSubview(NSButton(title: "Notes", target: self, action: #selector(listNotes)))
                bar.addArrangedSubview(NSButton(title: "Flashcard…", target: self, action: #selector(card)))
            }
            let zoom = NSSegmentedControl(labels: ["−", "Fit", "+"], trackingMode: .momentary,
                                          target: self, action: #selector(zoomPage(_:)))
            zoom.setAccessibilityLabel("PDF zoom")
            zoom.setToolTip("Zoom out", forSegment: 0)
            zoom.setToolTip("Fit to window", forSegment: 1)
            zoom.setToolTip("Zoom in", forSegment: 2)
            bar.addArrangedSubview(zoom)
            let stack = NSStackView(views: [bar, pdf])
            stack.orientation = .vertical
            stack.edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 0, right: 0)
            pdf.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
            window.contentView = stack
        } else {
            let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false,
                                                     attributes: [.posixPermissions: 0o700])
            temporaryDirectory = dir
            let url = dir.appendingPathComponent("media").appendingPathExtension((name as NSString).pathExtension)
            try data.write(to: url, options: .withoutOverwriting)
            let view = AVPlayerView()
            view.player = AVPlayer(url: url)
            if let raw = ProcessInfo.processInfo.environment["VESPER_SEEK_MS"], let ms = Int64(raw), ms > 0 {
                view.player?.seek(to: CMTime(value: ms, timescale: 1000))
            }
            window.contentView = view
            view.player?.play()
        }
        window.center()
        window.makeKeyAndOrderFront(nil)
        guard let session, let doc = pdf.document else { return }
        for mark in session["annotations"] as? [[String: Any]] ?? [] {
            guard let loc = mark["locator"] as? [String: Any], let i = loc["page_index"] as? Int,
                  i >= 0, i < doc.pageCount, let page = doc.page(at: i) else { continue }
            annotate(page, loc["rects"] as? [[Double]] ?? [], mark["note"] as? String ?? "")
        }
        let pos = session["position"] as? [String: Any] ?? [:]
        if let scale = pos["zoom"] as? Double, (0.2...6.0).contains(scale) { pdf.autoScales = false; pdf.scaleFactor = scale }
        if let i = pos["page_index"] as? Int, i >= 0, i < doc.pageCount, let page = doc.page(at: i) { pdf.go(to: page) }
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .PDFViewPageChanged, object: pdf)
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .PDFViewScaleChanged, object: pdf)
    }
    @objc private func zoomPage(_ sender: NSSegmentedControl) {
        switch sender.selectedSegment {
        case 0: pdf.zoomOut(nil)
        case 1: pdf.autoScales = true
        case 2: pdf.zoomIn(nil)
        default: break
        }
    }
    @objc private func copyText() { pdf.copy(nil) }
    private func publish(_ event: [String: Any]) {
        guard session != nil, var data = try? JSONSerialization.data(withJSONObject: event) else { return }
        data.append(10)
        FileHandle.standardOutput.write(data)
    }
    @objc private func changed() {
        NSObject.cancelPreviousPerformRequests(withTarget: self, selector: #selector(savePosition), object: nil)
        perform(#selector(savePosition), with: nil, afterDelay: 0.6)
    }
    @objc private func savePosition() {
        guard session?["restoreFailed"] as? Bool != true,
              let doc = pdf.document, let page = pdf.currentPage, doc.pageCount > 0 else { return }
        let index = doc.index(for: page)
        let key = "\(index):\(pdf.scaleFactor)"
        guard savedPosition != key else { return }
        savedPosition = key
        publish(["position": ["page_index": index, "total_pages": doc.pageCount, "zoom": pdf.scaleFactor],
                 "percent": 100 * Double(index + 1) / Double(doc.pageCount)])
    }
    private func annotate(_ page: PDFPage, _ rects: [[Double]], _ note: String) {
        for r in rects where r.count == 4 && r[2] > 0 && r[3] > 0 {
            let mark = PDFAnnotation(bounds: CGRect(x: r[0], y: r[1], width: r[2], height: r[3]), forType: .highlight, withProperties: nil)
            mark.color = .yellow
            mark.contents = note
            page.addAnnotation(mark)
        }
        if !note.isEmpty { notes.append((page, note)) }
    }
    @objc private func listNotes() {
        let menu = NSMenu()
        for (i, entry) in notes.enumerated() {
            let item = menu.addItem(withTitle: String(entry.1.prefix(80)), action: #selector(goToNote(_:)), keyEquivalent: "")
            item.target = self
            item.tag = i
        }
        if notes.isEmpty { menu.addItem(withTitle: "No margin notes", action: nil, keyEquivalent: "") }
        menu.popUp(positioning: nil, at: window.mouseLocationOutsideOfEventStream, in: window.contentView)
    }
    @objc private func goToNote(_ item: NSMenuItem) { pdf.go(to: notes[item.tag].0) }
    @objc private func note() { capture("note") }
    @objc private func card() { capture("card") }
    @objc private func highlight() { capture("highlight") }
    private func capture(_ kind: String) {
        guard let doc = pdf.document, let selection = pdf.currentSelection,
              let text = selection.string, !text.isEmpty else { NSSound.beep(); return }
        var input = ""
        if kind != "highlight" {
            let alert = NSAlert()
            alert.messageText = kind == "card" ? "Question for this passage" : "Margin note"
            alert.informativeText = String(text.prefix(180))
            let field = NSTextField(frame: CGRect(x: 0, y: 0, width: 340, height: 26))
            alert.accessoryView = field
            alert.addButton(withTitle: "Save")
            alert.addButton(withTitle: "Cancel")
            alert.window.initialFirstResponder = field
            guard alert.runModal() == .alertFirstButtonReturn else { return }
            input = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !input.isEmpty else { return }
        }
        for (idx, page) in selection.pages.enumerated() {
            let rects = selection.selectionsByLine().filter { $0.pages.contains(page) }.map { line -> [Double] in
                let r = line.bounds(for: page)
                return [r.minX, r.minY, r.width, r.height]
            }
            let note = kind == "note" && idx == 0 ? input : ""
            annotate(page, rects, note)
            publish(["quote": text, "note": note, "color": "yellow", "locator": ["page_index": doc.index(for: page), "rects": rects],
                     "question": kind == "card" && idx == 0 ? input : ""])
        }
        pdf.clearSelection()
    }
    @objc private func printPDF() {
        pdf.document?.printOperation(for: .shared, scalingMode: .pageScaleToFit, autoRotate: true)?.run()
    }
    @objc private func save() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        panel.nameFieldStringValue = "Annotated.pdf"
        if panel.runModal() == .OK, let url = panel.url, pdf.document?.write(to: url) != true {
            let alert = NSAlert()
            alert.messageText = "Could not save this PDF."
            alert.runModal()
        }
    }
    func windowWillClose(_ notification: Notification) { savePosition(); NSApp.stop(nil) }
}

// One child per playback. No server URL or credentials are passed to the helper.
@MainActor
private final class MessageVoice: NSObject, AVAudioPlayerDelegate, @preconcurrency AVSpeechSynthesizerDelegate {
    private var player: AVAudioPlayer?
    private let system = AVSpeechSynthesizer()
    private var current: AVSpeechUtterance?
    private var offset = 0
    private var paused = false
    private var rate: Float = 1

    func start() throws {
        guard let first = readLine(), let input = try JSONSerialization.jsonObject(with: Data(first.utf8)) as? [String: Any] else { exit(1) }
        if let encoded = input["speech"] as? String, let data = Data(base64Encoded: encoded),
           let audio = try? AVAudioPlayer(data: data) {
            audio.enableRate = true
            audio.delegate = self
            if audio.play() { player = audio }
        }
        if player == nil {
            system.delegate = self
            guard let body = input["body"] as? String, !body.isEmpty else { exit(1) }
            speak(body)
        }
        FileHandle.standardOutput.write(Data((player == nil ? "System voice\n" : "Persona voice\n").utf8))
        DispatchQueue.global().async {
            while let cmd = readLine() {
                DispatchQueue.main.async { self.command(cmd) }
            }
            exit(0)
        }
    }
    private func speak(_ text: String) {
        let next = AVSpeechUtterance(string: text)
        next.rate = min(AVSpeechUtteranceMaximumSpeechRate, AVSpeechUtteranceDefaultSpeechRate * rate)
        offset = 0
        current = next
        system.speak(next)
        if paused { system.pauseSpeaking(at: .immediate) }
    }
    private func command(_ line: String) {
        if line == "toggle" {
            paused.toggle()
            if let player {
                if paused { player.pause() } else { player.play() }
            } else if paused { system.pauseSpeaking(at: .immediate) } else { system.continueSpeaking() }
        } else if line.hasPrefix("rate "), let value = Float(line.dropFirst(5)), (0.5...2).contains(value) {
            rate = value
            if let player { player.rate = rate }
            else if let current {
                let text = (current.speechString as NSString).substring(from: offset)
                system.stopSpeaking(at: .immediate)
                speak(text)
            }
        }
    }
    func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully: Bool) { exit(successfully ? 0 : 1) }
    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        if utterance === current { exit(0) }
    }
    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, willSpeakRangeOfSpeechString range: NSRange, utterance: AVSpeechUtterance) {
        if utterance === current { offset = range.location }
    }
}
