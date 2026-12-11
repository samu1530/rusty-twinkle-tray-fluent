//! Global shortcuts and the names of keys

use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::atomic::{AtomicI32, Ordering};
use std::task::{Context, Poll, Waker};

use futures_lite::Stream;
use log::{trace, warn};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, MapVirtualKeyW, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC
};

use crate::keys::{KeyCombination, VirtualKey};
use crate::Result;

#[derive(Debug)]
pub struct HotKey {
    id: i32,
    _unsend: PhantomData<*const ()>
}

impl HotKey {
    pub fn register(combo: KeyCombination) -> Result<Self> {
        static NEXT_ID: AtomicI32 = AtomicI32::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        unsafe {
            RegisterHotKey(None, id, HOT_KEY_MODIFIERS(combo.modifiers.bits()), combo.key.0)?;
        }
        Ok(Self { id, _unsend: PhantomData })
    }
}

impl Drop for HotKey {
    fn drop(&mut self) {
        LOCAL_STATE.with(|hotkeys| {
            hotkeys.borrow_mut().remove(&self.id);
        });
        unsafe {
            UnregisterHotKey(None, self.id).unwrap_or_else(|e| warn!("Failed to unregister hotkey: {:?}", e));
        }
    }
}

impl Stream for HotKey {
    type Item = ();

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        LOCAL_STATE.with(|hotkeys| {
            let mut hotkeys = hotkeys.borrow_mut();
            let (triggered, waker) = hotkeys.entry(self.id).or_default();
            if *triggered > 0 {
                *triggered -= 1;
                Poll::Ready(Some(()))
            } else {
                *waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

thread_local! { static LOCAL_STATE: RefCell<HashMap<i32, (u32, Option<Waker>)>> = RefCell::new(HashMap::new()); }

pub fn process_hotkey_for_current_thread(id: i32) {
    trace!("Processing hotkey (id: {id})");
    LOCAL_STATE.with(|hotkeys| {
        let mut hotkeys = hotkeys.borrow_mut();
        let (triggered, waker) = hotkeys.entry(id).or_default();
        *triggered += 1;
        if let Some(waker) = waker {
            waker.wake_by_ref();
        }
    });
}

/// The shortcut as shown to the user, e.g. `ALT + F1`
pub fn describe(combo: KeyCombination) -> String {
    let mut text: String = combo.modifiers.iter().map(|m| format!("{} + ", m.name())).collect();
    text.push_str(&key_name(combo.key));
    text.to_uppercase()
}

fn key_name(key: VirtualKey) -> String {
    // Without this flag, e.g. the arrow keys get the names of the number pad
    let extended = matches!(key.0, 0x21..=0x28 | 0x2D | 0x2E | 0x6F | 0x90);
    let scan_code = unsafe { MapVirtualKeyW(key.0, MAPVK_VK_TO_VSC) };
    let mut buffer = [0u16; 32];
    let length = match scan_code {
        0 => 0,
        code => unsafe { GetKeyNameTextW(((code << 16) | (u32::from(extended) << 24)) as i32, &mut buffer) }
    };
    match usize::try_from(length) {
        Ok(length @ 1..) => String::from_utf16_lossy(&buffer[..length.min(buffer.len())]),
        _ => format!("0x{:X}", key.0)
    }
}
