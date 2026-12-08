//! Lane 1 (`lib-async`) runtime implementation: `std.async` executor, timers, channels & TCP.
//!
//! Phase M7-0 provides a minimal zero-dependency single-threaded [`block_on`] executor so
//! `async def main()` runs cleanly out of the box. Lane 1 exclusively owns this file and upgrades
//! it to the full multi-threaded executor, timer wheel, `Task[T]`, `AsyncChannel`, and async TCP.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

struct ThreadWaker {
    thread: Thread,
}

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.thread.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.thread.unpark();
    }
}

/// Runs a [`Future`] to completion on the current thread (M7-0 minimal executor).
pub fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker {
        thread: thread::current(),
    }));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::park(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_executes_async_block() {
        let val = block_on(async {
            let a = async { 20 }.await;
            let b = async { 22 }.await;
            a + b
        });
        assert_eq!(val, 42);
    }
}
