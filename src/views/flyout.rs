use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, warn};
use loole::Sender;
use windows::core::{h, IInspectable};
use windows::Foundation::Size;
use windows_ext::UI::Xaml::Controls::{Button, Control, TextBlock as XamlTextBlock};
use windows_ext::UI::Xaml::Controls::Primitives::FlyoutPlacementMode;
use windows_ext::UI::Xaml::Media::{AcrylicBackgroundSource, AcrylicBrush};
use windows_ext::UI::Xaml::{TextAlignment, Thickness, VerticalAlignment};

use crate::backend::{MonitorControllerProxy, MonitorFeatures};
use crate::config::Config;
use crate::monitors::MonitorPath;
use crate::theme::ColorSet;
use crate::ui::container::{Grid, GridSize, StackPanel};
use crate::ui::controls::{Flyout, Slider, TextBlock};
use crate::ui::{fluent, FontWeight, NewType};
use crate::utils::extensions::{ChannelExt, MutexExt};
use crate::utils::ordered_map::{OrderedMap, SortKeyExtract};
use crate::windowing::{Window, WindowBuilder, WindowLevel};
use crate::{cloned, hformat, log_assert, CustomEvent, Result};

pub struct ProxyWindow {
    window: Window,
    content: TextBlock
}

impl ProxyWindow {
    pub fn new() -> Result<Self> {
        let window = WindowBuilder::default()
            .with_position(0, 0)
            .with_size(10, 10)
            .with_hidden(true)
            .build()?;
        let content = TextBlock::with_text("This should be invisible!")?;
        window.set_content(&content)?;
        Ok(Self { window, content })
    }

    pub fn activate(&self) -> bool {
        self.window
            .set_window_pos(Some(WindowLevel::AlwaysOnTop), Some((0, 0)), None, Some(true));
        self.window.focus();
        self.window.set_foreground()
    }

    pub fn deactivate(&self) {
        self.window.set_window_pos(None, None, None, Some(false))
    }

    pub fn dpi(&self) -> f32 {
        self.window.dpi()
    }
}

pub struct BrightnessFlyout {
    flyout: Flyout,
    background: AcrylicBrush,
    container: StackPanel,
    link: Grid,
    link_marker: StackPanel,
    turn_off_button: Button,

    sender: Sender<CustomEvent>,
    monitor_panel: StackPanel,
    monitor_controls: OrderedMap<MonitorPath, MonitorEntry>,
    all_displays: AllDisplays,
    linked: bool
}

impl BrightnessFlyout {
    const WIDTH: f64 = 400.0;

    pub fn new(sender: Sender<CustomEvent>, colors: &ColorSet, config: &Config) -> Result<Self> {
        let action = |glyph, tooltip, event: CustomEvent| {
            let icon = fluent::icon(glyph, 20.0)?;
            fluent::button(
                &icon,
                Some(tooltip),
                cloned!([sender] move || {
                    sender.send_ignore(event.clone());
                    Ok(())
                })
            )
        };
        let link_button = action('\u{E71B}', "Link levels", CustomEvent::ToggleLinkedLevels)?;
        let refresh_button = action('\u{E72C}', "Refresh", CustomEvent::Refresh)?;
        let turn_off_button = action('\u{F71D}', "Turn off displays", CustomEvent::TurnOffDisplays)?;
        fluent::set_visible(&turn_off_button, config.sleep_button_enabled)?;
        let settings = action('\u{E713}', "Settings", CustomEvent::OpenSettings)?;

        // A line under the link button shows that linking is active
        let link_marker = StackPanel::vertical()?.with_child(&fluent::decoration(fluent::UNDERLINE)?)?;
        link_marker
            .as_inner()
            .SetVerticalAlignment(VerticalAlignment::Bottom)?;
        let link = Grid::new()?
            .with_child(&link_button, 0, 0)?
            .with_child(&link_marker, 0, 0)?;

        // Like Twinkle Tray, the title and buttons sit at the bottom
        let bottom_bar = Grid::new()?
            .with_column_widths([GridSize::Fraction(1.0), GridSize::Auto])?
            .with_child(
                &TextBlock::with_text("Adjust Brightness")?
                    .with_font_size(15.0)?
                    .with_vertical_alignment(VerticalAlignment::Center)?,
                0,
                0
            )?
            .with_child(
                &StackPanel::horizontal()?
                    .with_spacing(6.0)?
                    .with_child(&refresh_button)?
                    .with_child(&link)?
                    .with_child(&turn_off_button)?
                    .with_child(&settings)?,
                0,
                1
            )?;

        let monitor_panel = StackPanel::vertical()?
            .with_spacing(20.0)?
            .with_padding((20.0, 14.0))?;

        let container = StackPanel::vertical()?
            .with_theme(colors.theme)?
            .with_width(Self::WIDTH)?
            .with_child(&monitor_panel)?
            .with_child(&fluent::surface(fluent::BOTTOM_BAR, &bottom_bar)?)?;

        let background = {
            let brush = AcrylicBrush::new()?;
            brush.SetBackgroundSource(AcrylicBackgroundSource::HostBackdrop)?;
            brush.SetFallbackColor(colors.fallback)?;
            brush.SetTintColor(colors.tint)?;
            brush.SetTintOpacity(colors.opacity)?;
            brush
        };

        let flyout = Flyout::new(&container)?
            .with_style(|style| {
                style
                    .with_setter(&Control::BackgroundProperty()?, &background)?
                    .with_setter(&Control::CornerRadiusProperty()?, &IInspectable::try_from(h!("10.0"))?)?
                    .with_setter(&Control::PaddingProperty()?, &IInspectable::try_from(h!("0.0"))?)
            })?
            .with_closed_handler(cloned!([sender] move || {
                sender.filter_send_ignore(Some(CustomEvent::FocusLost));
                Ok(())
            }))?;

        let all_displays = AllDisplays::create(sender.clone())?;

        let result = Self {
            flyout,
            background,
            container,
            link,
            link_marker,
            turn_off_button,
            sender,
            monitor_panel,
            monitor_controls: OrderedMap::new(),
            all_displays,
            linked: config.linked_levels
        };
        result.update_layout()?;
        Ok(result)
    }

    pub fn update_theme(&self, colors: &ColorSet) -> Result<()> {
        self.container.set_theme(colors.theme)?;
        self.background.SetFallbackColor(colors.fallback)?;
        self.background.SetTintColor(colors.tint)?;
        self.background.SetTintOpacity(colors.opacity)?;
        Ok(())
    }

    /// Applies a changed accent color to the existing controls
    pub fn restyle(&self) -> Result<()> {
        for row in self
            .monitor_controls
            .values()
            .flat_map(MonitorEntry::rows)
            .chain(Some(&self.all_displays.row))
        {
            fluent::style_slider(row.slider.as_inner())?;
        }
        self.link_marker.clear_children()?;
        self.link_marker
            .add_child(&fluent::decoration(fluent::UNDERLINE)?)
    }

    pub fn is_open(&self) -> bool {
        self.flyout
            .is_open()
            .map_err(|e| warn!("Failed to check if flyout is open: {}", e))
            .unwrap_or(false)
    }

    pub fn close(&self) {
        self.flyout
            .close()
            .unwrap_or_else(|e| warn!("Failed to close flyout: {}", e));
    }

    pub fn show(&self, proxy_window: &ProxyWindow, x: f32, y: f32) {
        self.flyout
            .show_at(&proxy_window.content, x, y, FlyoutPlacementMode::LeftEdgeAlignedBottom)
            .unwrap_or_else(|e| warn!("Failed to show flyout: {}", e));
    }

    pub fn size(&self) -> Size {
        self.container.measure().unwrap_or_else(|e| {
            debug!("Failed to get measured size of flyout: {}", e);
            // Make a guess
            Size {
                Width: Self::WIDTH as f32,
                Height: 62.0 + 86.0 * self.monitor_controls.len() as f32
            }
        })
    }

    /// Whether a single slider currently stands in for all monitors
    fn is_linked(&self) -> bool {
        self.linked && self.monitor_controls.len() > 1
    }

    fn repopulate_monitor_list(&self) -> Result<()> {
        self.monitor_panel.clear_children()?;
        if self.is_linked() {
            self.monitor_panel.add_child(&self.all_displays.ui)?;
        } else {
            for monitor in self.monitor_controls.values() {
                self.monitor_panel.add_child(monitor.ui())?;
            }
        }
        Ok(())
    }

    /// Shows or hides the optional controls. As soon as one monitor has a
    /// second slider, every slider gets an icon to tell them apart.
    fn update_layout(&self) -> Result<()> {
        let extended = self
            .monitor_controls
            .values()
            .any(|e| e.shows_contrast() || e.shows_volume());
        for entry in self.monitor_controls.values() {
            entry.update_layout(extended)?;
        }
        self.all_displays.row.show_icon(false)?;
        fluent::set_visible(&self.link, self.monitor_controls.len() > 1)?;
        fluent::set_visible(&self.link_marker, self.linked)?;
        Ok(())
    }

    /// The "All Displays" slider shows the level of the topmost monitor
    pub fn sync_all_displays(&self) -> Result<()> {
        match self
            .monitor_controls
            .values()
            .find_map(|m| m.brightness.value())
        {
            Some(level) => self.all_displays.row.show(level),
            None => Ok(())
        }
    }

    pub fn set_linked(&mut self, linked: bool) -> Result<()> {
        self.linked = linked;
        self.sync_all_displays()?;
        self.repopulate_monitor_list()?;
        self.update_layout()
    }

    pub fn register_monitor(
        &mut self, name: String, path: MonitorPath, position: i32, options: MonitorOptions, monitors: &MonitorControllerProxy
    ) -> Result<()> {
        let entry = MonitorEntry::create(name, path.clone(), position, options, monitors, self.sender.clone())?;
        log_assert!(self
            .monitor_controls
            .insert(path, entry)
            .is_none());
        self.repopulate_monitor_list()?;
        self.update_layout()?;
        Ok(())
    }

    pub fn unregister_monitor(&mut self, path: &MonitorPath) -> Result<()> {
        log_assert!(self.monitor_controls.remove(path).is_some());
        self.repopulate_monitor_list()?;
        self.sync_all_displays()?;
        self.update_layout()?;
        Ok(())
    }

    pub fn monitor_paths(&self) -> impl Iterator<Item = &MonitorPath> {
        self.monitor_controls.keys()
    }

    /// The monitors in the order they are shown, and their brightness if it is known
    pub fn levels(&self) -> Vec<(MonitorPath, Option<u32>)> {
        self.monitor_controls
            .keys()
            .cloned()
            .zip(self.monitor_controls.values().map(|entry| entry.brightness.value()))
            .collect()
    }

    pub fn rename_monitor(&self, path: &MonitorPath, name: String) -> Result<()> {
        match self.monitor_controls.get(path) {
            None => warn!("Monitor is not registered: {:?}", path),
            Some(entry) => entry.set_name(&name)?
        }
        Ok(())
    }

    /// Applies the feature toggles and monitor order after a settings change
    pub fn apply_settings(&mut self, config: &Config) -> Result<()> {
        fluent::set_visible(&self.turn_off_button, config.sleep_button_enabled)?;
        self.monitor_controls.update_all(|path, entry| {
            let settings = config.monitors.get(path);
            entry.options = settings.map(MonitorOptions::from).unwrap_or_default();
            entry.position = settings.and_then(|s| s.position).unwrap_or(i32::MAX);
        });
        self.repopulate_monitor_list()?;
        self.sync_all_displays()?;
        self.update_layout()
    }

    pub fn update_features(&mut self, path: &MonitorPath, features: MonitorFeatures) -> Result<()> {
        self.monitor_controls.update_all(|p, entry| {
            if p == path {
                entry.features = features;
            }
        });
        self.update_layout()
    }

    /// Displays a level without sending it to the monitor
    pub fn show_brightness(&self, path: &MonitorPath, value: u32) -> Result<()> {
        match self.monitor_controls.get(path) {
            None => warn!("Monitor is not registered: {:?}", path),
            Some(entry) => entry.brightness.set(value)?
        }
        Ok(())
    }

    /// A brightness read from a monitor. Returns whether it is shown now.
    pub fn report_brightness(&self, path: &MonitorPath, value: u32) -> Result<bool> {
        if self.is_linked() && self.all_displays.row.in_use() {
            return Ok(false);
        }
        let shown = match self.monitor_controls.get(path) {
            None => {
                warn!("Monitor is not registered: {:?}", path);
                false
            }
            Some(entry) => entry.brightness.report(value)?
        };
        self.sync_all_displays()?;
        Ok(shown)
    }

    /// The monitor could not be read, so the level that is shown may be wrong
    pub fn report_unavailable(&self, path: &MonitorPath) -> Result<()> {
        match self.monitor_controls.get(path) {
            None => {
                warn!("Monitor is not registered: {:?}", path);
                Ok(())
            }
            Some(entry) => entry.brightness.show_unavailable()
        }
    }

    pub fn report_contrast(&self, path: &MonitorPath, value: u32) -> Result<bool> {
        match self.monitor_controls.get(path) {
            None => {
                warn!("Monitor is not registered: {:?}", path);
                Ok(false)
            }
            Some(entry) => entry.contrast.report(value)
        }
    }

    pub fn report_volume(&self, path: &MonitorPath, value: u32) -> Result<()> {
        match self.monitor_controls.get(path) {
            None => warn!("Monitor is not registered: {:?}", path),
            Some(entry) => {
                entry.volume.report(value)?;
            }
        }
        Ok(())
    }

    /// With linked levels, the level all monitors should move to after a
    /// relative change. `None` if the monitors aren't linked, or their level
    /// isn't known yet.
    pub fn linked_target(&self, delta: i32) -> Option<u32> {
        let level = self.all_displays.row.value().filter(|_| self.is_linked())?;
        Some((level as i32 + delta).clamp(0, 100) as u32)
    }

    pub fn change_brightness(&self, delta: i32) -> Result<()> {
        for entry in self.monitor_controls.values() {
            entry.change_brightness(delta)?;
        }
        Ok(())
    }
}

/// The optional controls the user enabled for a monitor
#[derive(Debug, Default, Copy, Clone)]
pub struct MonitorOptions {
    pub show_contrast: bool,
    pub show_volume: bool,
    pub show_power_button: bool
}

impl From<&crate::config::MonitorSettings> for MonitorOptions {
    fn from(settings: &crate::config::MonitorSettings) -> Self {
        Self {
            show_contrast: settings.show_contrast,
            show_volume: settings.show_volume,
            show_power_button: settings.show_power_button
        }
    }
}

/// Nothing has been read from the monitor and the user hasn't moved the slider
const UNKNOWN: u32 = u32::MAX;
/// A slider belongs to the user for this long after their last change
const SLIDER_IN_USE: Duration = Duration::from_secs(1);

/// `[icon] ---o------ 50`
struct SliderRow {
    ui: Grid,
    icon: windows_ext::UI::Xaml::Controls::FontIcon,
    slider: Slider,
    label: XamlTextBlock,
    /// The value of the slider, or `UNKNOWN`. Tells changes made by the user
    /// apart from values we put there.
    shown: Arc<AtomicU32>,
    /// When the user last changed the value
    touched: Arc<Mutex<Option<Instant>>>
}

impl SliderRow {
    fn create<F>(glyph: char, mut on_user_change: F) -> Result<Self>
    where
        F: FnMut(u32) + Send + 'static
    {
        let icon = fluent::icon(glyph, 20.0)?;
        fluent::set_margin(&icon, 0.0, 0.0, 14.0, 0.0)?;
        fluent::set_visible(&icon, false)?;

        let label = fluent::text("0", 20.0)?;
        label.SetTextAlignment(TextAlignment::Center)?;
        label.SetFontWeight(FontWeight::Medium.into())?;
        // The gap to the slider
        fluent::set_margin(&label, 8.0, 0.0, 0.0, 0.0)?;

        let shown = Arc::new(AtomicU32::new(UNKNOWN));
        let touched = Arc::new(Mutex::new(None));
        let slider = Slider::new()?
            .with_vertical_alignment(VerticalAlignment::Center)?
            .with_value(0.0)?
            .with_mouse_scrollable()?
            .with_value_changed_handler(cloned!([label, shown, touched] move |args| {
                let new = args.NewValue()? as u32;
                label.SetText(&hformat!("{}", new))?;
                if shown.swap(new, Ordering::SeqCst) != new {
                    *touched.lock_no_poison() = Some(Instant::now());
                    on_user_change(new);
                }
                Ok(())
            }))?;
        fluent::style_slider(slider.as_inner())?;

        let ui = Grid::new()?
            .with_column_widths([GridSize::Auto, GridSize::Fraction(1.0), GridSize::Pixel(48.0)])?
            .with_column_spacing(0.0)?
            .with_child(&icon, 0, 0)?
            .with_child(&slider, 0, 1)?
            .with_child(&label, 0, 2)?;

        Ok(Self { ui, icon, slider, label, shown, touched })
    }

    /// Displays a value without reporting it as a change
    fn show(&self, value: u32) -> Result<()> {
        let value = value.min(100);
        self.shown.store(value, Ordering::SeqCst);
        self.label.SetText(&hformat!("{}", value))?;
        self.slider.set_value(value as f64)
    }

    /// Shows that the value of the monitor isn't known
    fn show_unavailable(&self) -> Result<()> {
        if !self.in_use() {
            self.label.SetText(h!("?"))?;
        }
        Ok(())
    }

    fn in_use(&self) -> bool {
        self.touched
            .lock_no_poison()
            .is_some_and(|at| at.elapsed() < SLIDER_IN_USE)
    }

    /// Displays a value read from the monitor, unless the user is moving the
    /// slider right now. An old reading would pull it back.
    ///
    /// Returns whether the value was taken.
    fn report(&self, value: u32) -> Result<bool> {
        if self.in_use() {
            return Ok(false);
        }
        self.show(value)?;
        Ok(true)
    }

    /// Displays a value the app is about to send to the monitor
    fn set(&self, value: u32) -> Result<()> {
        *self.touched.lock_no_poison() = Some(Instant::now());
        self.show(value)
    }

    fn value(&self) -> Option<u32> {
        Some(self.shown.load(Ordering::SeqCst)).filter(|v| *v != UNKNOWN)
    }

    fn show_icon(&self, visible: bool) -> Result<()> {
        fluent::set_visible(&self.icon, visible)
    }
}

/// The monitor icon and name
fn title_row(name: &XamlTextBlock) -> Result<Grid> {
    fluent::set_margin(name, 8.0, 0.0, 8.0, 0.0)?;
    Grid::new()?
        .with_column_widths([GridSize::Auto, GridSize::Fraction(1.0), GridSize::Auto])?
        .with_child(&fluent::icon('\u{E7F4}', 20.0)?, 0, 0)?
        .with_child(name, 0, 1)
}

/// Shown instead of the individual monitors while they're linked
struct AllDisplays {
    ui: StackPanel,
    row: SliderRow
}

impl AllDisplays {
    fn create(sender: Sender<CustomEvent>) -> Result<Self> {
        let row = SliderRow::create('\u{E706}', move |value| sender.send_ignore(CustomEvent::SetAllBrightness(value)))?;
        let ui = StackPanel::vertical()?
            .with_spacing(4.0)?
            .with_child(&title_row(&fluent::text("All Displays", 20.0)?)?)?
            .with_child(&row.ui)?;
        Ok(Self { ui, row })
    }
}

struct MonitorEntry {
    position: i32,
    options: MonitorOptions,
    features: MonitorFeatures,
    ui: StackPanel,
    name_label: XamlTextBlock,
    power_button: Button,
    power_label: XamlTextBlock,
    brightness: SliderRow,
    contrast: SliderRow,
    volume: SliderRow
}

impl MonitorEntry {
    pub fn create(
        name: String, path: MonitorPath, position: i32, options: MonitorOptions, monitors: &MonitorControllerProxy,
        sender: Sender<CustomEvent>
    ) -> Result<Self> {
        let name_label = fluent::text(&name, 20.0)?;

        let power_label = fluent::text("Power off", 14.0)?;
        let power_content = StackPanel::horizontal()?
            .with_spacing(6.0)?
            .with_child(&fluent::icon('\u{E7E8}', 14.0)?)?
            .with_child(&power_label)?;
        power_content.as_inner().SetOpacity(0.65)?;
        let power_button = fluent::button(
            power_content.as_inner(),
            None,
            cloned!([sender, path] move || {
                sender.send_ignore(CustomEvent::TogglePower(path.clone()));
                Ok(())
            })
        )?;
        power_button.SetPadding(Thickness {
            Left: 8.0,
            Top: 1.0,
            Right: 8.0,
            Bottom: 1.0
        })?;
        fluent::set_visible(&power_button, false)?;

        let proxy = monitors.clone();
        let brightness = SliderRow::create('\u{E706}', cloned!([path] move |value| proxy.set_brightness(path.clone(), value)))?;
        let proxy = monitors.clone();
        let contrast = SliderRow::create('\u{E793}', cloned!([path] move |value| proxy.set_contrast(path.clone(), value)))?;
        let proxy = monitors.clone();
        let volume = SliderRow::create('\u{E767}', move |value| proxy.set_volume(path.clone(), value))?;
        fluent::set_visible(&contrast.ui, false)?;
        fluent::set_visible(&volume.ui, false)?;

        let ui = StackPanel::vertical()?
            .with_spacing(4.0)?
            .with_child(&title_row(&name_label)?.with_child(&power_button, 0, 2)?)?
            .with_child(&brightness.ui)?
            .with_child(&contrast.ui)?
            .with_child(&volume.ui)?;

        Ok(Self {
            position,
            options,
            features: MonitorFeatures::default(),
            ui,
            name_label,
            power_button,
            power_label,
            brightness,
            contrast,
            volume
        })
    }

    pub fn set_name(&self, name: &str) -> Result<()> {
        self.name_label.SetText(&name.into())?;
        Ok(())
    }

    fn rows(&self) -> [&SliderRow; 3] {
        [&self.brightness, &self.contrast, &self.volume]
    }

    fn shows_contrast(&self) -> bool {
        self.options.show_contrast && self.features.contrast == Some(true)
    }

    fn shows_volume(&self) -> bool {
        self.options.show_volume && self.features.volume == Some(true)
    }

    fn update_layout(&self, extended: bool) -> Result<()> {
        fluent::set_visible(&self.contrast.ui, self.shows_contrast())?;
        fluent::set_visible(&self.volume.ui, self.shows_volume())?;
        fluent::set_visible(&self.power_button, self.options.show_power_button && self.features.power == Some(true))?;
        let power_text = if self.features.powered_off { "Power on" } else { "Power off" };
        self.power_label.SetText(&power_text.into())?;
        for row in self.rows() {
            row.show_icon(extended)?;
        }
        Ok(())
    }

    pub fn change_brightness(&self, delta: i32) -> Result<()> {
        // Relative to what? Until the level is known, there is nothing to change
        if self.brightness.value().is_none() {
            return Ok(());
        }
        let slider = &self.brightness.slider;
        slider.set_value(slider.get_value()? + delta as f64)
    }

    pub fn ui(&self) -> &StackPanel {
        &self.ui
    }
}

impl SortKeyExtract for MonitorEntry {
    type Key = i32;

    fn sort_key(&self) -> i32 {
        self.position
    }
}
