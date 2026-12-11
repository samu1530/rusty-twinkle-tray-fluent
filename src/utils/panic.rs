use std::backtrace::{Backtrace, BacktraceStatus};
use std::fmt::{Arguments, Write};
use std::panic::set_hook as set_panic_hook;

use windows::core::{h, HSTRING};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_TASKMODAL};

use crate::utils::string::U16TextBuffer;

pub fn set_hook() {
    set_panic_hook(Box::new(move |info| {
        let capture = Backtrace::capture();
        match capture.status() {
            BacktraceStatus::Captured => log::error!("{info}\n{capture}"),
            _ => log::error!("{info}")
        }
        show_msg(format_args!("{info}"));
    }))
}

/// A message box with `title` that waits until the user closes it
pub fn show_box(title: &HSTRING, args: Arguments<'_>) {
    let mut buffer = U16TextBuffer::default();
    buffer.write_fmt(args).unwrap_or_else(|_| {
        buffer.clear();
        buffer.write("Failed to format message!");
    });
    unsafe {
        MessageBoxW(None, buffer.finish(), title, MB_OK | MB_ICONERROR | MB_TASKMODAL);
    }
}

/// Reports a crash. Debug builds only log it.
pub fn show_msg(args: Arguments<'_>) {
    if cfg!(debug_assertions) {
        return;
    }
    show_box(h!("Panic"), args);
}
