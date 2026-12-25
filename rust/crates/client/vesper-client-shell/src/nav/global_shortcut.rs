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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_and_accelerator_round_trip() {
        let b = sh_nav_global_shortcut_binding("Alt+Shift+Space".into()).unwrap();
        assert_eq!(b.key_code, 49);
        assert_eq!(b.modifiers, OPTION | SHIFT);
        assert_eq!(sh_nav_global_shortcut_binding("Command+F21".into()), None);
    }
}
