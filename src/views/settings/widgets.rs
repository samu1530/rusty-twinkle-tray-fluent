//! Building blocks of the settings pages

use std::sync::{Arc, Mutex};

use loole::Sender;
use windows::core::{h, ComInterface, TryIntoParam};
use windows_ext::FontFamilyExt;
use windows_ext::UI::Xaml::Controls::{ComboBox, ComboBoxItem, SelectionChangedEventHandler, TextBlock};
use windows_ext::UI::Xaml::Media::FontFamily;
use windows_ext::UI::Xaml::{FrameworkElement, TextAlignment, UIElement, VerticalAlignment};

use crate::config::Config;
use crate::ui::container::{Grid, GridSize, StackPanel};
use crate::ui::controls::{Slider, ToggleSwitch};
use crate::ui::{fluent, FontWeight, NewType};
use crate::utils::error::WinOptionExt;
use crate::utils::extensions::{ChannelExt, MutexExt};
use crate::{cloned, hformat, CustomEvent, Result};

/// The settings, and a way to tell the app that one changed
#[derive(Clone)]
pub struct Store {
    config: Arc<Mutex<Config>>,
    sender: Sender<CustomEvent>
}

impl Store {
    pub fn new(config: Arc<Mutex<Config>>, sender: Sender<CustomEvent>) -> Self {
        Self { config, sender }
    }

    /// `read` must not call back into the store
    pub fn read<R>(&self, read: impl FnOnce(&Config) -> R) -> R {
        read(&self.config.lock_no_poison())
    }

    /// For changes that don't need to be saved
    pub fn read_mut(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.config.lock_no_poison());
    }

    /// Changes a setting and sends `event`, so the app can react and save
    pub fn change(&self, event: CustomEvent, change: impl FnOnce(&mut Config)) {
        {
            let mut config = self.config.lock_no_poison();
            change(&mut config);
            config.dirty = true;
        }
        self.send(event);
    }

    pub fn send(&self, event: CustomEvent) {
        self.sender.send_ignore(event);
    }
}

pub fn page(title: &str) -> Result<StackPanel> {
    let header = fluent::text(title, 28.0)?;
    header.SetFontFamily(&FontFamily::new(h!("Segoe UI"))?)?;
    header.SetFontWeight(FontWeight::SemiBold.into())?;
    fluent::set_margin(&header, 0.0, 0.0, 0.0, 14.0)?;
    StackPanel::vertical()?
        .with_spacing(4.0)?
        .with_child(&header)
}

pub fn section_title(title: &str) -> Result<TextBlock> {
    let block = fluent::text(title, 14.0)?;
    block.SetFontWeight(FontWeight::SemiBold.into())?;
    fluent::set_margin(&block, 0.0, 18.0, 0.0, 4.0)?;
    Ok(block)
}

pub fn add_card<T: TryIntoParam<UIElement>>(page: &StackPanel, content: T) -> Result<()> {
    page.add_child(&fluent::surface(fluent::CARD, content)?)
}

/// A setting: title and description on the left, its control on the right
pub fn row<T: ComInterface>(title: &str, description: Option<&str>, control: &T) -> Result<Grid> {
    let labels = StackPanel::vertical()?
        .with_spacing(2.0)?
        .with_child(&fluent::text(title, 14.0)?)?;
    if let Some(description) = description {
        labels.add_child(&fluent::caption(description)?)?;
    }
    let control = control.cast::<FrameworkElement>()?;
    control.SetVerticalAlignment(VerticalAlignment::Center)?;
    labels
        .as_inner()
        .SetVerticalAlignment(VerticalAlignment::Center)?;

    Grid::new()?
        .with_column_widths([GridSize::Fraction(1.0), GridSize::Auto])?
        .with_column_spacing(16.0)?
        .with_child(&labels, 0, 0)?
        .with_child(&control, 0, 1)
}

pub fn toggle<F>(state: bool, handler: F) -> Result<ToggleSwitch>
where
    F: FnMut(&ToggleSwitch) -> Result<()> + Send + 'static
{
    let toggle = ToggleSwitch::new()?
        .with_state(state)?
        .with_toggled_handler(handler)?;
    fluent::style_toggle(toggle.as_inner())?;
    Ok(toggle)
}

pub fn dropdown<F>(options: &[&str], selected: usize, mut on_change: F) -> Result<ComboBox>
where
    F: FnMut(usize) + Send + 'static
{
    let combo = ComboBox::new()?;
    for option in options {
        let item = ComboBoxItem::new()?;
        item.SetContent(&fluent::boxed(option)?)?;
        combo.Items()?.Append(&item)?;
    }
    combo.SetSelectedIndex(selected as i32)?;
    combo.SetMinWidth(180.0)?;
    combo.SelectionChanged(&SelectionChangedEventHandler::new(move |sender, _| {
        let index = sender.some()?.cast::<ComboBox>()?.SelectedIndex()?;
        if let Ok(index) = usize::try_from(index) {
            on_change(index);
        }
        Ok(())
    }))?;
    Ok(combo)
}

/// `Name ---o------ 50`
pub fn level_row<F>(title: &str, level: u32, mut on_change: F) -> Result<Grid>
where
    F: FnMut(u32) + Send + 'static
{
    let value = fluent::text(&level.to_string(), 14.0)?;
    value.SetTextAlignment(TextAlignment::Center)?;
    let slider = Slider::new()?
        .with_vertical_alignment(VerticalAlignment::Center)?
        .with_value(level as f64)?
        .with_value_changed_handler(cloned!([value] move |args| {
            let new = args.NewValue()? as u32;
            value.SetText(&hformat!("{}", new))?;
            on_change(new);
            Ok(())
        }))?;
    fluent::style_slider(slider.as_inner())?;

    Grid::new()?
        .with_column_widths([GridSize::Pixel(160.0), GridSize::Fraction(1.0), GridSize::Pixel(40.0)])?
        .with_child(&fluent::text(title, 14.0)?, 0, 0)?
        .with_child(&slider, 0, 1)?
        .with_child(&value, 0, 2)
}
