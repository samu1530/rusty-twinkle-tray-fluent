use std::error::Error;
use std::fmt::Display;
use std::future::{poll_fn, Future};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

pub trait Reducible {
    fn reduce(self, other: Self) -> Self;
}

pub fn channel<T: Reducible>() -> (ReducingSender<T>, ReducingReceiver<T>) {
    let shared = Arc::new(Mutex::new(Shared {
        value: None,
        closed: false,
        waiter: None
    }));

    (ReducingSender(shared.clone()), ReducingReceiver(shared))
}

struct Shared<T> {
    value: Option<T>,
    closed: bool,
    waiter: Option<Waker>
}

fn lock<T>(shared: &Mutex<Shared<T>>) -> MutexGuard<'_, Shared<T>> {
    shared.lock().unwrap_or_else(|err| err.into_inner())
}

pub struct ReducingSender<T>(Arc<Mutex<Shared<T>>>);

impl<T: Reducible> ReducingSender<T> {
    pub fn try_send(&self, value: T) -> Result<(), TrySendError> {
        let waiter = {
            let mut shared = lock(&self.0);
            if shared.closed {
                return Err(TrySendError::Closed);
            }
            shared.value = Some(match shared.value.take() {
                None => value,
                Some(current) => current.reduce(value)
            });
            shared.waiter.take()
        };

        if let Some(waker) = waiter {
            waker.wake();
        }

        Ok(())
    }
}

impl<T> Drop for ReducingSender<T> {
    fn drop(&mut self) {
        let waiter = {
            let mut shared = lock(&self.0);
            shared.closed = true;
            shared.waiter.take()
        };
        if let Some(waker) = waiter {
            waker.wake();
        }
    }
}

pub struct ReducingReceiver<T>(Arc<Mutex<Shared<T>>>);

fn take<T>(shared: &mut Shared<T>) -> Result<T, TryRecvError> {
    match shared.value.take() {
        None => match shared.closed {
            true => Err(TryRecvError::Closed),
            false => Err(TryRecvError::Empty)
        },
        Some(v) => Ok(v)
    }
}

impl<T> ReducingReceiver<T> {
    pub fn try_recv(&mut self) -> Result<T, TryRecvError> {
        take(&mut lock(&self.0))
    }

    pub fn recv(&mut self) -> impl Future<Output = Option<T>> + '_ {
        poll_fn(move |cx| {
            // Checking and registering under one lock, so no wake up gets lost
            let mut shared = lock(&self.0);
            match take(&mut shared) {
                Ok(v) => Poll::Ready(Some(v)),
                Err(TryRecvError::Closed) => Poll::Ready(None),
                Err(TryRecvError::Empty) => {
                    shared.waiter = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
    }
}

impl<T> Drop for ReducingReceiver<T> {
    fn drop(&mut self) {
        lock(&self.0).closed = true;
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TrySendError {
    Closed
}

impl Display for TrySendError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Channel is closed")
    }
}

impl Error for TrySendError {}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TryRecvError {
    Closed,
    Empty
}

impl Display for TryRecvError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            TryRecvError::Closed => write!(f, "Channel is closed"),
            TryRecvError::Empty => write!(f, "Channel is empty")
        }
    }
}

impl Error for TryRecvError {}
