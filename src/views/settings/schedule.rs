//! Brightness by time of day

use super::widgets::{add_card, dropdown, level_row, page as new_page, row, toggle, Store};
use crate::monitors::MonitorPath;
use crate::schedule::ScheduleEntry;
use crate::ui::container::{Grid, GridSize, StackPanel};
use crate::ui::fluent;
use crate::{cloned, CustomEvent, Result};

/// Returns the page and the panel with the cards of the scheduled times
pub fn page(store: &Store, monitors: &[(MonitorPath, String)]) -> Result<(StackPanel, StackPanel)> {
    let page = new_page("Time of Day")?;
    let intro = fluent::caption("Set the brightness automatically at certain times. A level you change by hand stays until the next time.")?;
    fluent::set_margin(&intro, 0.0, 0.0, 0.0, 8.0)?;
    page.add_child(&intro)?;

    let entries = StackPanel::vertical()?.with_spacing(4.0)?;
    let monitors = monitors.to_vec();
    let (individual, at_startup) = store.read(|c| (c.schedule_individual, c.schedule_at_startup));

    let individual = toggle(individual, cloned!([store, entries, monitors] move |ts| {
        let individual = ts.get_state()?;
        store.change(CustomEvent::ScheduleEdited, |c| c.schedule_individual = individual);
        fill(&entries, &store, &monitors)
    }))?;
    add_card(&page, &row("Set brightness for individual displays", Some("Give every monitor its own level"), &individual)?)?;

    let startup = toggle(at_startup, cloned!([store] move |ts| {
        let at_startup = ts.get_state()?;
        store.change(CustomEvent::ConfigChanged, |c| c.schedule_at_startup = at_startup);
        Ok(())
    }))?;
    add_card(&page, &row("Check at app startup", Some("Apply the level for the current time when the app starts"), &startup)?)?;

    fill(&entries, store, &monitors)?;
    page.add_child(&entries)?;

    let add = fluent::text_button("Add a time", cloned!([store, entries, monitors] move || {
        // Suggest a morning, evening, noon and night time first
        const SUGGESTIONS: [(u16, u32); 4] = [(7 * 60, 80), (19 * 60, 40), (12 * 60, 100), (22 * 60, 20)];
        store.change(CustomEvent::ScheduleEdited, |config| {
            let (minutes, brightness) = SUGGESTIONS
                .into_iter()
                .find(|(minutes, _)| config.schedule.iter().all(|e| e.minutes != *minutes))
                .unwrap_or((0, 50));
            config.schedule.push(ScheduleEntry::new(minutes, brightness));
        });
        fill(&entries, &store, &monitors)
    }))?;
    fluent::set_margin(&add, 0.0, 8.0, 0.0, 0.0)?;
    page.add_child(&add)?;
    Ok((page, entries))
}

fn edit(store: &Store, index: usize, change: impl FnOnce(&mut ScheduleEntry<MonitorPath>)) {
    store.change(CustomEvent::ScheduleEdited, |config| {
        if let Some(entry) = config.schedule.get_mut(index) {
            change(entry);
        }
    });
}

/// (Re)creates a card for every scheduled time
fn fill(panel: &StackPanel, store: &Store, monitors: &[(MonitorPath, String)]) -> Result<()> {
    panel.clear_children()?;
    // The cards refer to the entries by position, so sort them first. This isn't
    // a change that needs saving.
    store.read_mut(|config| config.schedule.sort_by_key(|e| e.minutes));
    let (entries, individual) = store.read(|c| (c.schedule.clone(), c.schedule_individual));

    let numbers = |count: u16| (0..count).map(|n| format!("{n:02}")).collect::<Vec<_>>();
    let (hours, minutes) = (numbers(24), numbers(60));
    let hours: Vec<&str> = hours.iter().map(String::as_str).collect();
    let minutes: Vec<&str> = minutes.iter().map(String::as_str).collect();

    for (index, entry) in entries.iter().enumerate() {
        let hour = dropdown(&hours, (entry.minutes / 60) as usize, cloned!([store] move |hour| {
            edit(&store, index, |e| e.minutes = hour as u16 * 60 + e.minutes % 60)
        }))?;
        hour.SetMinWidth(80.0)?;
        let minute = dropdown(&minutes, (entry.minutes % 60) as usize, cloned!([store] move |minute| {
            edit(&store, index, |e| e.minutes = e.minutes / 60 * 60 + minute as u16)
        }))?;
        minute.SetMinWidth(80.0)?;

        let owned = monitors.to_vec();
        let remove = fluent::button(
            &fluent::icon('\u{E74D}', 16.0)?,
            Some("Remove this time"),
            cloned!([panel, store, owned] move || {
                // Rebuilding destroys this button and the captured values with it
                let (panel, store, monitors) = (panel.clone(), store.clone(), owned.clone());
                store.change(CustomEvent::ScheduleEdited, |config| {
                    if index < config.schedule.len() {
                        config.schedule.remove(index);
                    }
                });
                fill(&panel, &store, &monitors)
            })
        )?;

        let time = StackPanel::horizontal()?
            .with_spacing(8.0)?
            .with_child(&fluent::text("At", 14.0)?)?
            .with_child(&hour)?
            .with_child(&fluent::text(":", 14.0)?)?
            .with_child(&minute)?;
        let header = Grid::new()?
            .with_column_widths([GridSize::Fraction(1.0), GridSize::Auto])?
            .with_child(&time, 0, 0)?
            .with_child(&remove, 0, 1)?;

        let card = StackPanel::vertical()?
            .with_spacing(6.0)?
            .with_child(&header)?;
        if individual && !monitors.is_empty() {
            for (path, default_name) in monitors {
                let name = store
                    .read(|c| c.monitors.get(path).and_then(|s| s.custom_name.clone()))
                    .unwrap_or_else(|| default_name.clone());
                let level = entry.level_for(path, true);
                card.add_child(&level_row(&name, level, cloned!([store, path] move |level| {
                    edit(&store, index, |e| {
                        e.monitors.insert(path.clone(), level);
                    })
                }))?)?;
            }
        } else {
            card.add_child(&level_row("Brightness", entry.brightness, cloned!([store] move |level| {
                edit(&store, index, |e| e.brightness = level)
            }))?)?;
        }
        add_card(panel, &card)?;
    }
    Ok(())
}
