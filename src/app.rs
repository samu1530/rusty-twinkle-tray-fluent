//! The state of the running app and what it does for every event

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use betrayer::{ClickType, Icon, Menu, MenuItem, TrayEvent, TrayIcon, TrayIconBuilder};
use futures_lite::stream::pending;
use futures_lite::{FutureExt, Stream, StreamExt};
use log::{debug, error, info, trace, warn};
use loole::{Receiver, Sender};
use windows::core::h;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::RECT;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::UI::ViewManagement::UISettings;
use windows_ext::UI::Xaml::ElementTheme;

use crate::backend::{MonitorControllerProxy, MonitorFeatures};
use crate::config::Config;
use crate::monitors::MonitorPath;
use crate::mousehook::TrayIconScrollCallback;
use crate::runtime::{FutureStream, Timer};
use crate::schedule::{self, Scheduler};
use crate::theme::{ColorSet, SystemSettings};
use crate::ui::fluent;
use crate::utils::extensions::{ChannelExt, MutexExt};
use crate::utils::panic;
use crate::views::{BrightnessFlyout, MonitorOptions, ProxyWindow, SettingsWindow};
use crate::watchers::{EventWatcher, PowerEvent};
use crate::windowing::hotkey::{self, HotKey};
use crate::windowing::{get_primary_work_area, poll_for_click_outside_of_rect, turn_off_screens};
use crate::{cloned, CustomEvent, Result, BRIGHTNESS_DARK_ICON, BRIGHTNESS_LIGHT_ICON};

/// How long changes may pile up before they are written to the settings file.
/// Without this they would be lost if Windows shuts down.
const SAVE_DELAY: Duration = Duration::from_secs(3);

type EventStream = Pin<Box<dyn Stream<Item = CustomEvent>>>;

/// Day number, minutes after midnight and seconds of the local time
fn local_time() -> (i64, u16, u64) {
    let now = unsafe { GetLocalTime() };
    let day = schedule::day_number(now.wYear.into(), now.wMonth.into(), now.wDay.into());
    (day, now.wHour * 60 + now.wMinute, now.wSecond.into())
}

fn system_colors(ui_settings: &UISettings) -> ColorSet {
    SystemSettings::new()
        .map_err(|err| warn!("Failed to read system settings: {err}"))
        .ok()
        .map_or_else(ColorSet::dark, |system_settings| ColorSet::system(&system_settings, ui_settings))
}

fn tray_icon(theme: ElementTheme) -> Result<Icon> {
    let id = if theme == ElementTheme::Light {
        BRIGHTNESS_LIGHT_ICON
    } else {
        BRIGHTNESS_DARK_ICON
    };
    Ok(Icon::from_resource(id, None)?)
}

/// Whether a level read from a monitor replaces the saved one: always if there
/// is none yet, otherwise only if the monitor was asked what it is at.
fn should_remember(saved: Option<u32>, value: u32, adopt: bool, shown: bool) -> bool {
    saved.is_none() || (adopt && shown && saved != Some(value))
}

// The fields are dropped in this order
pub struct App {
    // Global shortcuts and the mouse hook
    scroll_callback: Option<TrayIconScrollCallback>,
    hotkey_inc: EventStream,
    hotkey_dec: EventStream,
    /// The not yet applied part of a relative brightness change
    pending_delta: f32,

    // Things that happen later
    click_watcher: FutureStream<CustomEvent>,
    schedule_timer: FutureStream<CustomEvent>,
    save_timer: FutureStream<CustomEvent>,
    save_pending: bool,

    // Time of day adjustments
    scheduler: Scheduler<MonitorPath>,
    /// Monitors that reported their brightness, so a new level can't be overtaken by an old report
    ready: BTreeSet<MonitorPath>,
    /// While set, the schedule is being edited or the system is waking up
    schedule_hold: Option<Instant>,

    // Interface
    settings_window: Option<SettingsWindow>,
    features: BTreeMap<MonitorPath, MonitorFeatures>,
    flyout: BrightnessFlyout,
    proxy_window: ProxyWindow,
    last_close: Instant,
    _event_watcher: EventWatcher,
    tray: TrayIcon<CustomEvent>,
    colors: ColorSet,
    ui_settings: UISettings,

    monitors: MonitorControllerProxy,
    events: Pin<Box<dyn Stream<Item = CustomEvent>>>,
    sender: Sender<CustomEvent>,
    config: Arc<Mutex<Config>>,
    /// Started only to show the settings, e.g. from a script
    settings_mode: bool
}

impl App {
    pub fn new(
        config: Arc<Mutex<Config>>, monitors: MonitorControllerProxy, sender: Sender<CustomEvent>, receiver: Receiver<CustomEvent>,
        settings_mode: bool
    ) -> Result<Self> {
        let ui_settings = UISettings::new()?;
        let colors = system_colors(&ui_settings);

        let tray = TrayIconBuilder::new()
            .with_tooltip("Change Brightness")
            .with_icon(tray_icon(colors.theme)?)
            .with_menu(Menu::new([
                MenuItem::button("Refresh monitors", CustomEvent::Refresh),
                MenuItem::button("Quit", CustomEvent::Quit)
            ]))
            .build(cloned!([sender] move |event| sender.filter_send_ignore(match event {
                TrayEvent::Tray(ClickType::Left) => Some(CustomEvent::Show),
                TrayEvent::Menu(e) => Some(e),
                _ => None
            })))?;

        let event_watcher = EventWatcher::new()?
            .on_power_event({
                let monitors = monitors.clone();
                let sender = sender.clone();
                move |event| match event {
                    PowerEvent::MonitorOn => monitors.restore_levels_in(Duration::from_secs(10)),
                    PowerEvent::Resume => {
                        monitors.displays_changed();
                        // Some monitors need longer than that to wake up, so try again
                        monitors.restore_levels_in(Duration::from_secs(10));
                        sender.send_ignore(CustomEvent::Resumed);
                    }
                    _ => {}
                }
            })?
            .on_display_change({
                let monitors = monitors.clone();
                move || monitors.displays_changed()
            })?;

        ui_settings.ColorValuesChanged(&TypedEventHandler::new(cloned!([sender] move |_: &Option<UISettings>, _| {
            sender.send_ignore(CustomEvent::ThemeChange);
            Ok(())
        })))?;

        let proxy_window = ProxyWindow::new()?;
        let mut scheduler = Scheduler::new();
        let flyout = {
            let config = config.lock_no_poison();
            if !config.schedule_at_startup {
                let (day, minutes, _) = local_time();
                scheduler.skip(&config.schedule, day, minutes);
            }
            fluent::set_accent(config.slider_color);
            BrightnessFlyout::new(sender.clone(), &colors.with_background(config.background_color), &config)?
        };

        if settings_mode {
            sender.send_ignore(CustomEvent::OpenSettings);
        }
        sender.send_ignore(CustomEvent::ReinitializeControls);
        sender.send_ignore(CustomEvent::ScheduleTick);

        Ok(Self {
            scroll_callback: None,
            hotkey_inc: Box::pin(pending()),
            hotkey_dec: Box::pin(pending()),
            pending_delta: 0.0,
            click_watcher: FutureStream::new(),
            schedule_timer: FutureStream::new(),
            save_timer: FutureStream::new(),
            save_pending: false,
            scheduler,
            ready: BTreeSet::new(),
            schedule_hold: None,
            settings_window: None,
            features: BTreeMap::new(),
            flyout,
            proxy_window,
            last_close: Instant::now(),
            _event_watcher: event_watcher,
            tray,
            colors,
            ui_settings,
            monitors,
            events: Box::pin(receiver.into_stream()),
            sender,
            config,
            settings_mode
        })
    }

    /// Handles events until the app should quit
    pub async fn run(&mut self) -> Result<()> {
        loop {
            let event = (&mut self.events)
                .or(&mut self.click_watcher)
                .or(&mut self.schedule_timer)
                .or(&mut self.save_timer)
                .or(&mut self.hotkey_dec)
                .or(&mut self.hotkey_inc)
                .next()
                .await;
            let Some(event) = event else { return Ok(()) };
            // One failed action is no reason to close the whole app
            match self.handle(event) {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => return Ok(()),
                Err(err) => error!("{:?}", err)
            }
        }
    }

    fn handle(&mut self, event: CustomEvent) -> Result<ControlFlow<()>> {
        match event {
            CustomEvent::Quit => {
                // Closed now, while the interface is still fully running
                let _ = self.close_settings();
                return Ok(ControlFlow::Break(()));
            }
            CustomEvent::Show => self.toggle_flyout()?,
            CustomEvent::FocusLost => {
                self.click_watcher.clear();
                self.proxy_window.deactivate();
                self.save_config();
                self.last_close = Instant::now();
            }
            CustomEvent::ClickedOutside => self.flyout.close(),
            CustomEvent::ThemeChange => self.update_theme()?,
            CustomEvent::Refresh => {
                info!("Refreshing monitors...");
                self.monitors.rescan();
            }
            CustomEvent::OpenSettings => self.open_settings()?,
            CustomEvent::CloseSettings => return Ok(self.close_settings()),
            CustomEvent::MonitorAdded { path, name } => {
                self.add_monitor(path, name)?;
                self.update_settings_window();
            }
            CustomEvent::MonitorRemoved { path } => {
                info!("Monitor removed: {:?}", path);
                // Its features are kept, it may come back
                self.ready.remove(&path);
                self.flyout.unregister_monitor(&path)?;
                self.update_settings_window();
            }
            CustomEvent::MonitorRenamed { path, name } => {
                info!("Monitor renamed: {:?} -> {}", path, name);
                self.flyout.rename_monitor(&path, name)?;
                self.schedule_save();
            }
            CustomEvent::BrightnessChanged { path, value, adopt } => self.brightness_read(path, value, adopt)?,
            CustomEvent::BrightnessUnavailable { path } => self.flyout.report_unavailable(&path)?,
            CustomEvent::ContrastChanged { path, value, adopt } => self.contrast_read(path, value, adopt)?,
            CustomEvent::VolumeChanged { path, value } => self.flyout.report_volume(&path, value)?,
            CustomEvent::MonitorFeaturesChanged { path, features } => {
                let known = self.features.get(&path).copied().unwrap_or_default();
                let features = features.or_known(known);
                self.features.insert(path.clone(), features);
                self.flyout.update_features(&path, features)?;
            }
            CustomEvent::TogglePower(path) => {
                let off_value = self.config.lock_no_poison().ddc_power_off_value;
                self.monitors.toggle_power(path, off_value);
            }
            CustomEvent::TurnOffDisplays => self.turn_off_displays(),
            CustomEvent::SettingsChanged => {
                self.flyout.apply_settings(&self.config.lock_no_poison())?;
                // Newly enabled controls need their current values
                self.monitors.read_levels_in(Duration::ZERO);
                self.schedule_save();
            }
            CustomEvent::ChangeGeneralBrightness(delta) => self.change_brightness(delta)?,
            CustomEvent::SetAllBrightness(level) => {
                // Don't sync the "All Displays" slider here, the user is dragging it
                for path in self.flyout.monitor_paths() {
                    self.flyout.show_brightness(path, level)?;
                    self.monitors.set_brightness(path.clone(), level);
                }
                self.schedule_save();
            }
            CustomEvent::ToggleLinkedLevels => {
                let current = self.flyout.levels();
                let (linked, levels) = {
                    let mut config = self.config.lock_no_poison();
                    let levels = config.toggle_linked(&current);
                    (config.linked_levels, levels)
                };
                self.flyout.set_linked(linked)?;
                self.set_levels(&levels)?;
                self.schedule_save();
            }
            CustomEvent::ColorsChanged => self.update_colors()?,
            CustomEvent::ScheduleEdited => {
                // Wait for the editing to settle before applying the result
                self.scheduler.reset();
                self.hold_schedule(Duration::from_secs(20));
                self.schedule_save();
            }
            // Give the monitors time to wake up. Afterwards only a time that started
            // while the system slept is applied, so levels set by hand stay.
            CustomEvent::Resumed => self.hold_schedule(Duration::from_secs(10)),
            CustomEvent::ScheduleTick => self.check_schedule()?,
            CustomEvent::ConfigChanged => self.schedule_save(),
            CustomEvent::SaveConfig => {
                self.save_pending = false;
                self.save_config();
            }
            CustomEvent::ReinitializeControls => {
                self.reinitialize_controls();
                self.schedule_save();
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    fn save_config(&self) {
        self.config
            .lock_no_poison()
            .save_if_dirty()
            .unwrap_or_else(|err| warn!("Failed to save the settings: {err}"));
    }

    fn schedule_save(&mut self) {
        // Not restarted by further changes, so they can't postpone saving forever
        if !self.save_pending {
            self.save_pending = true;
            self.save_timer.set(async {
                Timer::after(SAVE_DELAY).await;
                Some(CustomEvent::SaveConfig)
            });
        }
    }

    fn toggle_flyout(&mut self) -> Result<()> {
        if self.flyout.is_open() {
            trace!("Flyout already open. Closing it instead");
            self.flyout.close();
            return Ok(());
        }
        // The click that closed the flyout also arrives here
        if self.last_close.elapsed() < Duration::from_millis(250) {
            return Ok(());
        }

        let idpi = 1.0 / self.proxy_window.dpi();
        let workspace = get_primary_work_area()?;
        let gap = 12;
        let right = workspace.right - gap;
        let bottom = workspace.bottom - gap;

        if !self.proxy_window.activate() {
            // This happens when opening the flyout while the start menu is open
            debug!("Failed to set window foreground");
            let size = self.flyout.size();
            self.click_watcher.set(async move {
                trace!("Calculated flyout size: {:?}", size);
                let click = async {
                    let rect = RECT {
                        left: right - (size.Width / idpi) as i32,
                        top: bottom - (size.Height / idpi) as i32,
                        right,
                        bottom
                    };
                    // We actively poll for clicks outside the flyout for simplicity
                    // and because low level mouse hooks don't work when the focused application is elevated
                    poll_for_click_outside_of_rect(Duration::from_millis(100), rect).await;
                    Some(CustomEvent::ClickedOutside)
                };
                let timeout = async {
                    // Don't waste energy if the flyout is left open
                    Timer::after(Duration::from_secs(30)).await;
                    trace!("Canceling click watcher");
                    None
                };
                click.or(timeout).await
            });
        }

        self.flyout
            .show(&self.proxy_window, right as f32 * idpi, bottom as f32 * idpi);
        // Let the flyout appear before talking to the monitors
        self.monitors.read_levels_in(Duration::from_millis(100));
        Ok(())
    }

    fn update_theme(&mut self) -> Result<()> {
        self.colors = system_colors(&self.ui_settings);
        let background = self.config.lock_no_poison().background_color;
        self.flyout
            .update_theme(&self.colors.with_background(background))?;
        self.tray.set_icon(tray_icon(self.colors.theme)?);
        if let Some(window) = self.settings_window.as_ref() {
            window
                .sync_theme()
                .unwrap_or_else(|e| warn!("Failed to sync theme: {e}"));
        }
        Ok(())
    }

    /// The user picked another color
    fn update_colors(&mut self) -> Result<()> {
        let (accent, background) = {
            let config = self.config.lock_no_poison();
            (config.slider_color, config.background_color)
        };
        fluent::set_accent(accent);
        self.flyout.restyle()?;
        self.flyout
            .update_theme(&self.colors.with_background(background))?;
        if let Some(window) = self.settings_window.as_mut() {
            window.rebuild(&self.features)?;
        }
        self.schedule_save();
        Ok(())
    }

    fn open_settings(&mut self) -> Result<()> {
        info!("Open Settings");
        if self.settings_window.is_none() {
            trace!("Creating settings window");
            self.settings_window = Some(SettingsWindow::new(self.sender.clone(), self.config.clone(), &self.features)?);
        }
        if let Some(window) = self.settings_window.as_ref() {
            window.focus();
        }
        Ok(())
    }

    /// A name that is still being typed counts too
    fn commit_renames(&self) {
        if let Some(window) = self.settings_window.as_ref() {
            window
                .commit_renames()
                .unwrap_or_else(|err| warn!("Failed to apply a monitor name: {err}"));
        }
    }

    /// Shows the monitors that are connected now, if the settings are open
    fn update_settings_window(&mut self) {
        // The text boxes are created again, so keep what was typed
        self.commit_renames();
        if let Some(window) = self.settings_window.as_mut() {
            window
                .rebuild(&self.features)
                .unwrap_or_else(|err| warn!("Failed to update the settings window: {err}"));
        }
    }

    fn close_settings(&mut self) -> ControlFlow<()> {
        self.commit_renames();
        self.settings_window = None;
        self.save_config();
        if self.schedule_hold.take().is_some() {
            self.sender.send_ignore(CustomEvent::ScheduleTick);
        }
        match self.settings_mode {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(())
        }
    }

    fn add_monitor(&mut self, path: MonitorPath, name: String) -> Result<()> {
        let (display_name, position, options) = {
            let mut config = self.config.lock_no_poison();
            let settings = config.monitor(&path);
            (
                settings.custom_name.clone().unwrap_or_else(|| name.clone()),
                settings.position.unwrap_or(i32::MAX),
                MonitorOptions::from(&*settings)
            )
        };
        info!("Found monitor: {} [{}]", name, display_name);
        self.flyout
            .register_monitor(display_name, path, position, options, &self.monitors)
    }

    fn brightness_read(&mut self, path: MonitorPath, value: u32, adopt: bool) -> Result<()> {
        // Not shown means the user is moving the slider and the reading is outdated
        let shown = self.flyout.report_brightness(&path, value)?;
        let changed = {
            // Remember the level, so it can be restored
            let mut config = self.config.lock_no_poison();
            let saved = config.monitor(&path).saved_brightness;
            let remember = config.restore_from_config && should_remember(saved, value, adopt, shown);
            if remember {
                config.monitor(&path).saved_brightness = Some(value);
                config.dirty = true;
            }
            remember
        };
        if changed {
            self.schedule_save();
        }
        if self.ready.insert(path) {
            self.sender.send_ignore(CustomEvent::ScheduleTick);
        }
        Ok(())
    }

    fn contrast_read(&mut self, path: MonitorPath, value: u32, adopt: bool) -> Result<()> {
        let shown = self.flyout.report_contrast(&path, value)?;
        let changed = {
            let mut config = self.config.lock_no_poison();
            let saved = config.monitor(&path).saved_contrast;
            let remember = config.restore_from_config && should_remember(saved, value, adopt, shown);
            if remember {
                config.monitor(&path).saved_contrast = Some(value);
                config.dirty = true;
            }
            remember
        };
        if changed {
            self.schedule_save();
        }
        Ok(())
    }

    /// Moves all monitors by `delta` percent, from the scroll wheel or a shortcut
    fn change_brightness(&mut self, delta: f32) -> Result<()> {
        // Precision touchpads scroll in tiny steps, so keep what doesn't add up to a percent yet
        let total = self.pending_delta + delta;
        let delta = total.trunc() as i32;
        self.pending_delta = total.fract();
        if delta == 0 {
            return Ok(());
        }
        match self.flyout.linked_target(delta) {
            Some(level) => {
                let levels: Vec<_> = self
                    .flyout
                    .monitor_paths()
                    .map(|p| (p.clone(), level))
                    .collect();
                self.set_levels(&levels)?;
            }
            None => self.flyout.change_brightness(delta)?
        }
        self.schedule_save();
        Ok(())
    }

    /// Moves monitors to a new level and shows it in the flyout
    fn set_levels(&mut self, levels: &[(MonitorPath, u32)]) -> Result<()> {
        for (path, level) in levels {
            self.monitors.set_brightness(path.clone(), *level);
            self.flyout.show_brightness(path, *level)?;
        }
        self.flyout.sync_all_displays()
    }

    fn turn_off_displays(&mut self) {
        self.flyout.close();
        let (action, off_value) = {
            let config = self.config.lock_no_poison();
            (config.sleep_action, config.ddc_power_off_value)
        };
        let monitors = self.monitors.clone();
        // Don't write to the monitors once they are asleep
        monitors.save_settings();
        std::thread::spawn(move || {
            // Let the click finish first, otherwise it wakes the screens again
            std::thread::sleep(Duration::from_secs(1));
            if action.uses_hardware() {
                monitors.power_off_all(off_value);
                std::thread::sleep(Duration::from_secs(1));
            }
            if action.uses_software() {
                turn_off_screens();
            }
        });
    }

    /// Pauses the schedule until `duration` has passed without another reason to wait
    fn hold_schedule(&mut self, duration: Duration) {
        self.schedule_hold = Some(Instant::now() + duration);
        self.schedule_timer.set(async move {
            Timer::after(duration + Duration::from_secs(1)).await;
            Some(CustomEvent::ScheduleTick)
        });
    }

    fn check_schedule(&mut self) -> Result<()> {
        let (day, minutes, seconds) = local_time();
        let held = self.schedule_hold.filter(|until| Instant::now() < *until);
        let (levels, empty) = {
            let config = self.config.lock_no_poison();
            let levels = match held {
                Some(_) => Vec::new(),
                None => {
                    let monitors = self
                        .flyout
                        .monitor_paths()
                        .filter(|p| self.ready.contains(*p));
                    self.scheduler
                        .due(&config.schedule, config.schedule_individual, day, minutes, monitors)
                }
            };
            (levels, config.schedule.is_empty())
        };
        if !levels.is_empty() {
            info!("Applying the {} adjustment", schedule::format_time(minutes));
            self.set_levels(&levels)?;
            // Unlinking shouldn't undo the schedule
            self.config.lock_no_poison().forget_unlinked_levels();
            self.schedule_save();
        }

        // Check again just after the next minute starts, or when the hold ends.
        // Without entries there is nothing to wait for, adding one holds the schedule.
        let wait = match held {
            Some(until) => Some(until.saturating_duration_since(Instant::now()) + Duration::from_millis(100)),
            None if empty => None,
            None => Some(Duration::from_secs(61 - seconds.min(60)))
        };
        match wait {
            Some(wait) => self.schedule_timer.set(async move {
                Timer::after(wait).await;
                Some(CustomEvent::ScheduleTick)
            }),
            None => self.schedule_timer.clear()
        }
        Ok(())
    }

    /// (Re)registers the shortcuts and the scroll wheel handler
    fn reinitialize_controls(&mut self) {
        // Everything is released first, so a shortcut can move from one action to the other
        self.scroll_callback = None;
        self.hotkey_inc = Box::pin(pending());
        self.hotkey_dec = Box::pin(pending());

        // Copied, so the lock isn't held while talking to Windows or the user
        let (scroll, hotkeys) = {
            let config = self.config.lock_no_poison();
            let scroll = config
                .icon_scroll_enabled
                .then_some(config.icon_scroll_step_size);
            let hotkeys = config.hotkeys_enabled.then_some((
                config.hotkey_step_size,
                config.brightness_increase_hotkey,
                config.brightness_decrease_hotkey
            ));
            (scroll, hotkeys)
        };
        let mut problems = Vec::new();

        if let Some(step) = scroll {
            let sender = self.sender.clone();
            match TrayIconScrollCallback::new(move |delta| sender.send_ignore(CustomEvent::ChangeGeneralBrightness(step * delta))) {
                Ok(callback) => self.scroll_callback = Some(callback),
                Err(err) => {
                    error!("{:?}", err);
                    problems.push(format!("Failed to enable icon scroll:\n{}", err.message()));
                }
            }
        }
        if let Some((step, increase, decrease)) = hotkeys {
            for (combo, delta, stream) in [(increase, step, &mut self.hotkey_inc), (decrease, -step, &mut self.hotkey_dec)] {
                match HotKey::register(combo) {
                    Ok(hotkey) => *stream = Box::pin(hotkey.map(move |_| CustomEvent::ChangeGeneralBrightness(delta))),
                    Err(err) => {
                        error!("{:?}", err);
                        problems.push(format!("Failed to register hotkey {}:\n{}", hotkey::describe(combo), err.message()));
                    }
                }
            }
        }

        if !problems.is_empty() {
            // The message box waits for the user, the app keeps running in the meantime
            std::thread::spawn(move || panic::show_box(h!("Rusty Twinkle Tray"), format_args!("{}", problems.join("\n\n"))));
        }
    }
}
