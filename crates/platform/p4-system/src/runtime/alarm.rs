//! One hardware alarm, one queue entry per Embassy task (including `select`).
use super::{OneShot, TaskTime};
use core::{cell::RefCell, task::Waker};
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time_driver::Driver;
use embassy_time_queue_utils::queue_integrated::Queue;
use esp_hal::{
    time::Instant,
    timer::{OneShotTimer, timg::Timer},
};

struct State {
    queue: Queue,
    armed: u64,
}

struct Clock {
    state: Mutex<CriticalSectionRawMutex, RefCell<State>>,
    earlier: Signal<CriticalSectionRawMutex, ()>,
}

// The integrated queue must be unique: its links live in the executor's task headers.
embassy_time_driver::time_driver_impl!(static CLOCK: Clock = Clock {
    state: Mutex::new(RefCell::new(State { queue: Queue::new(), armed: u64::MAX })),
    earlier: Signal::new(),
});

impl Driver for Clock {
    fn now(&self) -> u64 {
        Instant::now().duration_since_epoch().as_micros()
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        let earlier = self.state.lock(|state| {
            let mut state = state.borrow_mut();
            state.queue.schedule_wake(at, waker) && at < state.armed
        });
        if earlier {
            self.earlier.signal(());
        }
    }
}

/// Start once during executor initialization, before using [`crate::time`] delays.
/// The returned counter measures the alarm service task, not time spent asleep.
pub fn start_time(spawner: Spawner, timer: Timer<'static>) -> &'static TaskTime {
    static SERVICE: TaskTime = TaskTime::new();
    let timer = OneShotTimer::new(timer).into_async();
    spawner.spawn(alarm(timer, &SERVICE).expect("time driver already started"));
    &SERVICE
}

#[embassy_executor::task]
async fn alarm(mut timer: OneShot, cost: &'static TaskTime) {
    cost.measure(async {
        loop {
            // Consume stale signals *before* looking at the queue: an earlier
            // insertion after the snapshot must interrupt the pending alarm.
            CLOCK.earlier.reset();
            let at = CLOCK.state.lock(|state| {
                let mut state = state.borrow_mut();
                state.armed = state.queue.next_expiration(CLOCK.now());
                state.armed
            });
            if at == u64::MAX {
                CLOCK.earlier.wait().await;
            } else if let Some(us) = at.checked_sub(CLOCK.now()).filter(|n| *n > 0) {
                // Recheck absolute time after each chunk or preemption. The HAL
                // disables the old IRQ when its delay future is cancelled.
                let us = us.min(u64::from(u32::MAX)) as u32;
                select(CLOCK.earlier.wait(), timer.delay_micros_async(us)).await;
            }
        }
    })
    .await
}
