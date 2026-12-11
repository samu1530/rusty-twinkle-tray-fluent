//! A user chosen color. No platform code, so it can be tested anywhere.

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Accepts `#RRGGBB` or `RRGGBB`
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let hex = text.strip_prefix('#').unwrap_or(text);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        Some(Self::new((value >> 16) as u8, (value >> 8) as u8, value as u8))
    }

    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Whether dark text reads better than light text on this color
    pub fn is_light(self) -> bool {
        let luma = 299 * self.r as u32 + 587 * self.g as u32 + 114 * self.b as u32;
        luma > 150_000
    }
}

/// Swatches offered for sliders and highlights
pub const ACCENT_PRESETS: [(&str, Rgb); 8] = [
    ("Blue", Rgb::new(0x00, 0x78, 0xD4)),
    ("Light blue", Rgb::new(0x8A, 0xC6, 0xF2)),
    ("Lavender", Rgb::new(0xBC, 0xA6, 0xEE)),
    ("Pink", Rgb::new(0xEE, 0x8F, 0xC4)),
    ("Red", Rgb::new(0xF0, 0x6A, 0x6A)),
    ("Orange", Rgb::new(0xF7, 0x93, 0x3C)),
    ("Yellow", Rgb::new(0xF2, 0xC6, 0x45)),
    ("Green", Rgb::new(0x6C, 0xCB, 0x5F))
];

/// Swatches offered for the flyout background
pub const BACKGROUND_PRESETS: [(&str, Rgb); 8] = [
    ("Black", Rgb::new(0x00, 0x00, 0x00)),
    ("Charcoal", Rgb::new(0x20, 0x20, 0x20)),
    ("Navy", Rgb::new(0x10, 0x1D, 0x38)),
    ("Plum", Rgb::new(0x24, 0x19, 0x38)),
    ("Forest", Rgb::new(0x10, 0x2A, 0x22)),
    ("Wine", Rgb::new(0x38, 0x14, 0x20)),
    ("White", Rgb::new(0xF3, 0xF3, 0xF3)),
    ("Pale blue", Rgb::new(0xE3, 0xEE, 0xFA))
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex() {
        assert_eq!(Rgb::parse("#B4A0D8"), Some(Rgb::new(180, 160, 216)));
        assert_eq!(Rgb::parse(" 0078d4 "), Some(Rgb::new(0, 120, 212)));
        for bad in ["", "#12345", "#1234567", "#GG0000", "+12345", "##123456"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn round_trips() {
        let color = Rgb::new(1, 171, 255);
        assert_eq!(Rgb::parse(&color.hex()), Some(color));
    }

    #[test]
    fn picks_readable_text() {
        assert!(Rgb::new(255, 255, 255).is_light());
        assert!(Rgb::new(180, 220, 180).is_light());
        assert!(!Rgb::new(32, 32, 32).is_light());
        assert!(!Rgb::new(0, 62, 146).is_light());
    }
}
