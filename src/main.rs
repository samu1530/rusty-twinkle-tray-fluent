#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autostart;
mod backend;
mod color;
mod config;
mod keys;
mod monitors;
mod mousehook;
pub mod runtime;
mod schedule;
mod storage;
mod theme;
mod ui;
mod utils;
mod views;
mod watchers;
mod windowing;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use log::LevelFilter;
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED};
use windows_ext::UI::Xaml::Hosting::WindowsXamlManager;

use crate::app::App;
use crate::backend::{MonitorController, MonitorFeatures};
use crate::config::Config;
use crate::monitors::MonitorPath;
pub use crate::utils::error::Result;
use crate::utils::extensions::MutexExt;
use crate::utils::{logger, panic};
use crate::windowing::event_loop;

include!("../assets/ids.rs");

#[derive(Debug, Clone)]
pub enum CustomEvent {
    Quit,
    Show,
    FocusLost,
    ThemeChange,
    ClickedOutside,
    Refresh,
    OpenSettings,
    CloseSettings,
    MonitorAdded { path: MonitorPath, name: String },
    MonitorRemoved { path: MonitorPath },
    MonitorRenamed { path: MonitorPath, name: String },
    BrightnessChanged { path: MonitorPath, value: u32, adopt: bool },
    /// The monitor didn't answer
    BrightnessUnavailable { path: MonitorPath },
    ContrastChanged { path: MonitorPath, value: u32, adopt: bool },
    VolumeChanged { path: MonitorPath, value: u32 },
    MonitorFeaturesChanged { path: MonitorPath, features: MonitorFeatures },
    /// Relative, in percent
    ChangeGeneralBrightness(f32),
    /// The "All Displays" slider was moved
    SetAllBrightness(u32),
    ToggleLinkedLevels,
    ColorsChanged,
    ScheduleEdited,
    /// Check whether a time of day adjustment is due
    ScheduleTick,
    Resumed,
    TogglePower(MonitorPath),
    TurnOffDisplays,
    /// Feature toggles or the monitor order changed
    SettingsChanged,
    /// A setting changed that nothing else has to react to
    ConfigChanged,
    SaveConfig,
    ReinitializeControls
}

/// The mutex stays until the process ends. Returns `false` if another copy of
/// the app already holds it.
fn is_only_instance() -> bool {
    // Creating can fail if an elevated copy owns the mutex
    let created = unsafe { CreateMutexW(None, false, w!("Local\\rusty-twinkle-tray")) }.is_ok();
    created && !unsafe { GetLastError() }.is_err_and(|err| err.code() == ERROR_ALREADY_EXISTS.to_hresult())
}

fn run() -> Result<()> {
    // For changing the autostart setting with an elevated instance
    if let Some(arg) = std::env::args()
        .skip_while(|arg| arg != "--config-autostart")
        .nth(1)
    {
        match arg.as_str() {
            "enable" => autostart::set_enabled(false, true)?,
            "disable" => autostart::set_enabled(false, false)?,
            _ => panic!("Invalid argument: {}", arg)
        }
        return Ok(());
    }
    let settings_mode = std::env::args().any(|arg| arg == "--settings-mode");

    // A second copy would add a second tray icon, and shortcuts that are already taken
    if !settings_mode && !is_only_instance() {
        panic::show_box(
            windows::core::h!("Rusty Twinkle Tray"),
            format_args!("Rusty Twinkle Tray is already running.\n\nTo start this copy instead, quit the running one from its tray icon first.")
        );
        return Ok(());
    }

    unsafe { RoInitialize(RO_INIT_SINGLETHREADED)? };

    let _xaml_manager = WindowsXamlManager::InitializeForCurrentThread()?;

    let config = Arc::new(Mutex::new(Config::restore()?));

    let (sender, receiver) = loole::unbounded();
    let controller = MonitorController::new(sender.clone(), config.clone());
    let mut app = App::new(config.clone(), controller.create_proxy(), sender, receiver, settings_mode)?;

    event_loop(app.run())?;

    // Waits for the monitors, which may still change the settings
    drop(controller);
    config.lock_no_poison().save_if_dirty()?;
    unsafe { RoUninitialize() }
    Ok(())
}

fn main() -> ExitCode {
    panic::set_hook();
    let level = std::env::args()
        .find_map(|arg| arg.strip_prefix("--log-level=").map(|level| level.parse().unwrap_or(LevelFilter::Warn)))
        .unwrap_or(LevelFilter::Warn);
    // A release build has no console, formatting every message for it would be wasted
    let console_level = if cfg!(debug_assertions) { LevelFilter::Trace } else { level };
    logger::init(console_level, level, level.max(LevelFilter::Info), storage::log_path());
    log::info!("Starting, version 6");

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            log::error!("{:?}", err);
            panic::show_msg(format_args!("{}\n at {}", err.message(), err.trace()));
            ExitCode::FAILURE
        }
    }
}
