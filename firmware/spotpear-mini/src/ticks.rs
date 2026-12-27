//! Single producer and single waiter. Keep the sequence when a tick arrives
//! before registration so even a delayed or coalesced wake cannot hide a gap.
use atomic_waker::AtomicWaker;
use core::{
    future::poll_fn,
    sync::atomic::{AtomicU32, Ordering},
    task::Poll,
};

pub struct Ticks {
    count: AtomicU32,
    waiter: AtomicWaker,
}

impl Ticks {
    pub const fn new() -> Self {
        Self {
            count: AtomicU32::new(0),
            waiter: AtomicWaker::new(),
        }
    }

    pub fn signal(&self) {
        self.count.fetch_add(1, Ordering::Release);
        self.waiter.wake();
    }

    pub async fn after(&self, previous: u32) -> u32 {
        poll_fn(|cx| {
            self.waiter.register(cx.waker());
            let count = self.count.load(Ordering::Acquire);
            if count == previous {
                Poll::Pending
            } else {
                Poll::Ready(count)
            }
        })
        .await
    }
}

impl Default for Ticks {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::{
        pin::pin,
        sync::Arc,
        task::{Context, Wake, Waker},
    };

    #[derive(Default)]
    struct Counter(AtomicU32);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn preserves_early_ticks_and_wakes_registered_waiter_across_wrap() {
        let ticks = Ticks::new();
        let counter = Arc::new(Counter::default());
        let waker = Waker::from(counter.clone());
        let mut cx = Context::from_waker(&waker);
        ticks.count.store(u32::MAX - 2, Ordering::Relaxed);
        ticks.signal();
        ticks.signal();
        assert_eq!(
            pin!(ticks.after(u32::MAX - 2)).poll(&mut cx),
            Poll::Ready(u32::MAX)
        );
        let mut next = pin!(ticks.after(u32::MAX));
        assert!(next.as_mut().poll(&mut cx).is_pending());
        ticks.signal();
        assert_eq!(counter.0.load(Ordering::Relaxed), 1);
        assert_eq!(next.poll(&mut cx), Poll::Ready(0));
    }
}
