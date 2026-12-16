//! Colors

use windows::core::HSTRING;
use windows_ext::UI::Xaml::Controls::TextBox;
use windows_ext::UI::Xaml::Thickness;

use super::widgets::{add_card, page as new_page, Store};
use crate::color::{Rgb, ACCENT_PRESETS, BACKGROUND_PRESETS};
use crate::config::Config;
use crate::ui::container::StackPanel;
use crate::ui::fluent;
use crate::{cloned, CustomEvent, Result};

type ColorField = fn(&mut Config) -> &mut Option<Rgb>;

pub fn page(store: &Store) -> Result<StackPanel> {
    let page = new_page("Appearance")?;
    let (slider_color, background_color) = store.read(|c| (c.slider_color, c.background_color));
    let sliders = color_picker(
        "Slider color", "Sliders, switches and highlights",
        &ACCENT_PRESETS, slider_color, |c| &mut c.slider_color, store
    )?;
    add_card(&page, &sliders)?;
    let background = color_picker(
        "Flyout background", "The text turns dark or light to stay readable",
        &BACKGROUND_PRESETS, background_color, |c| &mut c.background_color, store
    )?;
    add_card(&page, &background)?;
    Ok(page)
}

fn set_color(store: &Store, field: ColorField, color: Option<Rgb>) {
    store.change(CustomEvent::ColorsChanged, |config| *field(config) = color);
}

fn color_picker(
    title: &str, description: &str, presets: &[(&str, Rgb)], current: Option<Rgb>, field: ColorField, store: &Store
) -> Result<StackPanel> {
    let default_label = if current.is_none() { "\u{2713} Windows default" } else { "Windows default" };
    let swatches = StackPanel::horizontal()?
        .with_spacing(4.0)?
        .with_child(&fluent::text_button(default_label, cloned!([store] move || {
            set_color(&store, field, None);
            Ok(())
        }))?)?;
    for &(name, color) in presets {
        let swatch = fluent::button(
            &fluent::swatch(color, current == Some(color))?,
            Some(name),
            cloned!([store] move || {
                set_color(&store, field, Some(color));
                Ok(())
            })
        )?;
        swatch.SetPadding(Thickness { Left: 2.0, Top: 2.0, Right: 2.0, Bottom: 2.0 })?;
        swatches.add_child(&swatch)?;
    }

    let input = TextBox::new()?;
    input.SetPlaceholderText(&HSTRING::from("#RRGGBB"))?;
    if let Some(color) = current {
        input.SetText(&HSTRING::from(color.hex()))?;
    }
    input.SetWidth(130.0)?;
    let hint = fluent::caption("Not a color code. Use 6 digits or letters A to F, like #40E0D0.")?;
    fluent::set_visible(&hint, false)?;
    let apply = fluent::text_button("Apply", cloned!([store, input, hint] move || {
        // Anything that isn't a color is left in the box for the user to fix
        let color = Rgb::parse(&input.Text()?.to_string());
        fluent::set_visible(&hint, color.is_none())?;
        if color.is_some() {
            set_color(&store, field, color);
        }
        Ok(())
    }))?;
    let custom = StackPanel::horizontal()?
        .with_spacing(8.0)?
        .with_child(&fluent::text("Custom", 13.0)?)?
        .with_child(&input)?
        .with_child(&apply)?;

    StackPanel::vertical()?
        .with_spacing(8.0)?
        .with_child(&fluent::text(title, 14.0)?)?
        .with_child(&fluent::caption(description)?)?
        .with_child(&swatches)?
        .with_child(&custom)?
        .with_child(&hint)
}
