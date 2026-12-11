//! Everything that talks to one monitor. Each monitor has its own thread,
//! because DDC/CI calls block.

use std::fmt::Display;
use std::time::Duration;

use futures_lite::FutureExt;
use log::{debug, trace, warn};
use loole::Sender;

use crate::monitors::{Monitor, MonitorConnection};
use crate::runtime::reducing_spsc::{Reducible, ReducingReceiver, TryRecvError};
use crate::runtime::Timer;
use crate::utils::extensions::ChannelExt;
use crate::CustomEvent;

const VCP_CONTRAST: u8 = 0x12;
const VCP_VOLUME: u8 = 0x62;
const VCP_POWER_MODE: u8 = 0xD6;
const POWER_ON: u32 = 1;
/// VCP power modes from this value upwards mean the panel is off.
const POWER_OFF_THRESHOLD: u32 = 4;
/// Pause between two commands to the same monitor, so it isn't flooded
const COMMAND_GAP: Duration = Duration::from_millis(50);
/// Saving to the monitor is slow and wears its memory, so wait until changes stop
const SAVE_DELAY: Duration = Duration::from_secs(2);

/// Optional DDC/CI features of a monitor. `None` means not probed yet.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq)]
pub struct MonitorFeatures {
    pub contrast: Option<bool>,
    pub volume: Option<bool>,
    pub power: Option<bool>,
    pub powered_off: bool
}

#[derive(Debug, Copy, Clone)]
pub(super) struct Query {
    /// The user enabled the contrast slider for this monitor
    pub contrast: bool,
    /// The user enabled the volume slider for this monitor
    pub volume: bool,
    /// The user enabled the power button for this monitor
    pub power: bool,
    /// The levels that are read replace the saved ones
    pub adopt: bool
}

#[derive(Debug, Copy, Clone)]
pub(super) enum PowerCommand {
    Toggle { off_value: u32 },
    Off { off_value: u32 }
}

/// Pending work for one monitor. Commands that arrive while the monitor is busy
/// are merged into one, newest value winning.
#[derive(Debug, Default, Copy, Clone)]
pub(super) struct MonitorCommand {
    /// Read the current values. `brightness` and `contrast` are then the saved
    /// values to restore.
    pub query: Option<Query>,
    pub brightness: Option<u32>,
    pub contrast: Option<u32>,
    pub volume: Option<u32>,
    pub power: Option<PowerCommand>,
    /// Store pending changes on the monitor now instead of after `SAVE_DELAY`
    pub save: bool
}

impl Reducible for MonitorCommand {
    fn reduce(self, other: Self) -> Self {
        Self {
            query: match (self.query, other.query) {
                // Merged with a restore, a read is a restore too
                (Some(old), Some(new)) => Some(Query { adopt: old.adopt && new.adopt, ..new }),
                (old, new) => new.or(old)
            },
            brightness: other.brightness.or(self.brightness),
            contrast: other.contrast.or(self.contrast),
            volume: other.volume.or(self.volume),
            power: other.power.or(self.power),
            save: self.save || other.save
        }
    }
}

/// What we know about a monitor while its thread is alive.
#[derive(Default)]
struct MonitorState {
    /// In percent
    brightness: Option<u32>,
    /// The values the monitor accepts as brightness
    brightness_range: (u32, u32),
    contrast: Level,
    volume: Level,
    features: MonitorFeatures,
    /// A value changed and has not been saved on the monitor yet
    dirty: bool
}

/// Not every monitor counts its brightness from 0 to 100
fn to_percent(raw: u32, (min, max): (u32, u32)) -> u32 {
    if max <= min {
        return raw.min(100);
    }
    ((raw.clamp(min, max) - min) * 100 + (max - min) / 2) / (max - min)
}

fn to_raw(percent: u32, (min, max): (u32, u32)) -> u32 {
    if max <= min {
        return percent;
    }
    min + (percent.min(100) * (max - min) + 50) / 100
}

/// A VCP value with a monitor specific maximum, handled in percent
#[derive(Default)]
struct Level {
    percent: Option<u32>,
    max: Option<u32>
}

impl Level {
    /// Returns whether the monitor supports this value
    async fn read(&mut self, connection: &MonitorConnection, code: u8) -> bool {
        match retry(2, || connection.get_vcp(code)).await {
            Ok((current, mut max)) => {
                // Some monitors report 65535 for the volume but only accept 0 to 100
                if code == VCP_VOLUME && max == 0xFFFF && current <= 100 {
                    max = 100;
                }
                if max == 0 {
                    return false;
                }
                self.max = Some(max);
                self.percent = Some(((current * 100 + max / 2) / max).min(100));
                true
            }
            Err(err) => {
                debug!("Failed to query VCP code {code:#x}: {err}");
                false
            }
        }
    }

    /// Returns whether the value was changed
    async fn write(&mut self, monitor: &Monitor, connection: &MonitorConnection, code: u8, percent: u32) -> bool {
        if self.max.is_none() {
            self.read(connection, code).await;
        }
        let Some(max) = self.max else {
            warn!("{} does not support VCP code {code:#x}", monitor.name());
            return false;
        };
        let raw = (percent.min(100) * max + 50) / 100;
        let success = retry(5, || connection.set_vcp(code, raw))
            .await
            .map_err(|err| warn!("Failed to set VCP code {code:#x}: {err}"))
            .is_ok();
        if success {
            self.percent = Some(percent);
        }
        success
    }
}

impl MonitorState {
    async fn query(&mut self, monitor: &Monitor, connection: &MonitorConnection, query: Query, sender: &Sender<CustomEvent>, restore: MonitorCommand) {
        trace!("Attempting to read brightness of {}", monitor.name());
        match retry(5, || connection.get_brightness()).await {
            Ok((raw, range)) => {
                self.brightness_range = (*range.start(), *range.end());
                let brightness = to_percent(raw, self.brightness_range);
                self.brightness = Some(brightness);
                if let Some(target) = restore.brightness {
                    if target != brightness {
                        log::info!("Restoring saved brightness for {} (current: {}, saved: {})", monitor.name(), brightness, target);
                        self.set_brightness(monitor, connection, target).await;
                    }
                }
                self.notify_brightness(monitor, sender, query.adopt);
            }
            Err(err) => {
                warn!("Failed to query brightness: {err}");
                // Some monitors refuse to be read but can still be set
                if let Some(target) = restore.brightness {
                    self.set_brightness(monitor, connection, target).await;
                }
            }
        }

        // Features the user didn't enable are only probed once, so the settings
        // window knows whether to offer them.
        if query.contrast || self.features.contrast.is_none() {
            self.features.contrast = Some(self.contrast.read(connection, VCP_CONTRAST).await);
            if query.contrast {
                if let (Some(current), Some(target)) = (self.contrast.percent, restore.contrast) {
                    if target != current {
                        log::info!("Restoring saved contrast for {} (current: {}, saved: {})", monitor.name(), current, target);
                        self.set_contrast(monitor, connection, target).await;
                    }
                }
                self.notify_contrast(monitor, sender, query.adopt);
            }
        }
        if query.volume || self.features.volume.is_none() {
            self.features.volume = Some(self.volume.read(connection, VCP_VOLUME).await);
            if query.volume {
                // Only set if the slider was moved while this query was pending
                if let Some(target) = restore.volume.filter(|v| self.volume.percent != Some(*v)) {
                    self.set_volume(monitor, connection, target).await;
                }
                self.notify_volume(monitor, sender);
            }
        }
        if query.power || self.features.power.is_none() {
            let mode = self.read_power_mode(connection).await;
            self.features.power = Some(mode.is_some());
            if let Some(mode) = mode {
                self.features.powered_off = mode >= POWER_OFF_THRESHOLD;
            }
        }
        self.notify_features(monitor, sender);
    }

    async fn set_brightness(&mut self, monitor: &Monitor, connection: &MonitorConnection, value: u32) {
        trace!("Attempting to set brightness of {}", monitor.name());
        let raw = to_raw(value, self.brightness_range);
        let success = retry(5, || connection.set_brightness(raw))
            .await
            .map_err(|err| warn!("Failed to set brightness: {err}"))
            .is_ok();
        if success {
            self.brightness = Some(value);
            self.dirty = true;
        }
    }

    async fn set_contrast(&mut self, monitor: &Monitor, connection: &MonitorConnection, percent: u32) {
        self.dirty |= self.contrast.write(monitor, connection, VCP_CONTRAST, percent).await;
    }

    async fn set_volume(&mut self, monitor: &Monitor, connection: &MonitorConnection, percent: u32) {
        self.dirty |= self.volume.write(monitor, connection, VCP_VOLUME, percent).await;
    }

    /// What was last written can't be trusted for long, the monitor's own buttons change it too
    fn forget_levels(&mut self) {
        self.brightness = None;
        self.contrast.percent = None;
        self.volume.percent = None;
    }

    async fn read_power_mode(&self, connection: &MonitorConnection) -> Option<u32> {
        retry(2, || connection.get_vcp(VCP_POWER_MODE))
            .await
            .map_err(|err| debug!("Failed to query power mode: {err}"))
            .ok()
            .map(|(current, _)| current & 0xFF)
    }

    async fn apply_power(&mut self, monitor: &Monitor, connection: &MonitorConnection, command: PowerCommand) {
        let (turn_on, off_value) = match command {
            PowerCommand::Off { off_value } => (false, off_value),
            PowerCommand::Toggle { off_value } => {
                // A sleeping monitor may not answer, so fall back to what we last knew
                let is_off = match self.read_power_mode(connection).await {
                    Some(mode) => mode > POWER_ON,
                    None => self.features.powered_off
                };
                (is_off, off_value)
            }
        };
        let values: &[u32] = match (turn_on, off_value) {
            (true, _) => &[POWER_ON],
            (false, 4) => &[4],
            (false, 6) => &[4, 5],
            (false, _) => &[5]
        };
        for &value in values {
            match retry(3, || connection.set_vcp(VCP_POWER_MODE, value)).await {
                Ok(()) => self.features.powered_off = !turn_on,
                Err(err) => warn!("Failed to set power mode of {} to {}: {}", monitor.name(), value, err)
            }
        }
    }

    fn notify_brightness(&self, monitor: &Monitor, sender: &Sender<CustomEvent>, adopt: bool) {
        if let Some(value) = self.brightness {
            sender.send_ignore(CustomEvent::BrightnessChanged {
                path: monitor.path().clone(),
                value,
                adopt
            });
        }
    }

    fn notify_volume(&self, monitor: &Monitor, sender: &Sender<CustomEvent>) {
        if let Some(value) = self.volume.percent {
            sender.send_ignore(CustomEvent::VolumeChanged {
                path: monitor.path().clone(),
                value
            });
        }
    }

    fn notify_contrast(&self, monitor: &Monitor, sender: &Sender<CustomEvent>, adopt: bool) {
        if let Some(value) = self.contrast.percent {
            sender.send_ignore(CustomEvent::ContrastChanged {
                path: monitor.path().clone(),
                value,
                adopt
            });
        }
    }

    fn notify_features(&self, monitor: &Monitor, sender: &Sender<CustomEvent>) {
        sender.send_ignore(CustomEvent::MonitorFeaturesChanged {
            path: monitor.path().clone(),
            features: self.features
        });
    }
}

pub(super) async fn monitor_task(monitor: Monitor, sender: Sender<CustomEvent>, mut control: ReducingReceiver<MonitorCommand>) {
    let mut state = MonitorState::default();
    let mut cached_connection: Option<MonitorConnection> = None;

    loop {
        match control.try_recv() {
            Err(TryRecvError::Closed) => break,
            Err(TryRecvError::Empty) => {
                if state.dirty {
                    let next = async { Some(control.recv().await) }
                        .or(async {
                            Timer::after(SAVE_DELAY).await;
                            None
                        })
                        .await;
                    match next {
                        Some(Some(command)) => execute(&monitor, &mut state, &mut cached_connection, &sender, command).await,
                        // Closed, the next `try_recv` ends the loop
                        Some(None) => {}
                        // Nothing changed for a while
                        None => save(&monitor, &mut state, &cached_connection).await
                    }
                    continue;
                }
                trace!("Closing connection to {} and going to sleep", monitor.name());
                cached_connection = None;
                state.forget_levels();
                // `recv` consumes the command, so run it right away
                match control.recv().await {
                    Some(command) => execute(&monitor, &mut state, &mut cached_connection, &sender, command).await,
                    None => continue
                }
            }
            Ok(command) => execute(&monitor, &mut state, &mut cached_connection, &sender, command).await
        }
    }

    if state.dirty {
        save(&monitor, &mut state, &cached_connection).await;
    }
    trace!("Monitor task for {} is shutting down", monitor.name());
}

/// Stores the current values on the monitor itself
async fn save(monitor: &Monitor, state: &mut MonitorState, cached_connection: &Option<MonitorConnection>) {
    debug!("Saving the settings on {}", monitor.name());
    if let Some(connection) = cached_connection {
        // Not all monitors can do this, so don't keep trying for long
        retry(1, || connection.save_settings())
            .await
            .unwrap_or_else(|err| warn!("Failed to save new settings for {}: {}", monitor.name(), err));
    }
    state.dirty = false;
}

async fn execute(
    monitor: &Monitor, state: &mut MonitorState, cached_connection: &mut Option<MonitorConnection>, sender: &Sender<CustomEvent>,
    command: MonitorCommand
) {
    let unchanged = command.query.is_none()
        && command.power.is_none()
        && !(command.save && state.dirty)
        && command.brightness.is_none_or(|v| state.brightness == Some(v))
        && command.contrast.is_none_or(|v| state.contrast.percent == Some(v))
        && command.volume.is_none_or(|v| state.volume.percent == Some(v));
    if unchanged {
        trace!("Monitor already at the requested levels");
        return;
    }

    if cached_connection.is_none() {
        trace!("Opening connection to {}", monitor.name());
        *cached_connection = retry(5, || monitor.open())
            .await
            .map_err(|err| warn!("Failed to connect to monitor: {err}"))
            .ok();
    }
    let Some(connection) = cached_connection.as_ref() else {
        return;
    };

    match command.query {
        Some(query) => state.query(monitor, connection, query, sender, command).await,
        None => {
            if let Some(value) = command.brightness.filter(|v| state.brightness != Some(*v)) {
                state.set_brightness(monitor, connection, value).await;
            }
            if let Some(value) = command.contrast.filter(|v| state.contrast.percent != Some(*v)) {
                state.set_contrast(monitor, connection, value).await;
            }
            if let Some(value) = command.volume.filter(|v| state.volume.percent != Some(*v)) {
                state.set_volume(monitor, connection, value).await;
            }
        }
    }
    // Also save before the monitor goes to sleep, later traffic might wake it
    if (command.save || command.power.is_some()) && state.dirty {
        save(monitor, state, cached_connection).await;
    }
    if let Some(power) = command.power {
        let Some(connection) = cached_connection.as_ref() else {
            return;
        };
        state.apply_power(monitor, connection, power).await;
        state.notify_features(monitor, sender);
    }
    Timer::after(COMMAND_GAP).await;
}

async fn retry<R, E: Display, F: FnMut() -> std::result::Result<R, E>>(retries: u32, mut op: F) -> std::result::Result<R, E> {
    let mut tries = 0;
    let mut backoff_ms = 100;
    loop {
        match op() {
            Ok(result) => return Ok(result),
            Err(err) if tries < retries => {
                debug!("Retrying in {}: {}", backoff_ms, err);
                Timer::after(Duration::from_millis(backoff_ms)).await;
                tries += 1;
                backoff_ms *= 2;
            }
            Err(err) => return Err(err)
        }
    }
}
