import Foundation
import VesperClient

// Port of desktop/src/services.ts: "Send to Vesper" and "Send Text to Vesper" as Automator Quick
// Actions in ~/Library/Services. Both hand files to Vesper with `open -a`, which arrives as an
// open-files event, the same path as a Dock drop. Selected text is first written to a temporary
// .txt file. Nothing is put into a URL. Nothing here touches ~/Library/Services unless `install`
// is called with that directory; tests pass a scratch directory.

public enum QuickActions {
    public static let filesName = "Send to Vesper"
    public static let textName = "Send Text to Vesper"

    public struct Spec: Sendable, Equatable {
        public var name: String
        public var script: String
        /// 0: stdin (text), 1: as arguments (files).
        public var inputMethod: Int
        public var inputType: String
        public var sendFileTypes: [String]
        public var sendTypes: [String]

        var ffiValue: ShSetQuickActionSpec {
            ShSetQuickActionSpec(
                name: name,
                script: script,
                inputMethod: Int64(inputMethod),
                inputType: inputType,
                sendFileTypes: sendFileTypes,
                sendTypes: sendTypes
            )
        }

        init(ffi: ShSetQuickActionSpec) {
            self.name = ffi.name
            self.script = ffi.script
            self.inputMethod = Int(ffi.inputMethod)
            self.inputType = ffi.inputType
            self.sendFileTypes = ffi.sendFileTypes
            self.sendTypes = ffi.sendTypes
        }

        public init(
            name: String,
            script: String,
            inputMethod: Int,
            inputType: String,
            sendFileTypes: [String],
            sendTypes: [String]
        ) {
            self.name = name
            self.script = script
            self.inputMethod = inputMethod
            self.inputType = inputType
            self.sendFileTypes = sendFileTypes
            self.sendTypes = sendTypes
        }
    }

    /// Single-quotes for a POSIX shell.
    public static func shQuote(_ s: String) -> String {
        shSetServicesShQuote(s: s)
    }

    public static func filesScript(appPath: String) -> String {
        shSetServicesFilesScript(appPath: appPath)
    }

    public static func textScript(appPath: String) -> String {
        shSetServicesTextScript(appPath: appPath)
    }

    public static func specs(appPath: String) -> [Spec] {
        shSetServicesSpecs(appPath: appPath).map(Spec.init(ffi:))
    }

    public static func infoPlist(_ spec: Spec) -> String {
        shSetServicesInfoPlist(spec: spec.ffiValue)
    }

    public static func documentWflow(_ spec: Spec) -> String {
        shSetServicesDocumentWflow(spec: spec.ffiValue)
    }

    /// ~/Library/Services
    public static func servicesDirectory(home: String = NSHomeDirectory()) -> URL {
        URL(fileURLWithPath: home).appendingPathComponent("Library/Services", isDirectory: true)
    }

    /// Writes both Quick Actions into `directory`, replacing earlier copies. Returns the bundle paths.
    @discardableResult
    public static func install(appPath: String, into directory: URL) throws -> [URL] {
        let fm = FileManager.default
        var written: [URL] = []
        for spec in specs(appPath: appPath) {
            let bundle = directory.appendingPathComponent("\(spec.name).workflow", isDirectory: true)
            let contents = bundle.appendingPathComponent("Contents", isDirectory: true)
            try? fm.removeItem(at: bundle)
            try fm.createDirectory(at: contents, withIntermediateDirectories: true)
            try infoPlist(spec).write(to: contents.appendingPathComponent("Info.plist"), atomically: true, encoding: .utf8)
            try documentWflow(spec).write(to: contents.appendingPathComponent("document.wflow"), atomically: true, encoding: .utf8)
            written.append(bundle)
        }
        return written
    }

    public static func uninstall(from directory: URL) {
        for name in [filesName, textName] {
            try? FileManager.default.removeItem(at: directory.appendingPathComponent("\(name).workflow"))
        }
    }

    public static func isInstalled(in directory: URL) -> Bool {
        [filesName, textName].allSatisfy {
            FileManager.default.fileExists(atPath: directory.appendingPathComponent("\($0).workflow/Contents/document.wflow").path)
        }
    }

    /// The .app bundle containing an executable (/Applications/Vesper.app/Contents/MacOS/Vesper →
    /// /Applications/Vesper.app), or nil when it isn't inside one (a dev build).
    public static func appBundlePath(executablePath: String) -> String? {
        shSetServicesAppBundlePath(executablePath: executablePath)
    }
}
