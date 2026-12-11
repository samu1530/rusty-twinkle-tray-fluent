use std::sync::atomic::{AtomicI32, Ordering};

use windows::core::{ComInterface, TryIntoParam, HSTRING};
use windows::Foundation::{EventHandler, IReference, Point, PropertyValue};
use windows::Win32::UI::WindowsAndMessaging::WHEEL_DELTA;
use windows_ext::UI::Xaml::Controls::Primitives::{FlyoutShowOptions, RangeBaseValueChangedEventArgs, RangeBaseValueChangedEventHandler};
use windows_ext::UI::Xaml::Controls::FlyoutPresenter;
use windows_ext::UI::Xaml::Input::PointerEventHandler;
use windows_ext::UI::Xaml::{DependencyObject, RoutedEventHandler, TextWrapping, UIElement};

use super::VerticalAlignment;
use crate::ui::style::Style;
use crate::ui::NewType;
use crate::utils::error::{TracedResultEx, WinOptionExt};
use crate::Result;

new_type!(Slider, windows_ext::UI::Xaml::Controls::Slider);

impl Slider {
    pub fn new() -> Result<Self> {
        let slider = <Self as NewType>::Inner::new()?;
        Ok(Self(slider))
    }

    pub fn with_value(self, value: f64) -> Result<Self> {
        self.0.SetValue2(value)?;
        Ok(self)
    }

    pub fn with_vertical_alignment(self, alignment: VerticalAlignment) -> Result<Self> {
        self.0.SetVerticalAlignment(alignment)?;
        Ok(self)
    }

    pub fn with_mouse_scrollable(self) -> Result<Self> {
        // Precision touchpads report fractions of a wheel step, which add up here
        let remainder = AtomicI32::new(0);
        self.0
            .PointerWheelChanged(&PointerEventHandler::new(move |sender, args| {
                let args = args.some()?;
                args.SetHandled(true)?;
                let total = remainder.load(Ordering::Relaxed)
                    + args
                        .GetCurrentPoint(None)?
                        .Properties()?
                        .MouseWheelDelta()?;
                remainder.store(total % WHEEL_DELTA as i32, Ordering::Relaxed);
                let steps = total / WHEEL_DELTA as i32;

                if steps != 0 {
                    let slider = sender.some()?.cast::<Self>()?;
                    slider
                        .set_value(slider.get_value().to_win_result()? + steps as f64)
                        .to_win_result()?;
                }
                Ok(())
            }))?;
        Ok(self)
    }

    pub fn with_value_changed_handler<F>(self, mut handler: F) -> Result<Self>
    where
        F: FnMut(/*Option<&::windows_core::IInspectable>, */ &RangeBaseValueChangedEventArgs) -> Result<()> + Send + 'static
    {
        self.0
            .ValueChanged(&RangeBaseValueChangedEventHandler::new(move |_sender, args| {
                handler(args.some()?).to_win_result()
            }))?;
        Ok(self)
    }

    pub fn get_value(&self) -> Result<f64> {
        Ok(self.0.Value()?)
    }

    pub fn set_value(&self, value: f64) -> Result<()> {
        Ok(self.0.SetValue2(value)?)
    }
}

new_type!(TextBlock, windows_ext::UI::Xaml::Controls::TextBlock);

impl TextBlock {
    pub fn new() -> Result<Self> {
        Ok(Self(<Self as NewType>::Inner::new()?))
    }

    pub fn with_text<T: Into<HSTRING>>(text: T) -> Result<Self> {
        let block = Self::new()?;
        block.0.SetText(&text.into())?;
        block.0.SetTextWrapping(TextWrapping::Wrap)?;
        Ok(block)
    }

    pub fn with_vertical_alignment(self, alignment: VerticalAlignment) -> Result<Self> {
        self.0.SetVerticalAlignment(alignment)?;
        Ok(self)
    }

    pub fn with_font_size(self, size: f64) -> Result<Self> {
        self.0.SetFontSize(size)?;
        Ok(self)
    }
}

new_type!(ToggleSwitch, windows_ext::UI::Xaml::Controls::ToggleSwitch);

impl ToggleSwitch {
    pub fn new() -> Result<Self> {
        let switch = <Self as NewType>::Inner::new()?;
        Ok(Self(switch))
    }

    pub fn with_state(self, on: bool) -> Result<Self> {
        self.0.SetIsOn(on)?;
        Ok(self)
    }

    pub fn with_toggled_handler<F>(self, mut handler: F) -> Result<Self>
    where
        F: FnMut(&Self) -> Result<()> + Send + 'static
    {
        self.0.Toggled(&RoutedEventHandler::new(move |sender, _| {
            let state = sender.some()?.cast::<Self>()?;
            handler(&state).to_win_result()
        }))?;
        Ok(self)
    }

    pub fn get_state(&self) -> Result<bool> {
        Ok(self.0.IsOn()?)
    }

    pub fn set_state(&self, on: bool) -> Result<()> {
        Ok(self.0.SetIsOn(on)?)
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        Ok(self.0.SetIsEnabled(enabled)?)
    }
}

pub use windows_ext::UI::Xaml::Controls::Primitives::FlyoutPlacementMode;
new_type!(Flyout, windows_ext::UI::Xaml::Controls::Flyout, no_ui);

impl Flyout {
    pub fn new<T: TryIntoParam<UIElement>>(content: T) -> Result<Self> {
        let flyout = <Self as NewType>::Inner::new()?;
        flyout.SetContent(content)?;
        flyout.SetShouldConstrainToRootBounds(false)?;
        flyout.SetAreOpenCloseAnimationsEnabled(false)?;
        Ok(Self(flyout))
    }

    pub fn with_closed_handler<F>(self, mut handler: F) -> Result<Self>
    where
        F: FnMut() -> Result<()> + Send + 'static
    {
        self.0
            .Closed(&EventHandler::new(move |_, _| handler().to_win_result()))?;
        Ok(self)
    }

    pub fn with_style<F: FnOnce(Style) -> Result<Style>>(self, f: F) -> Result<Self> {
        let style = f(Style::new::<FlyoutPresenter>()?)?;
        self.0.SetFlyoutPresenterStyle(style.as_inner())?;
        Ok(self)
    }

    pub fn show_at<E>(&self, base: E, x: f32, y: f32, mode: FlyoutPlacementMode) -> Result<()>
    where
        E: TryIntoParam<DependencyObject>
    {
        let options = FlyoutShowOptions::new()?;
        let pt = Point { X: x, Y: y };
        options.SetPosition(&PropertyValue::CreatePoint(pt)?.cast::<IReference<Point>>()?)?;
        options.SetPlacement(mode)?;

        self.0.ShowAt2(base, &options)?;
        Ok(())
    }

    pub fn is_open(&self) -> Result<bool> {
        Ok(self.0.IsOpen()?)
    }

    pub fn close(&self) -> Result<()> {
        Ok(self.0.Hide()?)
    }
}
