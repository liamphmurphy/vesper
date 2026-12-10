import AppKit

/// `vesper-pdf`: the Rust server's offline HTML-to-PDF renderer (rust/crates/vesper-comms/src/pdfrender).
/// Reads one JSON request on stdin, writes `document.pdf` and `page-N.png` previews into
/// the request's `out_dir`, and prints a JSON summary on stdout. Exit 2 means the request
/// was rejected (message on stderr), exit 1 that rendering failed.
@main
struct VesperPDFCLI {
    static let usage = """
    Usage: vesper-pdf < request.json

    Renders HTML to a paginated PDF with WebKit, offline and with page scripts off,
    and rasterizes preview pages with PDFKit. See rust/crates/vesper-comms/src/pdfrender.
    """

    static func main() {
        let args = CommandLine.arguments.dropFirst()
        if args.contains("-h") || args.contains("--help") {
            print(usage)
            exit(0)
        }
        let req: RenderRequest
        do {
            req = try JSONDecoder().decode(RenderRequest.self, from: FileHandle.standardInput.readDataToEndOfFile())
        } catch {
            fail(.invalid("unreadable request: \(error.localizedDescription)"))
        }

        // WebKit needs a running AppKit app to print, but this one never shows up in the Dock
        // or takes focus.
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        Task { @MainActor in
            do throws(RenderError) {
                let summary = try await PDFRenderer.render(req)
                let encoder = JSONEncoder()
                encoder.outputFormatting = [.sortedKeys]
                guard let data = try? encoder.encode(summary) else { fail(.failed("couldn't encode the summary")) }
                FileHandle.standardOutput.write(data)
                FileHandle.standardOutput.write(Data("\n".utf8))
                exit(0)
            } catch {
                fail(error)
            }
        }
        app.run()
    }

    static func fail(_ error: RenderError) -> Never {
        FileHandle.standardError.write(Data("vesper-pdf: \(error.description)\n".utf8))
        exit(error.exitCode)
    }
}
