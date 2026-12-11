//! Keyboard shortcuts and scrolling over the tray icon

use windows::core::{ComInterface, HSTRING};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows_ext::UI::Xaml::Controls::TextBox;
use windows_ext::UI::Xaml::Input::KeyEventHandler;
use windows_ext::UI::Xaml::TextAlignment;

use super::widgets::{add_card, page as new_page, row, toggle, Store};
use crate::config::Config;
use crate::keys::{KeyCombination, Modifier, ModifierSet, VirtualKey};
use crate::ui::container::StackPanel;
use crate::utils::error::WinOptionExt;
use crate::windowing::hotkey::describe;
use crate::{cloned, CustomEvent, Result};

type HotkeyField = fn(&mut Config) -> &mut KeyCombination;

pub fn page(store: &Store) -> Result<StackPanel> {
    let page = new_page("Hotkeys")?;
    let (scroll, enabled, increase, decrease) = store.read(|c| {
        (
            c.icon_scroll_enabled,
            c.hotkeys_enabled,
            c.brightness_increase_hotkey,
            c.brightness_decrease_hotkey
        )
    });

    let scroll = toggle(scroll, cloned!([store] move |ts| {
        let enabled = ts.get_state()?;
        store.change(CustomEvent::ReinitializeControls, |c| c.icon_scroll_enabled = enabled);
        Ok(())
    }))?;

    let increase = editor(store, increase, enabled, |c| &mut c.brightness_increase_hotkey)?;
    let decrease = editor(store, decrease, enabled, |c| &mut c.brightness_decrease_hotkey)?;

    let hotkeys = toggle(enabled, cloned!([store, increase, decrease] move |ts| {
        let enabled = ts.get_state()?;
        store.change(CustomEvent::ReinitializeControls, |c| c.hotkeys_enabled = enabled);
        increase.SetIsEnabled(enabled)?;
        decrease.SetIsEnabled(enabled)?;
        Ok(())
    }))?;

    let hint = "Click the box and press the keys. Letters and numbers need Ctrl, Alt or Win.";
    add_card(&page, &row("Scroll on tray icon", Some("Adjust the brightness of all displays by scrolling over the tray icon"), &scroll)?)?;
    add_card(&page, &row("Brightness hotkeys", Some("Adjust the brightness of all displays with the keys below"), &hotkeys)?)?;
    add_card(&page, &row("Increase brightness", Some(hint), &increase)?)?;
    add_card(&page, &row("Decrease brightness", Some(hint), &decrease)?)?;
    Ok(page)
}

/// A box that takes the keys pressed in it as the new shortcut
fn editor(store: &Store, current: KeyCombination, enabled: bool, field: HotkeyField) -> Result<TextBox> {
    let input = TextBox::new()?;
    input.SetIsReadOnly(true)?;
    input.SetText(&HSTRING::from(describe(current)))?;
    input.SetIsEnabled(enabled)?;
    input.SetTextAlignment(TextAlignment::Center)?;
    input.SetWidth(200.0)?;
    input.PreviewKeyDown(&KeyEventHandler::new(cloned!([store] move |this, args| {
        let args = args.some()?;
        let key = VirtualKey(args.Key()?.0 as u32);
        let combo = KeyCombination { modifiers: pressed_modifiers(), key };
        // Without Ctrl, Alt or Win, Tab still moves to the next control
        if key == VirtualKey::TAB && !combo.is_usable_as_shortcut() {
            return Ok(());
        }
        args.SetHandled(true)?;
        if key == VirtualKey::ESCAPE || !combo.is_usable_as_shortcut() {
            return Ok(());
        }
        this
            .some()?
            .cast::<TextBox>()?
            .SetText(&HSTRING::from(describe(combo)))?;
        store.change(CustomEvent::ReinitializeControls, |c| *field(c) = combo);
        Ok(())
    })))?;
    Ok(input)
}

fn pressed_modifiers() -> ModifierSet {
    fn is_key_down(key: VIRTUAL_KEY) -> bool {
        unsafe { GetKeyState(key.0 as i32) & (1 << 15) != 0 }
    }

    const MODIFIER_KEYS: [(Modifier, &[VIRTUAL_KEY]); 4] = [
        (Modifier::Shift, &[VK_SHIFT]),
        (Modifier::Ctrl, &[VK_CONTROL]),
        (Modifier::Alt, &[VK_MENU]),
        (Modifier::Win, &[VK_LWIN, VK_RWIN])
    ];

    MODIFIER_KEYS
        .into_iter()
        .filter(|(_, keys)| keys.iter().copied().any(is_key_down))
        .map(|(modifier, _)| modifier)
        .collect()
}
