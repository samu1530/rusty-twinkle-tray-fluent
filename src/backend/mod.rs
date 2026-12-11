//! Controls the monitors from background threads, so the interface never waits
//! for them.

mod monitor;

use std::collections::BTreeMap;
use std::mem::take;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};
use std::thread::{spawn, JoinHandle};
use std::time::{Duration, Instant};

use futures_lite::FutureExt;
use log::{debug, trace, warn};
use loole::{unbounded, Receiver, Sender};

use self::monitor::{monitor_task, MonitorCommand, PowerCommand, Query};
pub use self::monitor::MonitorFeatures;
use crate::config::{Config, MonitorSettings};
use crate::monitors::{Monitor, MonitorPath};
use crate::runtime::reducing_spsc::ReducingSender;
use crate::runtime::{block_on, reducing_spsc, Timer};
use crate::utils::extensions::{ChannelExt, MutexExt};
use crate::CustomEvent;

/// Windows reports display changes in bursts, wait for the end of one
const RESCAN_DELAY: Duration = Duration::from_secs(1);
/// How often to try again if the monitors can't be listed
const RESCAN_ATTEMPTS: u32 = 5;

/// What a query does with the levels it finds
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
enum Levels {
    /// Put the saved levels back, the monitor may have lost them (sleep, new display)
    Restore,
    /// Show what the monitor says and remember that, it may have been changed on the monitor
    Read
}

#[derive(Debug, Clone)]
enum BackendCommand {
    Stop,
    /// Detect the monitors again, right now
    Rescan(Levels),
    /// The system reported that the displays changed
    DisplaysChanged,
    QueryLevels(Levels, Duration),
    /// Something that was scheduled is due
    TimerElapsed,
    SetBrightness(MonitorPath, u32),
    SetContrast(MonitorPath, u32),
    SetVolume(MonitorPath, u32),
    TogglePower(MonitorPath, u32),
    SaveSettings,
    PowerOffAll(u32)
}

/// Owns the background thread. Dropping it waits until the monitors are done.
pub struct MonitorController {
    sender: Sender<BackendCommand>,
    thread: Option<JoinHandle<()>>
}

impl MonitorController {
    pub fn new(events: Sender<CustomEvent>, config: Arc<Mutex<Config>>) -> Self {
        let (sender, receiver) = unbounded();
        sender.send_ignore(BackendCommand::Rescan(Levels::Restore));
        let thread = Some(spawn(move || block_on(Worker::new(events, config).run(receiver))));
        Self { sender, thread }
    }

    pub fn create_proxy(&self) -> MonitorControllerProxy {
        MonitorControllerProxy(self.sender.clone())
    }
}

impl Drop for MonitorController {
    fn drop(&mut self) {
        self.sender.send_ignore(BackendCommand::Stop);
        if let Some(handle) = self.thread.take() {
            debug!("Waiting for worker thread to shutdown!");
            if handle.join().is_err() {
                warn!("The monitor worker thread panicked");
            }
        }
    }
}

struct Worker {
    events: Sender<CustomEvent>,
    config: Arc<Mutex<Config>>,
    monitors: BTreeMap<MonitorPath, ReducingSender<MonitorCommand>>,
    threads: Vec<JoinHandle<()>>,
    restore_at: Option<Instant>,
    read_at: Option<Instant>,
    rescan_at: Option<Instant>,
    failed_rescans: u32
}

impl Worker {
    fn new(events: Sender<CustomEvent>, config: Arc<Mutex<Config>>) -> Self {
        Self {
            events,
            config,
            monitors: BTreeMap::new(),
            threads: Vec::new(),
            restore_at: None,
            read_at: None,
            rescan_at: None,
            failed_rescans: 0
        }
    }

    async fn run(mut self, receiver: Receiver<BackendCommand>) {
        loop {
            let next = [self.restore_at, self.read_at, self.rescan_at].into_iter().flatten().min();
            let timer = async {
                next.map(Timer::at).unwrap_or_else(Timer::never).await;
                BackendCommand::TimerElapsed
            };
            let command = async { receiver.recv_async().await.expect("Controller disappeared") };
            if self.handle(timer.or(command).await).is_break() {
                break;
            }
        }

        // Let the monitors finish, which includes saving their settings
        self.stop_monitors();
    }

    fn handle(&mut self, command: BackendCommand) -> ControlFlow<()> {
        match command {
            BackendCommand::Stop => return ControlFlow::Break(()),
            BackendCommand::TimerElapsed => self.run_scheduled(),
            BackendCommand::Rescan(levels) => self.rescan(levels),
            BackendCommand::DisplaysChanged => {
                self.failed_rescans = 0;
                self.rescan_at = Some(Instant::now() + RESCAN_DELAY);
            }
            BackendCommand::QueryLevels(levels, delay) => {
                let at = match levels {
                    Levels::Restore => &mut self.restore_at,
                    Levels::Read => &mut self.read_at
                };
                *at = (*at).into_iter().chain([Instant::now() + delay]).min();
            }
            BackendCommand::SetBrightness(path, value) => {
                self.send(&path, MonitorCommand { brightness: Some(value), ..Default::default() });
                self.remember(&path, |settings| settings.saved_brightness = Some(value));
            }
            BackendCommand::SetContrast(path, value) => {
                self.send(&path, MonitorCommand { contrast: Some(value), ..Default::default() });
                self.remember(&path, |settings| settings.saved_contrast = Some(value));
            }
            BackendCommand::SetVolume(path, value) => {
                self.send(&path, MonitorCommand { volume: Some(value), ..Default::default() });
            }
            BackendCommand::TogglePower(path, off_value) => {
                let power = Some(PowerCommand::Toggle { off_value });
                self.send(&path, MonitorCommand { power, ..Default::default() });
            }
            BackendCommand::PowerOffAll(off_value) => {
                let power = Some(PowerCommand::Off { off_value });
                self.send_all(MonitorCommand { power, ..Default::default() });
            }
            BackendCommand::SaveSettings => self.send_all(MonitorCommand { save: true, ..Default::default() })
        }
        ControlFlow::Continue(())
    }

    fn send(&self, path: &MonitorPath, command: MonitorCommand) {
        match self.monitors.get(path) {
            Some(monitor) => monitor.send_ignore(command),
            None => warn!("Unknown monitor {:?}", path)
        }
    }

    fn send_all(&self, command: MonitorCommand) {
        for monitor in self.monitors.values() {
            monitor.send_ignore(command);
        }
    }

    fn remember(&self, path: &MonitorPath, change: impl FnOnce(&mut MonitorSettings)) {
        let mut config = self.config.lock_no_poison();
        if config.restore_from_config {
            change(config.monitor(path));
            config.dirty = true;
        }
    }

    fn run_scheduled(&mut self) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.rescan_at) {
            self.rescan_at = None;
            // This also queries the monitors
            self.rescan(Levels::Restore);
        } else if due(self.restore_at) || due(self.read_at) {
            // While a restore or rescan is still waiting, the monitors may not have
            // the right levels, so a read must not replace the saved ones
            let restore = self.restore_at.is_some() || self.rescan_at.is_some();
            self.read_at = None;
            self.restore_at = self.restore_at.filter(|at| *at > now);
            self.query(restore);
        }
    }

    fn query(&self, restore: bool) {
        let config = self.config.lock_no_poison();
        for (path, monitor) in &self.monitors {
            let settings = config.monitors.get(path);
            let saved = settings.filter(|_| restore && config.restore_from_config);
            let query = Query {
                contrast: settings.is_some_and(|s| s.show_contrast),
                volume: settings.is_some_and(|s| s.show_volume),
                power: settings.is_some_and(|s| s.show_power_button),
                adopt: !restore
            };
            monitor.send_ignore(MonitorCommand {
                query: Some(query),
                brightness: saved.and_then(|s| s.saved_brightness),
                contrast: saved.filter(|_| query.contrast).and_then(|s| s.saved_contrast),
                // The volume is often changed on the monitor itself, so it's never restored
                ..Default::default()
            });
        }
    }

    fn stop_monitors(&mut self) {
        // Dropping the senders ends the monitor threads
        self.monitors.clear();
        for thread in take(&mut self.threads) {
            if thread.join().is_err() {
                warn!("A monitor thread panicked");
            }
        }
    }

    fn rescan(&mut self, levels: Levels) {
        trace!("Refreshing monitor list");
        let mut found = match Monitor::find_all() {
            Ok(found) => found,
            Err(err) => {
                // Keep the current ones, the displays are probably still changing
                warn!("Failed to enumerate monitors: {err}");
                if self.failed_rescans < RESCAN_ATTEMPTS {
                    self.failed_rescans += 1;
                    self.rescan_at = Some(Instant::now() + RESCAN_DELAY);
                }
                return;
            }
        };
        self.failed_rescans = 0;
        // Unnamed monitors are likely integrated displays
        found.retain(|m| !m.name().is_empty());

        let known: Vec<MonitorPath> = self.monitors.keys().cloned().collect();
        self.stop_monitors();

        for path in &known {
            if found.iter().all(|m| m.path() != path) {
                self.events.send_ignore(CustomEvent::MonitorRemoved { path: path.clone() });
            }
        }

        for monitor in found {
            let path = monitor.path().clone();
            if !known.contains(&path) {
                self.events.send_ignore(CustomEvent::MonitorAdded {
                    path: path.clone(),
                    name: monitor.name().to_string()
                });
            }
            let (sender, receiver) = reducing_spsc::channel();
            let events = self.events.clone();
            self.threads.push(spawn(move || block_on(monitor_task(monitor, events, receiver))));
            self.monitors.insert(path, sender);
        }

        match levels {
            Levels::Restore => self.restore_at = Some(Instant::now()),
            Levels::Read => self.read_at = Some(Instant::now())
        }
    }
}

/// Sends requests to the background thread
#[derive(Clone)]
pub struct MonitorControllerProxy(Sender<BackendCommand>);

impl MonitorControllerProxy {
    pub fn set_brightness(&self, monitor: MonitorPath, value: u32) {
        self.send_command(BackendCommand::SetBrightness(monitor, value));
    }

    pub fn set_contrast(&self, monitor: MonitorPath, value: u32) {
        self.send_command(BackendCommand::SetContrast(monitor, value));
    }

    pub fn set_volume(&self, monitor: MonitorPath, value: u32) {
        self.send_command(BackendCommand::SetVolume(monitor, value));
    }

    pub fn toggle_power(&self, monitor: MonitorPath, off_value: u32) {
        self.send_command(BackendCommand::TogglePower(monitor, off_value));
    }

    /// Stores pending changes on the monitors without waiting
    pub fn save_settings(&self) {
        self.send_command(BackendCommand::SaveSettings);
    }

    pub fn power_off_all(&self, off_value: u32) {
        self.send_command(BackendCommand::PowerOffAll(off_value));
    }

    /// Reads what the monitors currently say after a delay
    pub fn read_levels_in(&self, delay: Duration) {
        self.send_command(BackendCommand::QueryLevels(Levels::Read, delay));
    }

    /// Puts the saved levels back after a delay, if the user wants that
    pub fn restore_levels_in(&self, delay: Duration) {
        self.send_command(BackendCommand::QueryLevels(Levels::Restore, delay));
    }

    /// Detects the monitors again after the system changed something, and
    /// restores their levels
    pub fn displays_changed(&self) {
        self.send_command(BackendCommand::DisplaysChanged);
    }

    /// Detects the monitors again and reads them, for the refresh button
    pub fn rescan(&self) {
        self.send_command(BackendCommand::Rescan(Levels::Read));
    }

    fn send_command(&self, command: BackendCommand) {
        self.0.send_ignore(command);
    }
}
