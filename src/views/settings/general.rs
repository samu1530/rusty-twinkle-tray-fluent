//! Startup behaviour

use log::warn;
use windows::Win32::Foundation::HWND;

use super::widgets::{add_card, page as new_page, row, toggle, Store};
use crate::ui::container::StackPanel;
use crate::utils::elevation::relaunch_as_elevated;
use crate::{autostart, cloned, CustomEvent, Result};

pub fn page(store: &Store, hwnd: HWND) -> Result<StackPanel> {
    let page = new_page("General")?;

    let (priority, restore) = store.read(|c| (c.use_prioritized_autostart, c.restore_from_config));
    let enabled = autostart::is_enabled(!priority);

    let priority_toggle = toggle(priority, cloned!([store] move |ts| {
        let priority = ts.get_state()?;
        store.change(CustomEvent::ConfigChanged, |c| c.use_prioritized_autostart = priority);
        Ok(())
    }))?;
    priority_toggle.set_enabled(!enabled)?;

    let autostart_toggle = toggle(enabled, cloned!([store, priority_toggle] move |ts| {
        let user = !store.read(|c| c.use_prioritized_autostart);
        let wanted = ts.get_state()?;
        // Putting the switch back below counts as a toggle too, which must not
        // ask for admin permissions a second time
        if wanted != autostart::is_enabled(user) {
            match user {
                true => autostart::set_enabled(true, wanted)
                    .unwrap_or_else(|e| warn!("Failed to set autostart: {e}")),
                false => relaunch_as_elevated(hwnd, match wanted {
                    true => "--config-autostart enable",
                    false => "--config-autostart disable"
                }).unwrap_or_else(|e| warn!("Failed to relaunch as elevated: {e}"))
            }
        }
        let enabled = autostart::is_enabled(user);
        ts.set_state(enabled)?;
        priority_toggle.set_enabled(!enabled)?;
        Ok(())
    }))?;

    let restore = toggle(restore, cloned!([store] move |ts| {
        let restore = ts.get_state()?;
        // Turning it on saves what the monitors are at right now
        store.change(CustomEvent::SettingsChanged, |c| c.restore_from_config = restore);
        Ok(())
    }))?;

    add_card(&page, &row("Run at startup", None, &autostart_toggle)?)?;
    add_card(&page, &row("Restore saved levels", Some("Reapply brightness and contrast after sleep or display changes"), &restore)?)?;
    add_card(&page, &row("Higher autostart priority", Some("Requires admin permissions. Turn off \"Run at startup\" to change this."), &priority_toggle)?)?;
    Ok(page)
}
