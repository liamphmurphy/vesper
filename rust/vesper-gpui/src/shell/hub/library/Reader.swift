// AppKit adapter for PDFKit selection, printing and local AVKit playback.
// No credentials or server URL cross this boundary.
import AppKit
import AVKit
import PDFKit

@main @MainActor
final class LibraryReader: NSObject, NSWindowDelegate {
    private let pdf = PDFView()
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 680),
                                  styleMask: [.titled, .closable, .miniaturizable, .resizable],
                                  backing: .buffered, defer: false)
    private var temporaryDirectory: URL?

    static func main() throws {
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
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let reader = LibraryReader()
        defer { if let dir = reader.temporaryDirectory { try? FileManager.default.removeItem(at: dir) } }
        let data = FileHandle.standardInput.readDataToEndOfFile()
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
        let path = CGPath(rect: page.insetBy(dx: 48, dy: 54), transform: nil)
        let document = NSMutableAttributedString(string: title + "\n\n", attributes: [
            .font: NSFont.boldSystemFont(ofSize: 22), .foregroundColor: NSColor.black])
        func flush() throws {
            let setter = CTFramesetterCreateWithAttributedString(document)
            var start = 0
            while start < document.length {
                let frame = CTFramesetterCreateFrame(setter, CFRange(location: start, length: 0), path, nil)
                let count = CTFrameGetVisibleStringRange(frame).length
                guard count > 0 else { throw CocoaError(.fileWriteUnknown) }
                context.beginPDFPage(nil)
                context.textMatrix = .identity
                CTFrameDraw(frame, context)
                context.endPDFPage()
                start += count
            }
            document.mutableString.setString("")
        }
        var code = false
        for line in String(decoding: data, as: UTF8.self).components(separatedBy: "\n") {
            let raw = line.trimmingCharacters(in: .whitespaces)
            if raw.hasPrefix("```") { code.toggle(); continue }
            if !code && (raw == "<!-- pagebreak -->" || raw == "\u{c}") {
                try flush()
                continue
            }
            let literal = code || raw.hasPrefix("|")
            let level = line.prefix(while: { $0 == "#" }).count
            let heading = !literal && (1...6).contains(level) && line.dropFirst(level).first == " "
            let content = heading ? String(line.dropFirst(level + 1)) : line
            let safe = literal ? line : content.replacingOccurrences(of: "![", with: "📎 [")
            let style = NSMutableParagraphStyle()
            style.paragraphSpacing = literal ? 2 : 5
            style.lineBreakMode = literal ? .byCharWrapping : .byWordWrapping
            let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
            let parsed = literal ? nil : try? AttributedString(markdown: safe, options: options)
            let value = NSMutableAttributedString(attributedString: NSAttributedString(parsed ?? AttributedString(safe)))
            value.append(NSAttributedString(string: "\n"))
            let font = heading ? NSFont.boldSystemFont(ofSize: CGFloat(20 - level)) : NSFont.systemFont(ofSize: 12)
            let face = literal ? NSFont.monospacedSystemFont(ofSize: 10, weight: .regular) : font
            value.addAttributes([.font: face, .foregroundColor: NSColor.black, .paragraphStyle: style],
                                range: NSRange(location: 0, length: value.length))
            document.append(value)
        }
        try flush()
        context.closePDF()
        return bytes as Data
    }

    private func present(_ data: Data, _ name: String) throws {
        window.delegate = self
        window.isReleasedWhenClosed = false
        window.title = name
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
            window.contentView = view
            view.player?.play()
        }
        window.center()
        window.makeKeyAndOrderFront(nil)
    }
    @objc private func copyText() { pdf.copy(nil) }
    @objc private func highlight() {
        guard let selection = pdf.currentSelection else { NSSound.beep(); return }
        for line in selection.selectionsByLine() {
            for page in line.pages {
                let mark = PDFAnnotation(bounds: line.bounds(for: page), forType: .highlight, withProperties: nil)
                mark.color = .yellow
                page.addAnnotation(mark)
            }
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
    func windowWillClose(_ notification: Notification) { NSApp.stop(nil) }
}
