//! Windows 11 styling. Styles and surfaces are XAML so they can follow the
//! light/dark theme and accent color. If Windows rejects one of them the stock
//! control is used instead.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::thread::LocalKey;

use log::warn;
use windows::core::{h, ComInterface, IInspectable, IntoParam, TryIntoParam, HSTRING};
use windows::Foundation::PropertyValue;
use windows_ext::FontFamilyExt;
use windows_ext::UI::Xaml::Controls::{Border, Button, ContentControl, FontIcon, TextBlock, ToolTipService};
use windows_ext::UI::Xaml::Markup::XamlReader;
use windows_ext::UI::Xaml::Media::FontFamily;
use windows_ext::UI::Xaml::{DependencyObject, FrameworkElement, RoutedEventHandler, Style, TextWrapping, Thickness, UIElement, VerticalAlignment};

use crate::color::Rgb;
use crate::utils::error::{Result, TracedResultEx};

const SLIDER_STYLE: &str = include_str!("../../assets/xaml/slider.xaml");
const TOGGLE_STYLE: &str = include_str!("../../assets/xaml/toggle.xaml");
const BUTTON_STYLE: &str = include_str!("../../assets/xaml/button.xaml");
const SETTINGS_ROOT: &str = include_str!("../../assets/xaml/settings_root.xaml");

pub const CARD: &str = include_str!("../../assets/xaml/card.xaml");
pub const BOTTOM_BAR: &str = include_str!("../../assets/xaml/bottom_bar.xaml");
pub const NAV_ACTIVE: &str = include_str!("../../assets/xaml/nav_active.xaml");
pub const NAV_PILL: &str = include_str!("../../assets/xaml/nav_pill.xaml");
pub const UNDERLINE: &str = include_str!("../../assets/xaml/underline.xaml");

/// Replaces the Windows accent color in a piece of XAML with the user's color
fn themed(xaml: &str) -> Cow<'_, str> {
    match ACCENT.with(Cell::get) {
        None => Cow::Borrowed(xaml),
        Some(color) => Cow::Owned(
            xaml.replace("{ThemeResource SystemAccentColorDark1}", &color.hex())
                .replace("{ThemeResource SystemAccentColorLight2}", &color.hex())
        )
    }
}

fn load<T: ComInterface>(xaml: &str) -> windows::core::Result<T> {
    XamlReader::Load(&HSTRING::from(themed(xaml).as_ref()))?.cast()
}

fn try_load<T: ComInterface>(name: &str, xaml: &str) -> Option<T> {
    load(xaml)
        .map_err(|err| warn!("Failed to load the {name} XAML: {err}"))
        .ok()
}

// Never dropped at exit: thread locals are destroyed after WinRT has been shut down.
type CachedStyle = RefCell<ManuallyDrop<Option<Option<Style>>>>;

thread_local! {
    static ACCENT: Cell<Option<Rgb>> = const { Cell::new(None) };
    static SLIDER: CachedStyle = const { RefCell::new(ManuallyDrop::new(None)) };
    static TOGGLE: CachedStyle = const { RefCell::new(ManuallyDrop::new(None)) };
    static BUTTON: CachedStyle = const { RefCell::new(ManuallyDrop::new(None)) };
}

/// Sets the color of sliders, switches and highlights. `None` follows Windows.
/// Elements that already exist have to be styled again.
pub fn set_accent(color: Option<Rgb>) {
    if ACCENT.with(|accent| accent.replace(color)) != color {
        for cache in [&SLIDER, &TOGGLE] {
            cache.with(|style| **style.borrow_mut() = None);
        }
    }
}

fn cached(cache: &'static LocalKey<CachedStyle>, name: &str, xaml: &str) -> Option<Style> {
    cache.with(|style| {
        style
            .borrow_mut()
            .get_or_insert_with(|| try_load(name, xaml))
            .clone()
    })
}

fn apply_style<E: ComInterface>(element: &E, style: Option<Style>) -> Result<()> {
    if let Some(style) = style {
        element.cast::<FrameworkElement>()?.SetStyle(&style)?;
    }
    Ok(())
}

pub fn style_slider<E: ComInterface>(element: &E) -> Result<()> {
    apply_style(element, cached(&SLIDER, "slider style", SLIDER_STYLE))
}

pub fn style_toggle<E: ComInterface>(element: &E) -> Result<()> {
    apply_style(element, cached(&TOGGLE, "toggle style", TOGGLE_STYLE))
}

/// A round color sample for the color pickers
pub fn swatch(color: Rgb, selected: bool) -> Result<FrameworkElement> {
    let ring = if selected { "#FF8A8A8A" } else { "Transparent" };
    let fill = color.hex();
    decoration(&format!(
        r##"<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Width="28" Height="28">
            <Ellipse Stroke="{ring}" StrokeThickness="2"/>
            <Ellipse Margin="4" Fill="{fill}" Stroke="#60808080" StrokeThickness="1"/>
        </Grid>"##
    ))
}

/// Segoe Fluent Icons ships with Windows 11; Windows 10 only has MDL2.
pub fn icon(glyph: char, size: f64) -> Result<FontIcon> {
    let mut buffer = [0u16; 2];
    let icon = FontIcon::new()?;
    icon.SetFontFamily(&FontFamily::new(h!("Segoe Fluent Icons, Segoe MDL2 Assets"))?)?;
    icon.SetFontSize(size)?;
    icon.SetGlyph(&HSTRING::from_wide(glyph.encode_utf16(&mut buffer))?)?;
    Ok(icon)
}

pub fn text(content: &str, size: f64) -> Result<TextBlock> {
    let block = TextBlock::new()?;
    block.SetText(&HSTRING::from(content))?;
    block.SetFontSize(size)?;
    block.SetTextWrapping(TextWrapping::Wrap)?;
    block.SetVerticalAlignment(VerticalAlignment::Center)?;
    Ok(block)
}

/// Secondary description text
pub fn caption(content: &str) -> Result<TextBlock> {
    let block = text(content, 12.0)?;
    block.SetOpacity(0.7)?;
    Ok(block)
}

pub fn set_margin<E: ComInterface>(element: &E, left: f64, top: f64, right: f64, bottom: f64) -> Result<()> {
    element.cast::<FrameworkElement>()?.SetMargin(Thickness {
        Left: left,
        Top: top,
        Right: right,
        Bottom: bottom
    })?;
    Ok(())
}

pub fn set_visible<E: ComInterface>(element: &E, visible: bool) -> Result<()> {
    use windows_ext::UI::Xaml::Visibility;
    let visibility = if visible { Visibility::Visible } else { Visibility::Collapsed };
    element.cast::<UIElement>()?.SetVisibility(visibility)?;
    Ok(())
}

pub fn boxed(value: &str) -> Result<IInspectable> {
    Ok(PropertyValue::CreateString(&HSTRING::from(value))?)
}

/// A borderless button with a rounded hover highlight
pub fn button<T, F>(content: T, tooltip: Option<&str>, mut on_click: F) -> Result<Button>
where
    T: IntoParam<IInspectable>,
    F: FnMut() -> Result<()> + Send + 'static
{
    let button = Button::new()?;
    button.SetContent(content)?;
    apply_style(&button, cached(&BUTTON, "button style", BUTTON_STYLE))?;
    if let Some(tooltip) = tooltip {
        ToolTipService::SetToolTip(&button.cast::<DependencyObject>()?, &boxed(tooltip)?)?;
    }
    button.Click(&RoutedEventHandler::new(move |_, _| on_click().to_win_result()))?;
    Ok(button)
}

/// A standard push button with a text label
pub fn text_button<F>(label: &str, mut on_click: F) -> Result<Button>
where
    F: FnMut() -> Result<()> + Send + 'static
{
    let button = Button::new()?;
    button.SetContent(&boxed(label)?)?;
    button.Click(&RoutedEventHandler::new(move |_, _| on_click().to_win_result()))?;
    Ok(button)
}

/// Wraps `child` in one of the themed rectangles above. Returns the element to
/// add to the layout.
pub fn surface<T: TryIntoParam<UIElement>>(xaml: &str, child: T) -> Result<FrameworkElement> {
    let styled = try_load::<FrameworkElement>("surface", xaml)
        .and_then(|root| {
            let border = root.FindName(h!("Surface")).ok()?.cast::<Border>().ok()?;
            Some((root, border))
        });
    let (root, border) = match styled {
        Some(pair) => pair,
        None => {
            let border = Border::new()?;
            (border.cast::<FrameworkElement>()?, border)
        }
    };
    border.SetChild(child)?;
    Ok(root)
}

/// A decoration without content, e.g. the selection marker of the sidebar
pub fn decoration(xaml: &str) -> Result<FrameworkElement> {
    match try_load::<FrameworkElement>("decoration", xaml) {
        Some(element) => Ok(element),
        None => Ok(Border::new()?.cast::<FrameworkElement>()?)
    }
}

/// Root of the settings window; sets the font for everything inside it.
pub fn settings_root() -> Result<ContentControl> {
    match try_load::<ContentControl>("settings root", SETTINGS_ROOT) {
        Some(root) => Ok(root),
        None => Ok(ContentControl::new()?)
    }
}
