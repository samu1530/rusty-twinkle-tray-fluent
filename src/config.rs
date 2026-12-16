//! The settings and their file format. No platform code, so it can be tested
//! anywhere; `storage` decides where the file lives.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::str::FromStr;

use log::{debug, warn};

use crate::color::Rgb;
use crate::keys::{KeyCombination, Modifier, VirtualKey};
use crate::monitors::MonitorPath;
use crate::schedule::{self, ScheduleEntry};

/// What the "Turn off displays" button does (same choices as Twinkle Tray).
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum SleepAction {
    /// Ask Windows to power down all screens; mouse or keyboard wakes them.
    Software,
    /// Send the DDC/CI power command to every monitor.
    Hardware,
    Both
}

impl SleepAction {
    pub const ALL: [SleepAction; 3] = [SleepAction::Software, SleepAction::Hardware, SleepAction::Both];

    pub fn uses_hardware(self) -> bool {
        matches!(self, SleepAction::Hardware | SleepAction::Both)
    }

    pub fn uses_software(self) -> bool {
        matches!(self, SleepAction::Software | SleepAction::Both)
    }

    fn name(self) -> &'static str {
        match self {
            SleepAction::Software => "Software",
            SleepAction::Hardware => "Hardware",
            SleepAction::Both => "Both"
        }
    }
}

impl FromStr for SleepAction {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|a| a.name() == name).ok_or(())
    }
}

/// VCP 0xD6 values offered for powering a monitor off: standby, off, or both.
pub const POWER_OFF_VALUES: [u32; 3] = [4, 5, 6];

#[derive(Debug)]
pub struct Config {
    /// There are changes that are not in the file yet
    pub dirty: bool,
    pub restore_from_config: bool,
    pub use_prioritized_autostart: bool,
    pub icon_scroll_enabled: bool,
    pub icon_scroll_step_size: f32,
    pub hotkeys_enabled: bool,
    pub hotkey_step_size: f32,
    pub brightness_increase_hotkey: KeyCombination,
    pub brightness_decrease_hotkey: KeyCombination,
    pub sleep_button_enabled: bool,
    pub sleep_action: SleepAction,
    pub ddc_power_off_value: u32,
    /// One slider moves all monitors
    pub linked_levels: bool,
    /// `None` follows the Windows accent color
    pub slider_color: Option<Rgb>,
    /// `None` follows the Windows theme
    pub background_color: Option<Rgb>,
    pub schedule: Vec<ScheduleEntry<MonitorPath>>,
    pub schedule_individual: bool,
    pub schedule_at_startup: bool,
    pub monitors: BTreeMap<MonitorPath, MonitorSettings>
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dirty: true,
            restore_from_config: true,
            use_prioritized_autostart: false,
            icon_scroll_enabled: false,
            icon_scroll_step_size: 5.0,
            hotkeys_enabled: false,
            hotkey_step_size: 10.0,
            brightness_increase_hotkey: KeyCombination::from(([Modifier::Alt], VirtualKey::F1)),
            brightness_decrease_hotkey: KeyCombination::from(([Modifier::Alt], VirtualKey::F2)),
            sleep_button_enabled: true,
            sleep_action: SleepAction::Software,
            ddc_power_off_value: 5,
            linked_levels: false,
            slider_color: None,
            background_color: None,
            schedule: Vec::new(),
            schedule_individual: false,
            schedule_at_startup: true,
            monitors: Default::default()
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct MonitorSettings {
    pub saved_brightness: Option<u32>,
    pub custom_name: Option<String>,
    pub position: Option<i32>,
    pub saved_contrast: Option<u32>,
    pub show_contrast: bool,
    pub show_volume: bool,
    pub show_power_button: bool,
    /// When the monitor was last found at this connector, in seconds since 1970
    pub last_seen: Option<u64>,
    /// What the monitor was at when the levels were linked. Unlinking goes back to it.
    pub unlinked_brightness: Option<u32>
}

impl MonitorSettings {
    fn is_default(&self) -> bool {
        self.saved_brightness.is_none()
            && self.custom_name.is_none()
            && self.position.is_none()
            && self.saved_contrast.is_none()
            && self.unlinked_brightness.is_none()
            && !self.show_contrast
            && !self.show_volume
            && !self.show_power_button
    }
}

/// Returns whether `value` could be read
fn set<T: FromStr>(target: &mut T, value: &str) -> bool {
    value.parse().map(|v| *target = v).is_ok()
}

fn set_some<T: FromStr>(target: &mut Option<T>, value: &str) -> bool {
    value.parse().map(|v| *target = Some(v)).is_ok()
}

fn set_step(target: &mut f32, value: &str) -> bool {
    // A negative step reverses the direction
    let step = value.parse::<f32>().ok().filter(|s| (0.5..=100.0).contains(&s.abs()));
    step.map(|s| *target = s).is_some()
}

/// The part of a monitor path that names the model. The rest depends on the
/// connector and can change with the graphics driver.
fn model(path: &MonitorPath) -> Option<&str> {
    path.as_str()
        .strip_prefix(r"\\?\DISPLAY#")?
        .split('#')
        .next()
        .filter(|model| !model.is_empty())
}

fn set_level(target: &mut Option<u32>, value: &str) -> bool {
    value.parse::<u32>().map(|v| *target = Some(v.min(100))).is_ok()
}

impl Config {
    pub fn monitor(&mut self, path: &MonitorPath) -> &mut MonitorSettings {
        self.monitors.entry(path.clone()).or_default()
    }

    /// Links or unlinks the monitors. `levels` are the connected ones in the order
    /// of the flyout, with what they are at. Returns the levels they have to move to:
    /// all to that of the first one, or each back to where it was before linking.
    pub fn toggle_linked(&mut self, levels: &[(MonitorPath, Option<u32>)]) -> Vec<(MonitorPath, u32)> {
        self.linked_levels = !self.linked_levels;
        self.dirty = true;
        let before_linking: Vec<_> = levels
            .iter()
            .filter_map(|(path, _)| Some((path.clone(), self.monitors.get(path)?.unlinked_brightness?)))
            .collect();
        self.forget_unlinked_levels();
        if !self.linked_levels {
            return before_linking;
        }

        let Some(target) = levels.iter().find_map(|(_, level)| *level) else {
            return Vec::new();
        };
        for (path, level) in levels {
            self.monitor(path).unlinked_brightness = *level;
        }
        levels.iter().map(|(path, _)| (path.clone(), target)).collect()
    }

    /// Unlinking then leaves the monitors where they are
    pub fn forget_unlinked_levels(&mut self) {
        for settings in self.monitors.values_mut() {
            settings.unlinked_brightness = None;
        }
    }

    /// Gives a monitor at a new connector the settings it had at its last one.
    /// Returns whether there were any.
    pub fn inherit_settings(&mut self, path: &MonitorPath, connected: &[MonitorPath]) -> bool {
        if self.monitors.get(path).is_some_and(|s| !s.is_default()) {
            return false;
        }
        let Some(wanted) = model(path) else {
            return false;
        };
        // Two monitors of the same model can't be told apart
        if connected.iter().filter(|p| model(p) == Some(wanted)).count() > 1 {
            return false;
        }
        let latest = self
            .monitors
            .iter()
            .filter(|(p, s)| model(p) == Some(wanted) && !s.is_default() && !connected.contains(p))
            .max_by_key(|(_, s)| (s.last_seen, s.custom_name.is_some()))
            .map(|(p, s)| (p.clone(), s.clone()));
        let Some((old_path, mut settings)) = latest else {
            return false;
        };
        if settings.last_seen.is_none() {
            // Written by an older version, so the levels may be from long ago
            settings.saved_brightness = None;
            settings.saved_contrast = None;
        }
        for entry in &mut self.schedule {
            if let Some(level) = entry.monitors.get(&old_path).copied() {
                entry.monitors.entry(path.clone()).or_insert(level);
            }
        }
        self.monitors.insert(path.clone(), settings);
        true
    }

    /// Applies the settings in `reader`. Lines that make no sense are skipped,
    /// the app has to start even if the file was damaged or edited by hand.
    /// Returns how many there were.
    pub fn load_from(&mut self, reader: impl BufRead) -> std::io::Result<usize> {
        let mut section = String::new();
        let mut problems = 0;

        for (number, line) in reader.split(b'\n').enumerate() {
            let line = line?;
            let line = String::from_utf8_lossy(&line);
            if line.contains(char::REPLACEMENT_CHARACTER) {
                problems += 1;
            }
            // Some editors put a byte order mark in front of the first line
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }

            if let Some(header) = line.strip_prefix('[') {
                section = header.strip_suffix(']').unwrap_or_default().to_string();
                if let Some(minutes) = schedule::parse_section_name(&section) {
                    self.schedule.push(ScheduleEntry::new(minutes, 50));
                }
                if !section.is_empty() {
                    continue;
                }
            }

            let understood = line
                .split_once('=')
                .is_some_and(|(key, value)| self.apply(&section, key.trim(), value.trim()));
            if !understood {
                warn!("Ignoring line {} of the settings file: \"{line}\"", number + 1);
                problems += 1;
            }
        }

        Ok(problems)
    }

    /// Returns `false` if the line can't be used
    fn apply(&mut self, section: &str, key: &str, value: &str) -> bool {
        match section {
            "" => false,
            "General" => match key {
                "RestoreFromConfig" => set(&mut self.restore_from_config, value),
                "UsePrioritizedAutostart" => set(&mut self.use_prioritized_autostart, value),
                "IconScrollEnabled" => set(&mut self.icon_scroll_enabled, value),
                "IconScrollStepSize" => set_step(&mut self.icon_scroll_step_size, value),
                "HotkeysEnabled" => set(&mut self.hotkeys_enabled, value),
                "HotkeyStepSize" => set_step(&mut self.hotkey_step_size, value),
                "BrightnessIncreaseHotkey" => set(&mut self.brightness_increase_hotkey, value),
                "BrightnessDecreaseHotkey" => set(&mut self.brightness_decrease_hotkey, value),
                "TurnOffDisplaysButton" => set(&mut self.sleep_button_enabled, value),
                "TurnOffDisplaysAction" => set(&mut self.sleep_action, value),
                "DdcPowerOffValue" => {
                    let power = value.parse().ok().filter(|v| POWER_OFF_VALUES.contains(v));
                    power.map(|v| self.ddc_power_off_value = v).is_some()
                }
                "LinkedLevels" => set(&mut self.linked_levels, value),
                "SliderColor" => {
                    self.slider_color = Rgb::parse(value);
                    self.slider_color.is_some()
                }
                "BackgroundColor" => {
                    self.background_color = Rgb::parse(value);
                    self.background_color.is_some()
                }
                "ScheduleIndividualDisplays" => set(&mut self.schedule_individual, value),
                "ScheduleCheckAtStartup" => set(&mut self.schedule_at_startup, value),
                _ => {
                    debug!("Ignoring unknown setting {key}={value}");
                    true
                }
            },
            name if schedule::parse_section_name(name).is_some() => {
                // The entry was added when its section header was read
                let (Some(entry), Ok(level)) = (self.schedule.last_mut(), value.parse::<u32>()) else {
                    return false;
                };
                match key {
                    "Brightness" => entry.brightness = level.min(100),
                    path => {
                        entry.monitors.insert(MonitorPath::from(path), level.min(100));
                    }
                }
                true
            }
            path if path.starts_with(r"\\?\DISPLAY") => {
                let settings = self.monitors.entry(MonitorPath::from(path)).or_default();
                match key {
                    "SavedBrightness" => set_level(&mut settings.saved_brightness, value),
                    "CustomName" => set_some(&mut settings.custom_name, value),
                    "Position" => set_some(&mut settings.position, value),
                    "SavedContrast" => set_level(&mut settings.saved_contrast, value),
                    "UnlinkedBrightness" => set_level(&mut settings.unlinked_brightness, value),
                    "LastSeen" => set_some(&mut settings.last_seen, value),
                    "ShowContrast" => set(&mut settings.show_contrast, value),
                    "ShowVolume" => set(&mut settings.show_volume, value),
                    "ShowPowerButton" => set(&mut settings.show_power_button, value),
                    _ => {
                        debug!("Ignoring unknown monitor setting {key}={value}");
                        true
                    }
                }
            }
            _ => {
                debug!("Ignoring {key}={value} in unknown section {section}");
                true
            }
        }
    }

    pub fn write_to(&self, file: &mut impl Write) -> std::io::Result<()> {
        write!(file, "[General]\r\n")?;
        write!(file, "RestoreFromConfig={}\r\n", self.restore_from_config)?;
        write!(file, "UsePrioritizedAutostart={}\r\n", self.use_prioritized_autostart)?;
        write!(file, "IconScrollEnabled={}\r\n", self.icon_scroll_enabled)?;
        write!(file, "IconScrollStepSize={}\r\n", self.icon_scroll_step_size)?;
        write!(file, "HotkeysEnabled={}\r\n", self.hotkeys_enabled)?;
        write!(file, "HotkeyStepSize={}\r\n", self.hotkey_step_size)?;
        write!(file, "BrightnessIncreaseHotkey={}\r\n", self.brightness_increase_hotkey)?;
        write!(file, "BrightnessDecreaseHotkey={}\r\n", self.brightness_decrease_hotkey)?;
        write!(file, "TurnOffDisplaysButton={}\r\n", self.sleep_button_enabled)?;
        write!(file, "TurnOffDisplaysAction={}\r\n", self.sleep_action.name())?;
        write!(file, "DdcPowerOffValue={}\r\n", self.ddc_power_off_value)?;
        write!(file, "LinkedLevels={}\r\n", self.linked_levels)?;
        if let Some(color) = self.slider_color {
            write!(file, "SliderColor={}\r\n", color.hex())?;
        }
        if let Some(color) = self.background_color {
            write!(file, "BackgroundColor={}\r\n", color.hex())?;
        }
        write!(file, "ScheduleIndividualDisplays={}\r\n", self.schedule_individual)?;
        write!(file, "ScheduleCheckAtStartup={}\r\n", self.schedule_at_startup)?;
        write!(file, "\r\n")?;

        for (path, settings) in &self.monitors {
            if settings.is_default() {
                continue;
            }
            write!(file, "[{}]\r\n", path.as_str())?;
            if let Some(brightness) = settings.saved_brightness {
                write!(file, "SavedBrightness={}\r\n", brightness)?;
            }
            if let Some(name) = &settings.custom_name {
                write!(file, "CustomName={}\r\n", name)?;
            }
            if let Some(order) = settings.position {
                write!(file, "Position={}\r\n", order)?;
            }
            if let Some(contrast) = settings.saved_contrast {
                write!(file, "SavedContrast={}\r\n", contrast)?;
            }
            if let Some(brightness) = settings.unlinked_brightness {
                write!(file, "UnlinkedBrightness={}\r\n", brightness)?;
            }
            if let Some(seconds) = settings.last_seen {
                write!(file, "LastSeen={}\r\n", seconds)?;
            }
            if settings.show_contrast {
                write!(file, "ShowContrast=true\r\n")?;
            }
            if settings.show_volume {
                write!(file, "ShowVolume=true\r\n")?;
            }
            if settings.show_power_button {
                write!(file, "ShowPowerButton=true\r\n")?;
            }
            write!(file, "\r\n")?;
        }

        for entry in &self.schedule {
            write!(file, "[{}]\r\n", schedule::section_name(entry.minutes))?;
            write!(file, "Brightness={}\r\n", entry.brightness)?;
            for (path, level) in &entry.monitors {
                write!(file, "{}={}\r\n", path.as_str(), level)?;
            }
            write!(file, "\r\n")?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: &str = r"\\?\DISPLAY#GSM5B7F#5&2ca2b2f5&0&UID4353#{e6f07b5f-b86f-11d2-b1af-0080c04f81c9}";

    fn load(text: &str) -> (Config, usize) {
        let mut config = Config::default();
        let problems = config.load_from(text.as_bytes()).unwrap();
        (config, problems)
    }

    fn saved(config: &Config) -> String {
        let mut file = Vec::new();
        config.write_to(&mut file).unwrap();
        String::from_utf8(file).unwrap()
    }

    #[test]
    fn everything_survives() {
        let mut config = Config::default();
        let path = MonitorPath::from(MONITOR);
        config.restore_from_config = false;
        config.icon_scroll_enabled = true;
        config.icon_scroll_step_size = 2.5;
        config.hotkeys_enabled = true;
        config.brightness_increase_hotkey = "Ctrl + Win + 0x26".parse().unwrap();
        config.sleep_action = SleepAction::Both;
        config.ddc_power_off_value = 6;
        config.linked_levels = true;
        config.slider_color = Some(Rgb::new(188, 166, 238));
        config.background_color = Some(Rgb::new(16, 29, 56));
        config.schedule_individual = true;
        config.schedule_at_startup = false;
        let mut evening = ScheduleEntry::new(19 * 60 + 5, 30);
        evening.monitors.insert(path.clone(), 12);
        config.schedule = vec![ScheduleEntry::new(420, 80), evening, ScheduleEntry::new(420, 70)];
        let settings = config.monitor(&path);
        settings.custom_name = Some("Left = main".into());
        settings.saved_brightness = Some(44);
        settings.position = Some(1);
        settings.show_volume = true;
        settings.last_seen = Some(1_797_000_000);
        settings.unlinked_brightness = Some(70);

        let (back, problems) = load(&saved(&config));
        assert_eq!(problems, 0);
        assert_eq!(saved(&back), saved(&config));
        assert_eq!(back.schedule, config.schedule);
        assert_eq!(back.brightness_increase_hotkey, config.brightness_increase_hotkey);
        assert_eq!(back.monitors[&path].custom_name.as_deref(), Some("Left = main"));
    }

    const OTHER_PORT: &str = r"\\?\DISPLAY#GSM5B7F#5&2ca2b2f5&1&UID4353#{e6f07b5f-b86f-11d2-b1af-0080c04f81c9}";
    const THIRD_PORT: &str = r"\\?\DISPLAY#GSM5B7F#4&24219e88&2&UID16434#{e6f07b5f-b86f-11d2-b1af-0080c04f81c9}";
    const OTHER_MODEL: &str = r"\\?\DISPLAY#MSI3BC8#5&39a09544&1&UID4353#{e6f07b5f-b86f-11d2-b1af-0080c04f81c9}";

    #[test]
    fn linking_matches_the_levels_and_unlinking_brings_them_back() {
        let [first, second] = [MONITOR, OTHER_MODEL].map(MonitorPath::from);
        let mut config = Config::default();
        let levels = config.toggle_linked(&[(first.clone(), Some(40)), (second.clone(), Some(70))]);
        assert!(config.linked_levels);
        assert_eq!(levels, [(first.clone(), 40), (second.clone(), 40)]);

        // Restarting the app in between doesn't matter
        let (mut config, _) = load(&saved(&config));
        let levels = config.toggle_linked(&[(first.clone(), Some(55)), (second.clone(), Some(55))]);
        assert!(!config.linked_levels);
        assert_eq!(levels, [(first.clone(), 40), (second.clone(), 70)]);
        assert_eq!(config.monitors[&second].unlinked_brightness, None);
    }

    #[test]
    fn linking_without_known_levels_changes_nothing() {
        let path = MonitorPath::from(MONITOR);
        let mut config = Config::default();
        assert_eq!(config.toggle_linked(&[(path.clone(), None)]), []);
        assert_eq!(config.toggle_linked(&[(path, Some(30))]), []);
        assert!(!config.linked_levels);
    }

    #[test]
    fn a_monitor_keeps_its_settings_at_another_port() {
        let [first, second, third] = [MONITOR, OTHER_PORT, THIRD_PORT].map(MonitorPath::from);
        let mut config = Config::default();
        *config.monitor(&first) = MonitorSettings {
            custom_name: Some("Old".into()),
            last_seen: Some(1),
            ..Default::default()
        };
        *config.monitor(&second) = MonitorSettings {
            custom_name: Some("New".into()),
            saved_brightness: Some(30),
            last_seen: Some(2),
            ..Default::default()
        };
        let mut entry = ScheduleEntry::new(420, 80);
        entry.monitors.insert(second, 12);
        config.schedule.push(entry);

        assert!(config.inherit_settings(&third, &[third.clone()]));
        assert_eq!(config.monitors[&third].custom_name.as_deref(), Some("New"));
        assert_eq!(config.monitors[&third].saved_brightness, Some(30));
        assert_eq!(config.schedule[0].monitors[&third], 12);
        // It has its own settings now
        assert!(!config.inherit_settings(&third, &[third.clone()]));
    }

    #[test]
    fn levels_from_an_older_version_are_not_inherited() {
        let [first, second] = [MONITOR, OTHER_PORT].map(MonitorPath::from);
        let mut config = Config::default();
        config.monitor(&first).custom_name = Some("Left".into());
        config.monitor(&first).saved_brightness = Some(30);
        assert!(config.inherit_settings(&second, &[second.clone()]));
        assert_eq!(config.monitors[&second].custom_name.as_deref(), Some("Left"));
        assert_eq!(config.monitors[&second].saved_brightness, None);
    }

    #[test]
    fn settings_are_not_taken_from_the_wrong_monitor() {
        let [first, second, third, other] = [MONITOR, OTHER_PORT, THIRD_PORT, OTHER_MODEL].map(MonitorPath::from);
        let mut config = Config::default();
        config.monitor(&first).custom_name = Some("Left".into());
        // Another model
        assert!(!config.inherit_settings(&other, &[other.clone()]));
        // Still connected itself
        assert!(!config.inherit_settings(&second, &[first.clone(), second.clone()]));
        // Two of the same model
        assert!(!config.inherit_settings(&second, &[second.clone(), third]));
    }

    #[test]
    fn defaults_survive() {
        let (back, problems) = load(&saved(&Config::default()));
        assert_eq!(problems, 0);
        assert_eq!((back.slider_color, back.background_color, back.schedule.len()), (None, None, 0));
    }

    #[test]
    fn byte_order_mark_is_not_part_of_the_first_section() {
        let (config, problems) = load("\u{feff}[General]\r\nLinkedLevels=true\r\n");
        assert!(config.linked_levels);
        assert_eq!(problems, 0);
    }

    #[test]
    fn bad_lines_are_skipped_and_the_rest_is_used() {
        let text = format!(
            "stray\n[General]\nLinkedLevels=yes\nno equals sign\nHotkeyStepSize=NaN\nIconScrollStepSize=0\n\
             BrightnessIncreaseHotkey=Hyper + 0x70\nSliderColor=red\nHotkeysEnabled = true\n\
             [broken\nHotkeysEnabled=false\n[{MONITOR}]\nSavedBrightness=900\nSavedContrast=abc\n[Schedule 07:00]\nBrightness=x\n"
        );
        let (config, problems) = load(&text);
        assert!(config.hotkeys_enabled);
        assert_eq!((config.hotkey_step_size, config.icon_scroll_step_size), (10.0, 5.0));
        assert_eq!(config.brightness_increase_hotkey, Config::default().brightness_increase_hotkey);
        assert_eq!(config.monitors[&MonitorPath::from(MONITOR)].saved_brightness, Some(100));
        assert_eq!(config.schedule.len(), 1);
        assert_eq!(problems, 11);
    }

    #[test]
    fn text_in_another_encoding_does_not_stop_loading() {
        let mut config = Config::default();
        let problems = config
            .load_from(&b"[General]\nSliderColor=\xE9\nLinkedLevels=true\n"[..])
            .unwrap();
        assert!(config.linked_levels);
        assert!(problems > 0);
    }
}
