//! The settings window: a sidebar and one page per topic

mod appearance;
mod general;
mod hotkeys;
mod monitors;
mod schedule;
mod widgets;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use log::warn;
use loole::Sender;
use windows::core::ComInterface;
use windows::UI::Color;
use windows_ext::IXamlSourceTransparency;
use windows_ext::UI::Xaml::Controls::{ContentControl, ListView, ScrollViewer};
use windows_ext::UI::Xaml::Media::SolidColorBrush;
use windows_ext::UI::Xaml::{ElementTheme, FrameworkElement, HorizontalAlignment, Window as XamlWindow};

use self::monitors::RenameBox;
use self::widgets::Store;
use crate::backend::MonitorFeatures;
use crate::config::Config;
use crate::monitors::{Monitor, MonitorPath};
use crate::ui::container::{Grid, GridSize, StackPanel};
use crate::ui::{fluent, NewType};
use crate::utils::extensions::ChannelExt;
use crate::windowing::{get_primary_work_area, Window, WindowBuilder};
use crate::{cloned, CustomEvent, Result, APP_ICON};

thread_local! {
    static TRANSPARENT_BACKGROUND: bool = XamlWindow::Current()
        .and_then(|w| w.cast::<IXamlSourceTransparency>())
        .and_then(|t| t.SetIsBackgroundTransparent(true))
        .map_err(|e| warn!("Failed to make XAML island background transparent: {e}"))
        .is_ok();
}

pub struct SettingsWindow {
    window: Window,
    mica: bool,
    content: Option<ContentControl>,
    background_brush: SolidColorBrush,
    /// The page selected in the sidebar
    selected_page: Arc<AtomicUsize>,
    store: Store,
    rename_boxes: Vec<RenameBox>,
    // The buttons inside these two refer back to them
    order_list: Option<ListView>,
    schedule_entries: Option<StackPanel>
}

impl SettingsWindow {
    pub fn new(sender: Sender<CustomEvent>, config: Arc<Mutex<Config>>, features: &BTreeMap<MonitorPath, MonitorFeatures>) -> Result<Self> {
        let mut mica = TRANSPARENT_BACKGROUND.with(|t| *t);

        let window = WindowBuilder::default()
            .with_size(900, 700)
            .with_title("Rusty Twinkle Tray Settings")
            .with_icon_resource(APP_ICON)
            .with_close_handler(cloned!([sender] move || sender.send_ignore(CustomEvent::CloseSettings)))
            .build()?;
        if mica {
            mica &= window
                .apply_mica_backdrop()
                .map_err(|e| warn!("Failed to set DWM system backdrop attribute: {e}"))
                .is_ok();
        }
        if mica {
            window
                .make_titlebar_transparent()
                .unwrap_or_else(|e| warn!("Failed to set DWM caption color attribute: {e}"));
        }

        let mut result = Self {
            window,
            mica,
            content: None,
            background_brush: SolidColorBrush::new()?,
            selected_page: Arc::new(AtomicUsize::new(0)),
            store: Store::new(config, sender),
            rename_boxes: Vec::new(),
            order_list: None,
            schedule_entries: None
        };
        result.build_gui(features)?;
        result
            .sync_theme()
            .unwrap_or_else(|e| warn!("Failed to sync theme: {e}"));
        result
            .center()
            .unwrap_or_else(|e| warn!("Failed to position settings window: {e}"));
        result.window.set_visible(true);

        Ok(result)
    }

    /// Recreates the controls, e.g. after the accent color changed
    pub fn rebuild(&mut self, features: &BTreeMap<MonitorPath, MonitorFeatures>) -> Result<()> {
        self.build_gui(features)?;
        self.sync_theme()
    }

    /// Controls that refer to each other are never freed, so take the buttons
    /// out of the containers they point back to
    fn release_controls(&mut self) {
        if let Some(list) = self.order_list.take() {
            list.Items()
                .and_then(|items| items.Clear())
                .unwrap_or_else(|e| warn!("Failed to clear the monitor list: {e}"));
        }
        if let Some(entries) = self.schedule_entries.take() {
            entries
                .clear_children()
                .unwrap_or_else(|e| warn!("Failed to clear the schedule: {e}"));
        }
    }

    /// Applies names that are still in a text box, for closing the window
    pub fn commit_renames(&self) -> Result<()> {
        for rename in &self.rename_boxes {
            rename.apply(&self.store)?;
        }
        Ok(())
    }

    /// Sizes the window in display independent pixels and centers it
    fn center(&self) -> Result<()> {
        let dpi = self.window.dpi();
        let area = get_primary_work_area()?;
        let (max_width, max_height) = (area.right - area.left, area.bottom - area.top);
        let width = ((920.0 * dpi) as i32).min(max_width);
        let height = ((700.0 * dpi) as i32).min(max_height);
        let position = (area.left + (max_width - width) / 2, area.top + (max_height - height) / 2);
        self.window
            .set_window_pos(None, Some(position), Some((width, height)), None);
        Ok(())
    }

    pub fn focus(&self) {
        self.window.bring_to_front();
    }

    pub fn sync_theme(&self) -> Result<()> {
        let theme = self
            .content
            .as_ref()
            .and_then(|c| c.cast::<FrameworkElement>().ok())
            .and_then(|c| c.ActualTheme().ok())
            .filter(|t| *t != ElementTheme::Default)
            .unwrap_or(ElementTheme::Light);

        let dark = theme == ElementTheme::Dark;
        let shade = if dark { 32 } else { 243 };
        self.background_brush
            .SetColor(Color { R: shade, G: shade, B: shade, A: 255 })?;
        if self.mica {
            self.window.enable_immersive_dark_mode(dark)?;
        }
        Ok(())
    }

    /// The connected monitors with their default names, in the order of the flyout
    fn connected_monitors(&self) -> Vec<(MonitorPath, String)> {
        let mut monitors = Monitor::find_all()
            .map_err(|e| warn!("Failed to enumerate monitors for settings: {e}"))
            .unwrap_or_default();
        // Unnamed monitors are integrated displays, which aren't controlled
        monitors.retain(|m| !m.name().is_empty());
        self.store.read(|config| {
            monitors.sort_by_key(|m| {
                config
                    .monitors
                    .get(m.path())
                    .and_then(|s| s.position)
                    .unwrap_or(i32::MAX)
            })
        });
        monitors
            .iter()
            .map(|m| (m.path().clone(), m.name().to_string()))
            .collect()
    }

    fn build_gui(&mut self, features: &BTreeMap<MonitorPath, MonitorFeatures>) -> Result<()> {
        let monitors = self.connected_monitors();
        self.release_controls();
        let store = &self.store;

        let monitor_pages = monitors::pages(store, &monitors, features)?;
        let (time_page, schedule_entries) = schedule::page(store, &monitors)?;
        let pages = [
            ('\u{E713}', "General", general::page(store, self.window.hwnd())?),
            ('\u{E7F4}', "Monitors", monitor_pages.monitors),
            ('\u{E9E9}', "Monitor Features", monitor_pages.features),
            ('\u{E823}', "Time of Day", time_page),
            ('\u{E790}', "Appearance", appearance::page(store)?),
            ('\u{E765}', "Hotkeys", hotkeys::page(store)?)
        ];

        let page_host = StackPanel::vertical()?.with_padding((16.0, 8.0, 28.0, 32.0))?;
        let mut markers = Vec::new();
        let selected = self.selected_page.load(Ordering::SeqCst);
        for (index, (_, _, page)) in pages.iter().enumerate() {
            fluent::set_visible(page, index == selected)?;
            page_host.add_child(page)?;

            let active = fluent::decoration(fluent::NAV_ACTIVE)?;
            let pill = fluent::decoration(fluent::NAV_PILL)?;
            fluent::set_visible(&active, index == selected)?;
            fluent::set_visible(&pill, index == selected)?;
            markers.push((page.clone(), active, pill));
        }

        let sidebar = StackPanel::vertical()?
            .with_spacing(4.0)?
            .with_padding((10.0, 16.0, 6.0, 16.0))?;
        for (index, (glyph, label, _)) in pages.iter().enumerate() {
            let content = StackPanel::horizontal()?
                .with_spacing(12.0)?
                .with_child(&fluent::icon(*glyph, 16.0)?)?
                .with_child(&fluent::text(label, 13.5)?)?;
            let selected_page = self.selected_page.clone();
            let button = fluent::button(
                content.as_inner(),
                None,
                cloned!([markers] move || {
                    selected_page.store(index, Ordering::SeqCst);
                    for (i, (page, active, pill)) in markers.iter().enumerate() {
                        fluent::set_visible(page, i == index)?;
                        fluent::set_visible(active, i == index)?;
                        fluent::set_visible(pill, i == index)?;
                    }
                    Ok(())
                })
            )?;
            button.SetHorizontalAlignment(HorizontalAlignment::Stretch)?;
            button.SetHorizontalContentAlignment(HorizontalAlignment::Left)?;

            let (_, active, pill) = &markers[index];
            sidebar.add_child(
                &Grid::new()?
                    .with_child(active, 0, 0)?
                    .with_child(&button, 0, 0)?
                    .with_child(pill, 0, 0)?
            )?;
        }

        let scroll = ScrollViewer::new()?;
        scroll.SetContent(page_host.as_inner())?;

        let layout = Grid::new()?
            .with_column_widths([GridSize::Pixel(210.0), GridSize::Fraction(1.0)])?
            .with_child(&sidebar, 0, 0)?
            .with_child(&scroll, 0, 1)?;
        let layout = match self.mica {
            true => layout,
            false => layout.with_background(&self.background_brush)?
        };

        let root = fluent::settings_root()?;
        root.SetContent(layout.as_inner())?;

        self.window.set_content(&root)?;
        self.content = Some(root);
        self.rename_boxes = monitor_pages.rename_boxes;
        self.order_list = monitor_pages.order_list;
        self.schedule_entries = Some(schedule_entries);
        Ok(())
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.release_controls();
    }
}
