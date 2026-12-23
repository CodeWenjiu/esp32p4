use super::{Activity, Governor, Speed};
use core::cell::RefCell;

/// Exclusive clock writer. The activity timebase must not scale with the CPU
/// clock. Driver methods must not re-enter the manager.
pub trait Driver {
    fn initial_speed(&self) -> Speed {
        Speed::BOOT
    }

    /// Round up to a supported rate, saturating at the hardware maximum.
    fn select(request: Speed) -> Speed {
        request
    }
    fn activity(&self) -> Activity;
    fn apply(&mut self, target: Speed);
}

/// Fixed clocks ignore load and minimum requests, including requests above the fixed rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerPolicy {
    #[default]
    Dynamic,
    Fixed(Speed),
}

/// Share by reference between tasks on one foreground executor only. The
/// shared handle is not `Send` or `Sync`; no borrow spans a yield.
pub struct PowerManager<D> {
    state: RefCell<State<D>>,
}

const SPEED_COUNT: usize = (Speed::MAX.0 - Speed::MIN.0 + 1) as usize;

struct State<D> {
    driver: D,
    policy: PowerPolicy,
    governor: Governor,
    requests: [u16; SPEED_COUNT],
    floor: Speed,
    bus_locks: u16,
}

impl<D: Driver> PowerManager<D> {
    pub fn new(driver: D) -> Self {
        Self::with_policy(driver, PowerPolicy::default())
    }

    /// Set a fixed rate before giving out handles or starting bus transactions.
    pub fn with_policy(mut driver: D, policy: PowerPolicy) -> Self {
        let mut governor = Governor::at(driver.activity(), driver.initial_speed());
        if let PowerPolicy::Fixed(request) = policy {
            let speed = D::select(request);
            if speed != governor.speed {
                driver.apply(speed);
                governor.speed = speed;
            }
        }
        Self {
            state: RefCell::new(State {
                governor,
                policy,
                driver,
                requests: [0; SPEED_COUNT],
                floor: Speed::MIN,
                bus_locks: 0,
            }),
        }
    }

    pub fn speed(&self) -> Speed {
        self.state.borrow().governor.speed
    }

    pub fn activity(&self) -> Activity {
        self.state.borrow().driver.activity()
    }

    /// Call between executor polls and on return from WFI, never from the ISR.
    /// No dedicated timer is needed, even when tasks continually self-wake.
    pub fn service(&self) {
        let mut state = self.state.borrow_mut();
        if state.bus_locks == 0 {
            state.update();
        }
    }

    /// With dynamic clocks, raise synchronously unless a bus lock is active. In that case
    /// the request is pending until the last lock drops (see [`CpuRequest::is_satisfied`]).
    pub fn request_min_cpu(&self, floor: Speed) -> CpuRequest<'_, D> {
        let mut request = CpuRequest {
            power: self,
            floor: Speed::MIN,
        };
        request.set_min(floor);
        request
    }

    /// Snapshot for synchronous work on the same executor. Not a reservation
    /// across an await point.
    pub fn is_bus_locked(&self) -> bool {
        self.state.borrow().bus_locks != 0
    }

    /// Freeze the current clock tree across a timing-sensitive transaction.
    /// Acquire before starting I/O and keep until the transfer has drained.
    pub fn lock_bus(&self) -> BusLock<'_, D> {
        let mut state = self.state.borrow_mut();
        state.bus_locks = state.bus_locks.checked_add(1).expect("too many bus locks");
        BusLock(self)
    }
}

impl<D: Driver> State<D> {
    fn update(&mut self) {
        if self.policy == PowerPolicy::Dynamic
            && let Some(speed) =
                self.governor
                    .update_for(self.driver.activity(), self.floor, D::select)
        {
            self.driver.apply(speed);
        }
    }

    // A raised floor must cover work in this very poll. Lowering a floor only
    // restores the load policy; it must not downclock another busy task.
    fn boost_if_needed(&mut self) {
        if self.bus_locks == 0 && self.floor > self.governor.speed {
            self.update();
        }
    }
}

#[must_use = "the minimum frequency is requested only while the guard is alive"]
pub struct CpuRequest<'a, D: Driver> {
    power: &'a PowerManager<D>,
    floor: Speed,
}

impl<D: Driver> CpuRequest<'_, D> {
    /// Replace this task's request without releasing any other task's floor.
    pub fn set_min(&mut self, floor: Speed) {
        if self.floor == floor {
            return;
        }
        let mut state = self.power.state.borrow_mut();
        let index = |speed: Speed| usize::from(speed.0 - Speed::MIN.0);
        if floor != Speed::MIN {
            let count = &mut state.requests[index(floor)];
            *count = count.checked_add(1).expect("too many CPU requests");
        }
        if self.floor != Speed::MIN {
            state.requests[index(self.floor)] -= 1;
        }
        self.floor = floor;
        // Scan only when a request changes, not on every poll or wakeup.
        let highest = state.requests.iter().rposition(|&n| n != 0).unwrap_or(0);
        state.floor = Speed(Speed::MIN.0 + highest as u8);
        state.boost_if_needed();
    }

    pub fn is_satisfied(&self) -> bool {
        self.power.state.borrow().governor.speed >= self.floor
    }
}

impl<D: Driver> Drop for CpuRequest<'_, D> {
    fn drop(&mut self) {
        self.set_min(Speed::MIN);
    }
}

#[must_use = "keep the lock until bus-sensitive work has finished"]
pub struct BusLock<'a, D: Driver>(&'a PowerManager<D>);

impl<D: Driver> Drop for BusLock<'_, D> {
    fn drop(&mut self) {
        let mut state = self.0.state.borrow_mut();
        state.bus_locks -= 1;
        state.boost_if_needed();
    }
}
