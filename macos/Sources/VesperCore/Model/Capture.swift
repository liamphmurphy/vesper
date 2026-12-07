import Foundation
import VesperClient

// Port of desktop/src/capture.ts: quick capture requests and global shortcut validation.

public enum CaptureKind: String, Sendable, CaseIterable {
    case note, message

    fileprivate var rust: ShBrCaptureKind {
        switch self {
        case .note: .note
        case .message: .message
        }
    }
}

public struct CaptureInput: Sendable {
    public var kind: CaptureKind
    public var text: String
    /// message: one of the person's persona ids; empty for their default persona.
    public var personaId: String?
    public init(kind: CaptureKind, text: String, personaId: String? = nil) {
        self.kind = kind
        self.text = text
        self.personaId = personaId
    }
}

public enum Capture {
    static let maxText = 100_000
    static let noteTitleMax = 120

    /// The existing API call for a capture, or a message to show.
    public static func buildCaptureRequest(_ input: CaptureInput) -> Result<APICall, CaptureError> {
        do {
            let call = try shBrCaptureBuildRequest(
                kind: input.kind.rust,
                text: input.text,
                personaId: input.personaId
            )
            let body = (try? JSONDecoder().decode(APIBody.self, from: Data(call.bodyJson.utf8))) ?? [:]
            return .success(APICall(method: call.method, path: call.path, body: body))
        } catch let ShBrError.Validation(message) {
            return .failure(CaptureError(message))
        } catch let ShBrError.Malformed(message) {
            return .failure(CaptureError(message))
        } catch {
            return .failure(CaptureError(error.localizedDescription))
        }
    }

    /// Where to go after a successful capture, from the API's response. Only known id shapes are used.
    public static func captureResultHref(_ kind: CaptureKind, response: Any?) -> String? {
        let json: String?
        if let response, JSONSerialization.isValidJSONObject(response),
           let data = try? JSONSerialization.data(withJSONObject: response)
        {
            json = String(decoding: data, as: UTF8.self)
        } else {
            json = nil
        }
        return shBrCaptureResultHref(kind: kind.rust, responseJson: json)
    }

    // MARK: Global shortcuts

    /// Validates an accelerator for a global shortcut: at least one modifier other than Shift, then exactly one key.
    public static func validateGlobalShortcut(_ raw: String?) -> Result<String, CaptureError> {
        do {
            return .success(try shBrCaptureValidateGlobalShortcut(raw: raw))
        } catch let ShBrError.Validation(message) {
            return .failure(CaptureError(message))
        } catch let ShBrError.Malformed(message) {
            return .failure(CaptureError(message))
        } catch {
            return .failure(CaptureError(error.localizedDescription))
        }
    }

    /// Renders an accelerator with macOS symbols for display (⌥⇧Space).
    public static func formatAccelerator(_ accelerator: String) -> String {
        shBrCaptureFormatAccelerator(accelerator: accelerator)
    }

    public static func canonicalModifier(_ m: String) -> String {
        shBrCaptureCanonicalModifier(modifier: m)
    }

    /// The system feature that owns this shortcut, or nil.
    public static func systemShortcutConflict(_ accelerator: String) -> String? {
        shBrCaptureSystemShortcutConflict(accelerator: accelerator)
    }
}

public struct CaptureError: Error, Equatable, Sendable {
    public var message: String
    public init(_ message: String) { self.message = message }
}
