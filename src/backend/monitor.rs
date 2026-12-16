//! Everything that talks to one monitor. Each monitor has its own thread,
//! because DDC/CI calls block.

use std::fmt::Display;
use std::time::Duration;

use futures_lite::FutureExt;
use log::{debug, info, trace, warn};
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
/// A monitor that is busy storing its settings loses commands
const SAVE_GAP: Duration = Duration::from_millis(200);
/// Monitors can miss a command without reporting an error, so once changes stop
/// for this long, the level is read back
const CHECK_DELAY: Duration = Duration::from_millis(500);
/// How often a level is checked before accepting what the monitor says
const MAX_CHECKS: u32 = 3;

/// Optional DDC/CI features of a monitor. `None` means not probed yet.
#[derive(Debug, Default, Copy, Clone, Eq, PartialEq)]
pub struct MonitorFeatures {
    pub contrast: Option<bool>,
    pub volume: Option<bool>,
    pub power: Option<bool>,
    pub powered_off: bool
}

impl MonitorFeatures {
    /// Keeps the features that were found before. Monitors sometimes fail to
    /// answer, which doesn't mean that they lost a feature.
    pub fn or_known(self, known: Self) -> Self {
        let keep = |new: Option<bool>, old: Option<bool>| old.filter(|supported| *supported).or(new);
        Self {
            contrast: keep(self.contrast, known.contrast),
            volume: keep(self.volume, known.volume),
            power: keep(self.power, known.power),
            powered_off: self.powered_off
        }
    }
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
    pub adopt: bool,
    /// Find out again which features the monitor has
    pub reprobe: bool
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
                (Some(old), Some(new)) => Some(Query {
                    adopt: old.adopt && new.adopt,
                    reprobe: old.reprobe || new.reprobe,
                    ..new
                }),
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
    /// The brightness the monitor should be at, until a check has confirmed it
    unconfirmed: Option<u32>,
    /// How often the unconfirmed levels have been checked
    checks: u32,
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
    /// What the monitor should be at, until a check has confirmed it
    unconfirmed: Option<u32>,
    max: Option<u32>
}

impl Level {
    /// Reads the value back and writes it again if the monitor missed it. On the
    /// last attempt the value of the monitor is accepted instead.
    ///
    /// Returns whether the value was written again.
    async fn check(&mut self, monitor: &Monitor, connection: &MonitorConnection, code: u8, last: bool) -> bool {
        let Some(target) = self.unconfirmed.take() else {
            return false;
        };
        match retry(1, || connection.get_vcp(code)).await {
            Ok((current, _)) => {
                let max = self.max.unwrap_or(100).max(1);
                if current == (target.min(100) * max + 50) / 100 {
                    self.percent = Some(target);
                    false
                } else if last {
                    warn!("{} stays at {current} instead of {target}% for VCP code {code:#x}", monitor.name());
                    self.percent = Some(((current * 100 + max / 2) / max).min(100));
                    false
                } else {
                    info!("{} missed a change of VCP code {code:#x}, sending it again", monitor.name());
                    self.write(monitor, connection, code, target).await
                }
            }
            Err(err) => {
                debug!("Failed to check VCP code {code:#x}: {err}");
                self.unconfirmed = Some(target).filter(|_| !last);
                false
            }
        }
    }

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
        self.unconfirmed = Some(percent);
        let success = retry(5, || connection.set_vcp(code, raw))
            .await
            .map_err(|err| warn!("Failed to set VCP code {code:#x}: {err}"))
            .is_ok();
        self.percent = success.then_some(percent);
        success
    }
}

impl MonitorState {
    async fn query(&mut self, monitor: &Monitor, connection: &MonitorConnection, query: Query, sender: &Sender<CustomEvent>, restore: MonitorCommand) {
        trace!("Attempting to read brightness of {}", monitor.name());
        // A level the monitor may have missed counts more than what it says now
        let target = restore.brightness.or(self.unconfirmed.take());
        match retry(5, || connection.get_brightness()).await {
            Ok((raw, range)) => {
                self.brightness_range = (*range.start(), *range.end());
                let brightness = to_percent(raw, self.brightness_range);
                self.brightness = Some(brightness);
                if let Some(target) = target {
                    if target != brightness {
                        info!("Setting the brightness of {} (current: {}, wanted: {})", monitor.name(), brightness, target);
                        self.set_brightness(monitor, connection, target).await;
                    }
                }
                self.notify_brightness(monitor, sender, query.adopt);
            }
            Err(err) => {
                warn!("Failed to query brightness of {}: {err}", monitor.name());
                self.brightness = None;
                // Some monitors refuse to be read but can still be set
                if let Some(target) = target {
                    self.set_brightness(monitor, connection, target).await;
                }
                match self.brightness {
                    Some(_) => self.notify_brightness(monitor, sender, query.adopt),
                    None => notify_unavailable(monitor, sender)
                }
            }
        }

        // Features the user didn't enable are only probed once, so the settings
        // window knows whether to offer them.
        if query.contrast || query.reprobe || self.features.contrast.is_none() {
            self.features.contrast = Some(self.contrast.read(connection, VCP_CONTRAST).await);
            if query.contrast {
                let target = restore.contrast.or(self.contrast.unconfirmed.take());
                if let (Some(current), Some(target)) = (self.contrast.percent, target) {
                    if target != current {
                        info!("Restoring saved contrast for {} (current: {}, saved: {})", monitor.name(), current, target);
                        self.set_contrast(monitor, connection, target).await;
                    }
                }
                self.notify_contrast(monitor, sender, query.adopt);
            }
        }
        if query.volume || query.reprobe || self.features.volume.is_none() {
            self.features.volume = Some(self.volume.read(connection, VCP_VOLUME).await);
            if query.volume {
                // Only set if the slider was moved while this query was pending
                let target = restore.volume.or(self.volume.unconfirmed.take());
                if let Some(target) = target.filter(|v| self.volume.percent != Some(*v)) {
                    self.set_volume(monitor, connection, target).await;
                }
                self.notify_volume(monitor, sender);
            }
        }
        if query.power || query.reprobe || self.features.power.is_none() {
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
        self.unconfirmed = Some(value);
        let success = retry(5, || connection.set_brightness(raw))
            .await
            .map_err(|err| warn!("Failed to set brightness of {}: {err}", monitor.name()))
            .is_ok();
        // After a failure there is no telling what the monitor is at
        self.brightness = success.then_some(value);
        self.dirty |= success;
    }

    fn needs_check(&self) -> bool {
        self.unconfirmed.is_some() || self.contrast.unconfirmed.is_some() || self.volume.unconfirmed.is_some()
    }

    fn stop_checking(&mut self) {
        self.unconfirmed = None;
        self.contrast.unconfirmed = None;
        self.volume.unconfirmed = None;
    }

    /// Makes sure that the levels that were written last have arrived
    async fn check_levels(&mut self, monitor: &Monitor, connection: &MonitorConnection, sender: &Sender<CustomEvent>) {
        let last = self.checks >= MAX_CHECKS;
        if let Some(target) = self.unconfirmed.take() {
            match retry(1, || connection.get_brightness()).await {
                Ok((raw, range)) => {
                    self.brightness_range = (*range.start(), *range.end());
                    if raw == to_raw(target, self.brightness_range) {
                        self.brightness = Some(target);
                    } else if last {
                        let actual = to_percent(raw, self.brightness_range);
                        warn!("{} stays at {actual}% instead of {target}%", monitor.name());
                        self.brightness = Some(actual);
                        self.notify_brightness(monitor, sender, false);
                    } else {
                        info!("{} is at {raw} instead of {target}%, sending it again", monitor.name());
                        self.set_brightness(monitor, connection, target).await;
                    }
                }
                Err(err) if last => {
                    warn!("Can't tell whether {} is at {target}%: {err}", monitor.name());
                    // Some monitors can be set but not read, those are fine
                    if self.brightness.is_none() {
                        notify_unavailable(monitor, sender);
                    }
                }
                Err(_) => self.unconfirmed = Some(target)
            }
        }
        self.dirty |= self.contrast.check(monitor, connection, VCP_CONTRAST, last).await;
        self.dirty |= self.volume.check(monitor, connection, VCP_VOLUME, last).await;
        if last {
            self.notify_contrast(monitor, sender, false);
            self.notify_volume(monitor, sender);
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

fn notify_unavailable(monitor: &Monitor, sender: &Sender<CustomEvent>) {
    sender.send_ignore(CustomEvent::BrightnessUnavailable { path: monitor.path().clone() });
}

pub(super) async fn monitor_task(monitor: Monitor, sender: Sender<CustomEvent>, mut control: ReducingReceiver<MonitorCommand>) {
    let mut state = MonitorState::default();
    let mut cached_connection: Option<MonitorConnection> = None;

    loop {
        match control.try_recv() {
            Err(TryRecvError::Closed) => break,
            Err(TryRecvError::Empty) => {
                if state.dirty || state.needs_check() {
                    // Check first, a level that has to be sent again is saved afterwards
                    let delay = if state.needs_check() { CHECK_DELAY } else { SAVE_DELAY };
                    let next = async { Some(control.recv().await) }
                        .or(async {
                            Timer::after(delay).await;
                            None
                        })
                        .await;
                    match next {
                        Some(Some(command)) => execute(&monitor, &mut state, &mut cached_connection, &sender, command).await,
                        // Closed, the next `try_recv` ends the loop
                        Some(None) => {}
                        // Nothing changed for a while
                        None if state.needs_check() => check(&monitor, &mut state, &mut cached_connection, &sender).await,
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
        Timer::after(SAVE_GAP).await;
    }
    state.dirty = false;
}

/// Opens the connection if there is none yet
async fn connect(monitor: &Monitor, cached_connection: &mut Option<MonitorConnection>, retries: u32) {
    if cached_connection.is_none() {
        trace!("Opening connection to {}", monitor.name());
        *cached_connection = retry(retries, || monitor.open())
            .await
            .map_err(|err| warn!("Failed to connect to {}: {err}", monitor.name()))
            .ok();
    }
}

/// Reads back what was written last and repeats it if necessary
async fn check(monitor: &Monitor, state: &mut MonitorState, cached_connection: &mut Option<MonitorConnection>, sender: &Sender<CustomEvent>) {
    if state.checks > 0 {
        // The connection itself may be the problem
        *cached_connection = None;
    }
    state.checks += 1;
    connect(monitor, cached_connection, 1).await;
    match cached_connection.as_ref() {
        Some(connection) => state.check_levels(monitor, connection, sender).await,
        None if state.checks >= MAX_CHECKS => {
            warn!("Giving up on setting the levels of {}", monitor.name());
            state.stop_checking();
            notify_unavailable(monitor, sender);
        }
        None => {}
    }
    Timer::after(COMMAND_GAP).await;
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

    state.checks = 0;
    connect(monitor, cached_connection, 5).await;
    let Some(connection) = cached_connection.as_ref() else {
        if command.query.is_some() {
            notify_unavailable(monitor, sender);
        }
        // The check tries to set it again
        state.unconfirmed = command.brightness.or(state.unconfirmed);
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
        // Checking would only disturb a monitor that is turning off
        state.stop_checking();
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
