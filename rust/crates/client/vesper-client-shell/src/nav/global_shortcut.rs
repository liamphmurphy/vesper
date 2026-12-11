//! Virtual key code & Carbon modifier mapping for global shortcuts (`GlobalShortcut.swift`).

/// Carbon virtual key code + modifier mask for `RegisterEventHotKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShNavHotKeyBinding {
    pub key_code: u32,
    pub modifiers: u32,
}

const CMD: u32 = 1 << 8;
const SHIFT: u32 = 1 << 9;
const OPTION: u32 = 1 << 11;
const CONTROL: u32 = 1 << 12;

fn key_code_for_name(name: &str) -> Option<u32> {
    let code = match name {
        "A" => 0,
        "S" => 1,
        "D" => 2,
        "F" => 3,
        "H" => 4,
        "G" => 5,
        "Z" => 6,
        "X" => 7,
        "C" => 8,
        "V" => 9,
        "B" => 11,
        "Q" => 12,
        "W" => 13,
        "E" => 14,
        "R" => 15,
        "Y" => 16,
        "T" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" | "Plus" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "O" => 31,
        "U" => 32,
        "[" => 33,
        "I" => 34,
        "P" => 35,
        "Return" => 36,
        "L" => 37,
        "J" => 38,
        "'" => 39,
        "K" => 40,
        ";" => 41,
        "," => 43,
        "/" => 44,
        "N" => 45,
        "M" => 46,
        "." => 47,
        "Tab" => 48,
        "Space" => 49,
        "`" => 50,
        "Backspace" => 51,
        "Escape" | "Esc" => 53,
        "Enter" => 76,
        "Insert" => 114,
        "Home" => 115,
        "PageUp" => 116,
        "Delete" => 117,
        "End" => 119,
        "PageDown" => 121,
        "Left" => 123,
        "Right" => 124,
        "Down" => 125,
        "Up" => 126,
        "F1" => 122,
        "F2" => 120,
        "F3" => 99,
        "F4" => 118,
        "F5" => 96,
        "F6" => 97,
        "F7" => 98,
        "F8" => 100,
        "F9" => 101,
        "F10" => 109,
        "F11" => 103,
        "F12" => 111,
        "F13" => 105,
        "F14" => 107,
        "F15" => 113,
        "F16" => 106,
        "F17" => 64,
        "F18" => 79,
        "F19" => 80,
        "F20" => 90,
        _ => return None,
    };
    Some(code)
}

fn key_name_for_code(code: u32) -> Option<&'static str> {
    let name = match code {
        0 => "A",
        1 => "S",
        2 => "D",
        3 => "F",
        4 => "H",
        5 => "G",
        6 => "Z",
        7 => "X",
        8 => "C",
        9 => "V",
        11 => "B",
        12 => "Q",
        13 => "W",
        14 => "E",
        15 => "R",
        16 => "Y",
        17 => "T",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "=",
        25 => "9",
        26 => "7",
        27 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "O",
        32 => "U",
        33 => "[",
        34 => "I",
        35 => "P",
        36 => "Return",
        37 => "L",
        38 => "J",
        39 => "'",
        40 => "K",
        41 => ";",
        43 => ",",
        44 => "/",
        45 => "N",
        46 => "M",
        47 => ".",
        48 => "Tab",
        49 => "Space",
        50 => "`",
        51 => "Backspace",
        53 => "Escape",
        64 => "F17",
        76 => "Enter",
        79 => "F18",
        80 => "F19",
        90 => "F20",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        99 => "F3",
        100 => "F8",
        101 => "F9",
        103 => "F11",
        105 => "F13",
        106 => "F16",
        107 => "F14",
        109 => "F10",
        111 => "F12",
        113 => "F15",
        114 => "Insert",
        115 => "Home",
        116 => "PageUp",
        117 => "Delete",
        118 => "F4",
        119 => "End",
        120 => "F2",
        121 => "PageDown",
        122 => "F1",
        123 => "Left",
        124 => "Right",
        125 => "Down",
        126 => "Up",
        _ => return None,
    };
    Some(name)
}

fn canonical_modifier(m: &str) -> &str {
    match m {
        "Cmd" | "CommandOrControl" | "CmdOrCtrl" | "Super" | "Meta" => "Command",
        "Ctrl" => "Control",
        "Option" | "AltGr" => "Alt",
        _ => m,
    }
}

/// Converts an already-validated accelerator string into its Carbon key code and modifier mask.
#[uniffi::export]
pub fn sh_nav_global_shortcut_binding(validated_accelerator: String) -> Option<ShNavHotKeyBinding> {
    let mut parts: Vec<&str> = validated_accelerator.split('+').collect();
    let key = parts.pop()?;
    let lookup_key = if key.chars().count() == 1 {
        key.to_uppercase()
    } else {
        key.to_string()
    };
    let code = key_code_for_name(&lookup_key)?;
    let mut mods = 0u32;
    for m in parts {
        match canonical_modifier(m) {
            "Command" => mods |= CMD,
            "Shift" => mods |= SHIFT,
            "Alt" => mods |= OPTION,
            "Control" => mods |= CONTROL,
            _ => return None,
        }
    }
    Some(ShNavHotKeyBinding {
        key_code: code,
        modifiers: mods,
    })
}

/// Builds an accelerator string from a key code and modifier flags for the recorder.
#[uniffi::export]
pub fn sh_nav_global_shortcut_accelerator(
    key_code: u32,
    command: bool,
    shift: bool,
    option: bool,
    control: bool,
) -> Option<String> {
    let name = key_name_for_code(key_code)?;
    let mut parts = Vec::with_capacity(5);
    if control {
        parts.push("Control");
    }
    if option {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if command {
        parts.push("Command");
    }
    parts.push(name);
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_and_accelerator_round_trip() {
        let b = sh_nav_global_shortcut_binding("Alt+Shift+Space".into()).unwrap();
        assert_eq!(b.key_code, 49);
        assert_eq!(b.modifiers, OPTION | SHIFT);
        assert_eq!(
            sh_nav_global_shortcut_accelerator(49, false, true, true, false),
            Some("Alt+Shift+Space".into())
        );
        assert_eq!(
            sh_nav_global_shortcut_accelerator(76, true, false, false, false),
            Some("Command+Enter".into())
        );
        assert_eq!(sh_nav_global_shortcut_binding("Command+F21".into()), None);
    }
}
