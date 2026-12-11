//! Order, names and optional controls of the monitors

use std::collections::BTreeMap;

use windows::core::{ComInterface, HSTRING};
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows_ext::UI::Xaml::Controls::{ListView, ListViewBase, ListViewSelectionMode, TextBlock, TextBox};
use windows_ext::UI::Xaml::{FrameworkElement, HorizontalAlignment, RoutedEventHandler};

use super::widgets::{add_card, dropdown, page, row, section_title, toggle, Store};
use crate::backend::MonitorFeatures;
use crate::config::{MonitorSettings, SleepAction, POWER_OFF_VALUES};
use crate::monitors::MonitorPath;
use crate::ui::container::{Grid, GridSize, StackPanel};
use crate::ui::controls::ToggleSwitch;
use crate::ui::{fluent, NewType};
use crate::utils::error::{TracedResultEx, WinOptionExt};
use crate::{cloned, CustomEvent, Result};

pub struct MonitorPages {
    pub monitors: StackPanel,
    pub features: StackPanel,
    pub rename_boxes: Vec<RenameBox>,
    pub order_list: Option<ListView>
}

/// A text box and the monitor it names
#[derive(Clone)]
pub struct RenameBox {
    path: MonitorPath,
    default_name: String,
    input: TextBox
}

impl RenameBox {
    /// Stores what is in the box. Returns the name to show, if it changed.
    pub fn apply(&self, store: &Store) -> Result<Option<String>> {
        apply_name(store, &self.path, &self.default_name, &self.input)
    }
}

fn apply_name(store: &Store, path: &MonitorPath, default_name: &str, input: &TextBox) -> Result<Option<String>> {
    let text = input.Text()?.to_string();
    let trimmed = text.trim();
    let new_name = (!trimmed.is_empty()).then(|| trimmed.to_string());
    let unchanged = store.read(|c| c.monitors.get(path).and_then(|s| s.custom_name.as_ref()) == new_name.as_ref());
    if unchanged {
        return Ok(None);
    }
    let name = new_name.clone().unwrap_or_else(|| default_name.to_string());
    let event = CustomEvent::MonitorRenamed {
        path: path.clone(),
        name: name.clone()
    };
    store.change(event, |c| c.monitor(path).custom_name = new_name);
    Ok(Some(name))
}

/// The name the user gave a monitor, or its default one
fn display_name(store: &Store, path: &MonitorPath, default_name: &str) -> String {
    store
        .read(|c| c.monitors.get(path).and_then(|s| s.custom_name.clone()))
        .unwrap_or_else(|| default_name.to_string())
}

pub fn pages(store: &Store, monitors: &[(MonitorPath, String)], features: &BTreeMap<MonitorPath, MonitorFeatures>) -> Result<MonitorPages> {
    let monitors_page = page("Monitors")?;
    let feature_page = page("Monitor Features")?;
    add_sleep_settings(store, &feature_page)?;

    // Updated when a monitor is renamed
    let mut titles = Vec::new();
    for (path, default_name) in monitors {
        let title = section_title(&display_name(store, path, default_name))?;
        feature_page.add_child(&title)?;
        titles.push((path.clone(), title));
        add_feature_cards(store, &feature_page, path, features.get(path).copied().unwrap_or_default())?;
    }

    let mut rename_boxes = Vec::new();
    let mut order_list = None;
    if monitors.is_empty() {
        feature_page.add_child(&fluent::text("No compatible monitors detected.", 14.0)?)?;
        monitors_page.add_child(&fluent::text("No compatible monitors detected.", 14.0)?)?;
    } else {
        let list = add_order_list(store, &monitors_page, monitors)?;

        let rename = StackPanel::vertical()?
            .with_spacing(8.0)?
            .with_child(&fluent::text("Rename monitors", 14.0)?)?
            .with_child(&fluent::caption("Leave a field empty to use the default name.")?)?;
        for (path, default_name) in monitors {
            let rename_box = rename_box(store, path, default_name, &list, monitors, &titles)?;
            rename.add_child(&rename_box.input)?;
            rename_boxes.push(rename_box);
        }
        add_card(&monitors_page, &rename)?;
        order_list = Some(list);
    }

    Ok(MonitorPages {
        monitors: monitors_page,
        features: feature_page,
        rename_boxes,
        order_list
    })
}

fn rename_box(
    store: &Store, path: &MonitorPath, default_name: &str, order_list: &ListView, monitors: &[(MonitorPath, String)],
    titles: &[(MonitorPath, TextBlock)]
) -> Result<RenameBox> {
    let input = TextBox::new()?;
    input.SetPlaceholderText(&HSTRING::from(default_name))?;
    if let Some(name) = store.read(|c| c.monitors.get(path).and_then(|s| s.custom_name.clone())) {
        input.SetText(&HSTRING::from(name.as_str()))?;
    }
    input.SetWidth(300.0)?;
    input.SetHorizontalAlignment(HorizontalAlignment::Left)?;

    let (monitors, titles, default) = (monitors.to_vec(), titles.to_vec(), default_name.to_string());
    input.LostFocus(&RoutedEventHandler::new(cloned!([store, path, order_list] move |this, _| {
        // Taken from the event, capturing the box in its own handler would leak it
        let input = this.some()?.cast::<TextBox>()?;
        if let Some(name) = apply_name(&store, &path, &default, &input).to_win_result()? {
            // Keep the other places showing this name up to date
            for (_, title) in titles.iter().filter(|(p, _)| *p == path) {
                title.SetText(&HSTRING::from(name.as_str()))?;
            }
            read_order(&order_list, &monitors)
                .and_then(|order| fill_order_list(&order_list, &order, &store))
                .to_win_result()?;
        }
        Ok(())
    })))?;

    Ok(RenameBox {
        path: path.clone(),
        default_name: default_name.to_string(),
        input
    })
}

fn add_sleep_settings(store: &Store, page: &StackPanel) -> Result<()> {
    let (enabled, action, off_value) = store.read(|c| (c.sleep_button_enabled, c.sleep_action, c.ddc_power_off_value));

    let button = toggle(enabled, cloned!([store] move |ts| {
        let enabled = ts.get_state()?;
        store.change(CustomEvent::SettingsChanged, |c| c.sleep_button_enabled = enabled);
        Ok(())
    }))?;
    add_card(page, &row("\"Turn off displays\" button", Some("Show a button in the flyout that turns off all displays"), &button)?)?;

    let selected = SleepAction::ALL.iter().position(|a| *a == action).unwrap_or(0);
    let action = dropdown(&["Software (default)", "Hardware (DDC/CI)", "Both"], selected, cloned!([store] move |index| {
        if let Some(action) = SleepAction::ALL.get(index) {
            store.change(CustomEvent::ConfigChanged, |c| c.sleep_action = *action);
        }
    }))?;
    add_card(page, &row("Turn off displays action", Some("Software blacks the screens until you use the mouse or keyboard. Hardware powers the monitors off."), &action)?)?;

    let selected = POWER_OFF_VALUES.iter().position(|v| *v == off_value).unwrap_or(1);
    let power_value = dropdown(&["Standby (4)", "Power off (5)", "Both (4 and 5)"], selected, cloned!([store] move |index| {
        if let Some(value) = POWER_OFF_VALUES.get(index) {
            store.change(CustomEvent::ConfigChanged, |c| c.ddc_power_off_value = *value);
        }
    }))?;
    add_card(page, &row("Hardware power signal", Some("Warning: some monitors can only be woken with their own power button."), &power_value)?)
}

/// A switch for one of the optional controls of a monitor
fn feature_toggle(
    store: &Store, path: &MonitorPath, state: bool, set: fn(&mut MonitorSettings, bool)
) -> Result<ToggleSwitch> {
    toggle(state, cloned!([store, path] move |ts| {
        let enabled = ts.get_state()?;
        store.change(CustomEvent::SettingsChanged, |c| set(c.monitor(&path), enabled));
        Ok(())
    }))
}

fn add_feature_cards(store: &Store, page: &StackPanel, path: &MonitorPath, support: MonitorFeatures) -> Result<()> {
    let (show_contrast, show_volume, show_power) = store.read(|c| {
        c.monitors
            .get(path)
            .map_or((false, false, false), |s| (s.show_contrast, s.show_volume, s.show_power_button))
    });

    // A control the monitor doesn't support can only be switched off
    let add = |title, toggle: ToggleSwitch, state: bool, supported: Option<bool>, note, missing| -> Result<()> {
        let note = match supported {
            Some(false) => {
                toggle.set_enabled(state)?;
                missing
            }
            _ => note
        };
        add_card(page, &row(title, Some(note), &toggle)?)
    };

    let contrast = feature_toggle(store, path, show_contrast, |s, enabled| {
        s.show_contrast = enabled;
        if !enabled {
            s.saved_contrast = None;
        }
    })?;
    add(
        "Contrast", contrast, show_contrast, support.contrast,
        "Show a contrast slider in the flyout",
        "This monitor didn't report contrast support over DDC/CI"
    )?;
    let volume = feature_toggle(store, path, show_volume, |s, enabled| s.show_volume = enabled)?;
    add(
        "Volume", volume, show_volume, support.volume,
        "Show a volume slider for the monitor's speakers",
        "This monitor didn't report volume control over DDC/CI"
    )?;
    let power = feature_toggle(store, path, show_power, |s, enabled| s.show_power_button = enabled)?;
    add(
        "Power state", power, show_power, support.power,
        "Show a power button next to this monitor. DDC/CI power control can make a monitor unresponsive.",
        "This monitor didn't report power control over DDC/CI"
    )
}

fn add_order_list(store: &Store, page: &StackPanel, monitors: &[(MonitorPath, String)]) -> Result<ListView> {
    let list = ListView::new()?;
    list.SetSelectionMode(ListViewSelectionMode::None)?;
    list.SetCanReorderItems(true)?;
    list.SetCanDragItems(true)?;
    list.SetAllowDrop(true)?;
    fill_order_list(&list, monitors, store)?;

    let monitors = monitors.to_vec();
    list.DragItemsCompleted(&TypedEventHandler::new(cloned!([store] move |dragged: &Option<ListViewBase>, _| {
        // Taken from the event, capturing the list in its own handler would leak it
        let list = dragged.as_ref().some()?.cast::<ListView>()?;
        save_order(&read_order(&list, &monitors).to_win_result()?, &store);
        Ok(())
    })))?;

    add_card(
        page,
        &StackPanel::vertical()?
            .with_spacing(6.0)?
            .with_child(&fluent::text("Reorder monitors", 14.0)?)?
            .with_child(&fluent::caption("Change the order of monitors in the flyout. Drag a monitor or use the arrows.")?)?
            .with_child(&list)?
    )?;
    Ok(list)
}

/// The monitors in the order the list currently shows them. Rows are identified
/// by their tag, which holds the monitor path.
fn read_order(list: &ListView, monitors: &[(MonitorPath, String)]) -> Result<Vec<(MonitorPath, String)>> {
    let items = list.Items()?;
    let mut order = Vec::new();
    for index in 0..items.Size()? {
        let tag = items
            .GetAt(index)?
            .cast::<FrameworkElement>()?
            .Tag()?
            .cast::<IPropertyValue>()?
            .GetString()?
            .to_string();
        let path = MonitorPath::from(tag.as_str());
        if let Some(monitor) = monitors.iter().find(|(p, _)| *p == path) {
            order.push(monitor.clone());
        }
    }
    Ok(order)
}

fn save_order(order: &[(MonitorPath, String)], store: &Store) {
    store.change(CustomEvent::SettingsChanged, |config| {
        for (index, (path, _)) in order.iter().enumerate() {
            config.monitor(path).position = Some(index as i32);
        }
    });
}

/// (Re)creates the rows of the reorder list
fn fill_order_list(list: &ListView, order: &[(MonitorPath, String)], store: &Store) -> Result<()> {
    let items = list.Items()?;
    items.Clear()?;
    for (index, (path, default_name)) in order.iter().enumerate() {
        let arrow = |glyph, tooltip, target: Option<usize>| -> Result<_> {
            let monitors = order.to_vec();
            let button = fluent::button(
                &fluent::icon(glyph, 12.0)?,
                Some(tooltip),
                cloned!([list, store, path, monitors] move || {
                    let Some(target) = target else { return Ok(()) };
                    // Rebuilding the list destroys this button and with it the
                    // captured values, so work on copies
                    let (list, store, path, monitors) = (list.clone(), store.clone(), path.clone(), monitors.clone());
                    let mut order = read_order(&list, &monitors)?;
                    if let Some(from) = order.iter().position(|(p, _)| *p == path) {
                        let monitor = order.remove(from);
                        order.insert(target.min(order.len()), monitor);
                    }
                    save_order(&order, &store);
                    fill_order_list(&list, &order, &store)
                })
            )?;
            button.SetIsEnabled(target.is_some())?;
            Ok(button)
        };
        let up = arrow('\u{E70E}', "Move up", index.checked_sub(1))?;
        let down = arrow('\u{E70D}', "Move down", Some(index + 1).filter(|i| *i < order.len()))?;

        let label = fluent::text(&display_name(store, path, default_name), 14.0)?;
        fluent::set_margin(&label, 12.0, 0.0, 12.0, 0.0)?;
        let grip = fluent::icon('\u{E76F}', 16.0)?;

        let row = Grid::new()?
            .with_column_widths([GridSize::Auto, GridSize::Fraction(1.0), GridSize::Auto, GridSize::Auto])?
            .with_child(&grip, 0, 0)?
            .with_child(&label, 0, 1)?
            .with_child(&up, 0, 2)?
            .with_child(&down, 0, 3)?;
        let row = row.as_inner();
        row.SetTag(&fluent::boxed(path.as_str())?)?;
        row.SetWidth(440.0)?;
        items.Append(row)?;
    }
    Ok(())
}
