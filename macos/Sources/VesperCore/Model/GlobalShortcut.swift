import Foundation
import VesperClient

// Maps a validated accelerator ("Alt+Shift+Space", see Capture.validateGlobalShortcut) to the
// virtual key code and Carbon modifier mask RegisterEventHotKey wants, and back (the recorder).
// Key codes are the kVK_ANSI_* / kVK_* values from HIToolbox; backed by Rust (`shell/nav/global_shortcut.rs`).

public struct HotKeyBinding: Sendable, Equatable {
    public var keyCode: UInt32
    public var modifiers: UInt32
    public init(keyCode: UInt32, modifiers: UInt32) {
        self.keyCode = keyCode
        self.modifiers = modifiers
    }
}

public enum GlobalShortcut {
    /// Carbon modifier bits (cmdKey, shiftKey, optionKey, controlKey).
    public static let cmd: UInt32 = 1 << 8
    public static let shift: UInt32 = 1 << 9
    public static let option: UInt32 = 1 << 11
    public static let control: UInt32 = 1 << 12

    /// The binding for an accelerator, or nil when it's invalid or its key has no virtual key code here (F21-F24).
    public static func binding(for accelerator: String) -> HotKeyBinding? {
        guard case .success(let valid) = Capture.validateGlobalShortcut(accelerator) else { return nil }
        guard let raw = shNavGlobalShortcutBinding(validatedAccelerator: valid) else { return nil }
        return HotKeyBinding(keyCode: raw.keyCode, modifiers: raw.modifiers)
    }

    /// An accelerator string from a key press, for the recorder. nil when the key isn't one a shortcut can use.
    public static func accelerator(keyCode: UInt32, command: Bool, shift s: Bool, option o: Bool, control c: Bool) -> String? {
        shNavGlobalShortcutAccelerator(keyCode: keyCode, command: command, shift: s, option: o, control: c)
    }
}
