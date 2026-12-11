use std::mem::size_of;

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_64KEY};
use windows::UI::Color;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows_ext::UI::Xaml::ElementTheme;

use crate::color::Rgb;
use crate::Result;

#[derive(Copy, Clone)]
pub struct ColorSet {
    pub tint: Color,
    pub fallback: Color,
    pub opacity: f64,
    pub theme: ElementTheme
}

impl ColorSet {
    pub fn dark() -> Self {
        Self {
            tint: Color { R: 0, G: 0, B: 0, A: 255 },
            fallback: Color { R: 0, G: 0, B: 0, A: 255 },
            opacity: 0.6,
            theme: ElementTheme::Dark
        }
    }

    pub fn light() -> Self {
        Self {
            tint: Color {
                R: 255,
                G: 255,
                B: 255,
                A: 255
            },
            fallback: Color {
                R: 255,
                G: 255,
                B: 255,
                A: 255
            },
            opacity: 0.7,
            theme: ElementTheme::Light
        }
    }

    /// A background the user picked replaces the system one. The text color
    /// follows its brightness.
    pub fn with_background(self, color: Option<Rgb>) -> Self {
        let Some(color) = color else { return self };
        let tint = Color { R: color.r, G: color.g, B: color.b, A: 255 };
        Self {
            tint,
            fallback: tint,
            opacity: 0.85,
            theme: if color.is_light() { ElementTheme::Light } else { ElementTheme::Dark }
        }
    }

    pub fn accent(color: Color) -> Self {
        Self {
            tint: color,
            fallback: color,
            opacity: 0.7,
            theme: ElementTheme::Dark
        }
    }

    pub fn system(system_settings: &SystemSettings, ui_settings: &UISettings) -> Self {
        system_settings
            .is_accent_enabled()
            .map_err(|err| log::warn!("Could not detect accent state: {err}"))
            .ok()
            .and_then(|enabled| {
                enabled
                    .then_some(UIColorType::AccentDark1)
                    .and_then(|c| {
                        ui_settings
                            .GetColorValue(c)
                            .map_err(|err| log::warn!("Failed to query accent color: {err}"))
                            .ok()
                    })
                    .map(Self::accent)
            })
            .or_else(|| {
                system_settings
                    .is_system_theme_light()
                    .map_err(|err| log::warn!("Could not detect system theme state: {err}"))
                    .ok()
                    .and_then(|enabled| enabled.then_some(Self::light()))
            })
            .unwrap_or(Self::dark())
    }
}

pub struct SystemSettings {
    key: HKEY
}

impl SystemSettings {
    pub fn new() -> crate::Result<Self> {
        let mut key = HKEY::default();
        unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!(r#"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"#),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &mut key
            )
        }?;

        Ok(Self { key })
    }

    unsafe fn query_value(&self, name: PCWSTR) -> Result<bool> {
        let mut data: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        unsafe {
            RegQueryValueExW(
                self.key,
                name,
                None,
                None,
                Some(&mut data as *mut u32 as _),
                Some(&mut size)
            )?;
        }
        Ok(data > 0)
    }

    pub fn is_accent_enabled(&self) -> Result<bool> {
        unsafe { self.query_value(w!("ColorPrevalence")) }
    }

    pub fn is_system_theme_light(&self) -> Result<bool> {
        unsafe { self.query_value(w!("SystemUsesLightTheme")) }
    }
}

impl Drop for SystemSettings {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.key).unwrap_or_else(|err| log::warn!("Failed to close registry key: {err}"));
        }
    }
}
