//! Keyboard shortcuts as data. No platform code, so it can be tested anywhere.

use std::fmt::{Debug, Display, Formatter};
use std::str::FromStr;

/// The values are those of the `MOD_*` flags of `RegisterHotKey`
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum Modifier {
    Alt = 0x1,
    Ctrl = 0x2,
    Shift = 0x4,
    Win = 0x8
}

impl Modifier {
    /// In the order they are written
    pub const ALL: [Modifier; 4] = [Modifier::Alt, Modifier::Ctrl, Modifier::Shift, Modifier::Win];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Alt => "Alt",
            Self::Ctrl => "Ctrl",
            Self::Shift => "Shift",
            Self::Win => "Win"
        }
    }
}

#[derive(Default, Copy, Clone, Eq, PartialEq)]
pub struct ModifierSet(u32);

impl ModifierSet {
    pub const fn bits(self) -> u32 {
        self.0
    }

    pub fn insert(&mut self, modifier: Modifier) {
        self.0 |= modifier as u32;
    }

    pub const fn contains(self, modifier: Modifier) -> bool {
        self.0 & modifier as u32 != 0
    }

    pub fn iter(self) -> impl Iterator<Item = Modifier> {
        Modifier::ALL.into_iter().filter(move |m| self.contains(*m))
    }
}

impl Debug for ModifierSet {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl FromIterator<Modifier> for ModifierSet {
    fn from_iter<T: IntoIterator<Item = Modifier>>(iter: T) -> Self {
        let mut set = Self::default();
        for modifier in iter {
            set.insert(modifier);
        }
        set
    }
}

/// A Windows virtual key code
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct VirtualKey(pub u32);

impl VirtualKey {
    pub const TAB: VirtualKey = VirtualKey(0x09);
    pub const ESCAPE: VirtualKey = VirtualKey(0x1B);
    pub const F1: VirtualKey = VirtualKey(0x70);
    pub const F2: VirtualKey = VirtualKey(0x71);

    pub fn is_modifier(self) -> bool {
        // Shift, Ctrl and Alt (either side or a specific one) and the Windows keys
        matches!(self.0, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C)
    }

    /// Whether the key is used for typing or moving around in text
    fn is_typing_key(self) -> bool {
        matches!(self.0,
            0x08 | 0x09 | 0x0D | 0x20 // Backspace, Tab, Enter, Space
            | 0x21..=0x28 | 0x2D | 0x2E // Paging, arrows, Insert, Delete
            | 0x30..=0x5A // Digits and letters
            | 0x60..=0x6F // Number pad
            | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2) // Punctuation
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct KeyCombination {
    pub modifiers: ModifierSet,
    pub key: VirtualKey
}

impl<const N: usize> From<([Modifier; N], VirtualKey)> for KeyCombination {
    fn from((modifiers, key): ([Modifier; N], VirtualKey)) -> Self {
        Self {
            modifiers: modifiers.into_iter().collect(),
            key
        }
    }
}

impl KeyCombination {
    /// A global shortcut takes the keys away from every program, so keys that
    /// are needed for typing require Ctrl, Alt or Win.
    pub fn is_usable_as_shortcut(self) -> bool {
        !self.key.is_modifier()
            && (!self.key.is_typing_key()
                || [Modifier::Alt, Modifier::Ctrl, Modifier::Win]
                    .into_iter()
                    .any(|m| self.modifiers.contains(m)))
    }
}

/// The form stored in the settings file, e.g. `Alt + 0x70`
impl Display for KeyCombination {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        for modifier in self.modifiers.iter() {
            write!(f, "{} + ", modifier.name())?;
        }
        write!(f, "0x{:X}", self.key.0)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum ParseKeyCombinationError {
    UnknownModifier,
    MalformedKeyCode
}

impl Display for ParseKeyCombinationError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownModifier => f.write_str("Unknown modifier"),
            Self::MalformedKeyCode => f.write_str("Malformed key code")
        }
    }
}

impl std::error::Error for ParseKeyCombinationError {}

impl FromStr for KeyCombination {
    type Err = ParseKeyCombinationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut tokens = s.rsplit('+').map(str::trim);
        let key = tokens
            .next()
            .and_then(|code| u32::from_str_radix(code.trim_start_matches("0x"), 16).ok())
            .ok_or(ParseKeyCombinationError::MalformedKeyCode)?;
        let modifiers = tokens
            .map(|name| {
                Modifier::ALL
                    .into_iter()
                    .find(|m| m.name().eq_ignore_ascii_case(name))
                    .ok_or(ParseKeyCombinationError::UnknownModifier)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { modifiers, key: VirtualKey(key) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_modifier_combination_survives_saving() {
        for bits in 0..16u32 {
            let combo = KeyCombination {
                modifiers: Modifier::ALL.into_iter().filter(|m| bits & *m as u32 != 0).collect(),
                key: VirtualKey(0x70)
            };
            assert_eq!(combo.to_string().parse::<KeyCombination>(), Ok(combo), "{combo}");
        }
    }

    #[test]
    fn windows_key_shortcut_loads() {
        let combo: KeyCombination = "Win + 0x26".parse().unwrap();
        assert!(combo.modifiers.contains(Modifier::Win));
        assert_eq!(combo.key, VirtualKey(0x26));
    }

    #[test]
    fn broken_text_is_rejected() {
        assert_eq!("".parse::<KeyCombination>(), Err(ParseKeyCombinationError::MalformedKeyCode));
        assert_eq!("Alt + zz".parse::<KeyCombination>(), Err(ParseKeyCombinationError::MalformedKeyCode));
        assert_eq!("Hyper + 0x70".parse::<KeyCombination>(), Err(ParseKeyCombinationError::UnknownModifier));
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        let usable = |text: &str| text.parse::<KeyCombination>().unwrap().is_usable_as_shortcut();
        assert!(!usable("0x41")); // A
        assert!(!usable("Shift + 0x41"));
        assert!(!usable("0x26")); // Up arrow
        assert!(usable("Ctrl + 0x41"));
        assert!(usable("Win + 0x26"));
        assert!(usable("0x70")); // F1
        assert!(usable("0xAF")); // Volume up
    }
}
