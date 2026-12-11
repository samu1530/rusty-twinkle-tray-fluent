use std::sync::{Mutex, MutexGuard};

use crate::runtime::reducing_spsc::{Reducible, ReducingSender};

pub trait ChannelExt<T> {
    #[track_caller]
    fn filter_send_ignore(&self, msg: Option<T>) {
        if let Some(msg) = msg {
            self.send_ignore(msg);
        }
    }
    fn send_ignore(&self, msg: T);
}

impl<T> ChannelExt<T> for loole::Sender<T> {
    #[track_caller]
    fn send_ignore(&self, msg: T) {
        self.send(msg)
            .unwrap_or_else(|err| log::warn!("Failed to send message: {}", err));
    }
}

impl<T: Reducible> ChannelExt<T> for ReducingSender<T> {
    #[track_caller]
    fn send_ignore(&self, msg: T) {
        self.try_send(msg)
            .unwrap_or_else(|err| log::warn!("Failed to send message: {:?}", err));
    }
}

pub trait MutexExt {
    type Guard<'a>
    where
        Self: 'a;

    fn lock_no_poison(&self) -> Self::Guard<'_>;
}

impl<T> MutexExt for Mutex<T> {
    type Guard<'a>
        = MutexGuard<'a, T>
    where
        T: 'a;

    fn lock_no_poison(&self) -> Self::Guard<'_> {
        self.lock().unwrap_or_else(|err| err.into_inner())
    }
}
