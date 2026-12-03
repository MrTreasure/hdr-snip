use std::{env, fmt, fs, io, path::PathBuf};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    modifiers: HOT_KEY_MODIFIERS,
    key: u32,
}

const NAMED_KEYS: &[(&str, u32)] = &[
    ("Space", 0x20),
    ("PrintScreen", 0x2c),
    ("Insert", 0x2d),
    ("Delete", 0x2e),
    ("Home", 0x24),
    ("End", 0x23),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("Left", 0x25),
    ("Up", 0x26),
    ("Right", 0x27),
    ("Down", 0x28),
];

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            modifiers: MOD_ALT,
            key: b'S' as u32,
        }
    }
}

impl Hotkey {
    pub fn from_keys(modifiers: HOT_KEY_MODIFIERS, key: u32) -> Option<Self> {
        let supported = (u32::from(b'A')..=u32::from(b'Z')).contains(&key)
            || (u32::from(b'0')..=u32::from(b'9')).contains(&key)
            || ((0x70..=0x87).contains(&key) && key != 0x7b)
            || NAMED_KEYS.iter().any(|&(_, code)| code == key);
        (modifiers.0 != 0 && supported).then_some(Self { modifiers, key })
    }

    pub fn parse(text: &str) -> Result<Self, &'static str> {
        const BAD_FORMAT: &str = "请输入至少一个修饰键和一个主键，例如 Alt+S 或 Ctrl+Shift+F9。";
        let mut parts = text.split('+').map(str::trim).peekable();
        let mut modifiers = HOT_KEY_MODIFIERS(0);
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let upper = part.to_ascii_uppercase();
                let bytes = upper.as_bytes();
                let key = match bytes {
                    [key] if key.is_ascii_alphanumeric() => Some(*key as u32),
                    [b'F', digit @ ..] if !digit.is_empty() => upper[1..]
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (1..=24).contains(n) && *n != 12)
                        .map(|n| 0x6f + n),
                    _ => NAMED_KEYS
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(part))
                        .map(|(_, code)| *code),
                };
                return key
                    .and_then(|key| Self::from_keys(modifiers, key))
                    .ok_or(BAD_FORMAT);
            }
            let modifier = match part.to_ascii_lowercase().as_str() {
                "alt" => MOD_ALT,
                "ctrl" | "control" => MOD_CONTROL,
                "shift" => MOD_SHIFT,
                "win" | "windows" => MOD_WIN,
                _ => return Err(BAD_FORMAT),
            };
            if modifiers.0 & modifier.0 != 0 {
                return Err("同一个修饰键只能填写一次。");
            }
            modifiers |= modifier;
        }
        Err(BAD_FORMAT)
    }

    fn register(self, hwnd: HWND, id: i32) -> Result<(), String> {
        unsafe { RegisterHotKey(hwnd, id, self.modifiers | MOD_NOREPEAT, self.key) }.map_err(|_| {
            format!("无法使用 {self}。它可能已被其他程序占用，或是 Windows 保留的组合键。")
        })
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (mask, label) in [
            (MOD_CONTROL, "Ctrl"),
            (MOD_ALT, "Alt"),
            (MOD_SHIFT, "Shift"),
            (MOD_WIN, "Win"),
        ] {
            if self.modifiers.0 & mask.0 != 0 {
                write!(f, "{label}+")?;
            }
        }
        if (0x70..=0x87).contains(&self.key) {
            write!(f, "F{}", self.key - 0x6f)
        } else if let Some((name, _)) = NAMED_KEYS.iter().find(|(_, key)| *key == self.key) {
            f.write_str(name)
        } else {
            write!(f, "{}", self.key as u8 as char)
        }
    }
}

fn config_path() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|root| root.join("HDR Snip").join("hotkey.txt"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到 LOCALAPPDATA"))
}

fn save(key: Hotkey) -> io::Result<()> {
    let path = config_path()?;
    fs::create_dir_all(path.parent().expect("hotkey config directory"))?;
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, format!("{key}\n"))?;
    fs::rename(&temporary, &path)
}

pub struct HotkeyState {
    pub key: Hotkey,
    pub paused: bool,
    pub active_id: Option<i32>,
}

impl HotkeyState {
    pub fn load() -> Self {
        let key = config_path()
            .ok()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|text| Hotkey::parse(text.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default();
        Self {
            key,
            paused: false,
            active_id: None,
        }
    }

    pub fn resume(&mut self, hwnd: HWND) -> Result<(), String> {
        if self.active_id.is_none() {
            self.key.register(hwnd, 1)?;
            self.active_id = Some(1);
        }
        self.paused = false;
        Ok(())
    }

    pub fn unregister(&mut self, hwnd: HWND) {
        if let Some(id) = self.active_id.take() {
            unsafe {
                let _ = UnregisterHotKey(hwnd, id);
            }
        }
    }

    pub fn change(&mut self, hwnd: HWND, key: Hotkey) -> Result<(), String> {
        if self.key == key && self.active_id.is_some() {
            return Ok(());
        }
        let id = if self.active_id == Some(1) { 2 } else { 1 };
        key.register(hwnd, id)?;
        if let Err(error) = save(key) {
            unsafe {
                let _ = UnregisterHotKey(hwnd, id);
            }
            return Err(format!("无法保存截图快捷键：{error}"));
        }
        self.unregister(hwnd);
        self.key = key;
        if self.paused {
            unsafe {
                let _ = UnregisterHotKey(hwnd, id);
            }
        } else {
            self.active_id = Some(id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_normalizes_custom_windows_hotkeys() {
        assert_eq!(Hotkey::parse(" alt + s ").unwrap(), Hotkey::default());
        for (typed, expected) in [
            ("shift+Control+f9", "Ctrl+Shift+F9"),
            ("Windows+Alt+PageDown", "Alt+Win+PageDown"),
            ("ctrl+1", "Ctrl+1"),
            ("alt+printscreen", "Alt+PrintScreen"),
        ] {
            let parsed = Hotkey::parse(typed).unwrap();
            assert_eq!(parsed.to_string(), expected);
            assert_eq!(Hotkey::parse(expected).unwrap(), parsed);
        }
    }

    #[test]
    fn rejects_incomplete_duplicate_and_reserved_keys() {
        for input in [
            "",
            "S",
            "Alt+",
            "Alt+Alt+S",
            "Alt+Ctrl",
            "Ctrl+F12",
            "Ctrl+F25",
            "Ctrl+中",
        ] {
            assert!(Hotkey::parse(input).is_err(), "{input}");
        }
    }
}
