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

    private func present(_ data: Data, _ name: String) throws {
        window.delegate = self
        window.isReleasedWhenClosed = false
        window.title = name
        if CommandLine.arguments.dropFirst(2).first == "--print-preview" {
            let scroll = NSTextView.scrollableTextView()
            guard let text = scroll.documentView as? NSTextView else { return }
            text.isEditable = false
            text.isSelectable = true
            text.textContainerInset = NSSize(width: 32, height: 28)
            text.backgroundColor = .white
            let document = NSMutableAttributedString(
                string: name + "\n\n",
                attributes: [.font: NSFont.boldSystemFont(ofSize: 24), .foregroundColor: NSColor.black])
            let body = String(decoding: data, as: UTF8.self)
            for line in body.components(separatedBy: "\n") {
                let level = line.prefix(while: { $0 == "#" }).count
                let isHeading = (1...6).contains(level) && line.dropFirst(level).first == " "
                let content = isHeading ? String(line.dropFirst(level + 1)) : line
                let font = isHeading ? NSFont.boldSystemFont(ofSize: CGFloat(21 - level)) : NSFont.systemFont(ofSize: 14)
                let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
                let parsed = try? AttributedString(markdown: content, options: options)
                let rendered = NSMutableAttributedString(attributedString: NSAttributedString(parsed ?? AttributedString(content)))
                rendered.addAttributes([.font: font, .foregroundColor: NSColor.black],
                                       range: NSRange(location: 0, length: rendered.length))
                document.append(rendered)
                document.append(NSAttributedString(string: "\n"))
            }
            text.textStorage?.setAttributedString(document)
            let button = NSButton(title: "Print…", target: text, action: #selector(NSView.printView(_:)))
            let stack = NSStackView(views: [button, scroll])
            stack.orientation = .vertical
            stack.edgeInsets = NSEdgeInsets(top: 10, left: 12, bottom: 12, right: 12)
            scroll.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -24).isActive = true
            window.contentView = stack
            window.setContentSize(NSSize(width: 780, height: 680))
        } else if data.starts(with: Data("%PDF-".utf8)), let document = PDFDocument(data: data) {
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
