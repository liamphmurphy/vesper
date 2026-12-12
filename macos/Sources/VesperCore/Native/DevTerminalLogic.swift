import Foundation
import VesperClient

/// Terminal rules shared by Desktop VM terminals.
public enum DevTerminalLogic {
    /// The terminal socket's state.
    public typealias Connection = EnTlTermConnection

    // MARK: Socket

    /// The `Origin` the socket must send: the runner only lets Vesper's own pages attach (it compares
    /// against WEB_URL/PUBLIC_URL as `scheme://host[:port]`), and the Mac app talks to that origin.
    public static func origin(of base: URL) -> String? {
        enTlTermOrigin(
            scheme: base.scheme,
            host: base.host(percentEncoded: false),
            port: base.port.map(Int64.init)
        )
    }

    /// The control message that resizes the PTY (`rust/crates/vesper-runner/src/engine/terminal_shared.rs`). Sent as a text
    /// frame; keystrokes go as binary frames so any byte reaches the shell.
    public static func resizeMessage(cols: Int, rows: Int) -> String {
        enTlTermResizeMessage(cols: Int64(cols), rows: Int64(rows))
    }

    // MARK: Keys

    public static let fullscreenHint = "⌘⇧↵"

    /// ⌘⇧↵ (or ⌃⇧↵) toggles full screen; the terminal never sees it. `key` is the event's characters
    /// ignoring modifiers ("\r" for Return, "\u{3}" for keypad Enter).
    public static func isFullscreenShortcut(key: String, command: Bool, control: Bool, option: Bool, shift: Bool) -> Bool {
        enTlTermIsFullscreenShortcut(key: key, command: command, control: control, option: option, shift: shift)
    }

    // MARK: Clipboard

    /// Largest OSC 52 payload the terminal copies, in base64 characters (web OSC52_MAX_PAYLOAD).
    public static let osc52MaxPayload = 1 << 20

    /// The text of an OSC 52 clipboard write (tmux and Neovim copy through it), already base64-decoded by
    /// the emulator. Nil for an empty or oversized payload or one that isn't UTF-8. Reads ("?") are never
    /// answered, so the container can't read the host clipboard.
    public static func osc52Text(_ content: Data) -> String? {
        guard !content.isEmpty, content.count <= osc52MaxPayload / 4 * 3 else { return nil }
        return enTlTermOsc52Text(content: content)
    }

    // MARK: Secure Keyboard Entry

    /// Whether secure event input should be on: the person turned it on and a terminal has the
    /// keyboard in the key window (Terminal.app's Secure Keyboard Entry).
    public static func wantsSecureInput(enabled: Bool, terminalFocused: Bool, windowIsKey: Bool) -> Bool {
        enTlTermWantsSecureInput(enabled: enabled, terminalFocused: terminalFocused, windowIsKey: windowIsKey)
    }
}

/// Keeps `EnableSecureEventInput`/`DisableSecureEventInput` balanced: the system counts calls, so each
/// terminal enables at most once and disables only what it enabled.
public struct SecureInputBalance: Sendable, Equatable {
    public enum Change: Sendable, Equatable { case enable, disable }
    public private(set) var isOn = false

    public init() {}

    /// The call to make so secure input matches `wanted`, or nil when it already does.
    public mutating func update(wanted: Bool) -> Change? {
        guard wanted != isOn else { return nil }
        isOn = wanted
        return wanted ? .enable : .disable
    }
}

/// The web terminal's Gruvbox palette and font (xterm.js `GRUVBOX_THEME`, 13 pt ui-monospace).
public enum DevTerminalTheme {
    public static let fontSize = 13.0
    public static let background = "#282828"
    public static let foreground = "#ebdbb2"
    public static let cursor = "#ebdbb2"
    public static let selection = "#504945"
    /// The frame around the terminal (`bg-[#1d2021]`), the overlay's border and its muted text.
    public static let chrome = "#1d2021"
    public static let chromeBorder = "#3c3836"
    public static let mutedText = "#a89984"
    /// The overlay's status dot: connected, connecting, disconnected.
    public static let dotConnected = "#b8bb26"
    public static let dotConnecting = "#fabd2f"
    public static let dotDisconnected = "#fb4934"
    /// ANSI 0–15: black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    public static let ansi = [
        "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
        "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
    ]
}
