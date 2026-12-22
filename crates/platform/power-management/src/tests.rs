use super::*;
use core::cell::Cell;

fn activity(now_us: u64, idle_us: u32) -> Activity {
    Activity { now_us, idle_us }
}

fn tick(
    governor: &mut Governor,
    now_us: &mut u64,
    idle_us: &mut u32,
    elapsed_ms: u64,
    load: u8,
    floor: Speed,
) -> Option<Speed> {
    *now_us += elapsed_ms * 1000;
    let idle_delta = elapsed_ms * 1000 * u64::from(100 - load.min(100)) / 100;
    *idle_us = idle_us.wrapping_add(idle_delta as u32);
    governor.update(activity(*now_us, *idle_us), floor)
}

fn speed(mhz: u32) -> Speed {
    Speed::from_mhz(mhz).unwrap()
}

#[test]
fn only_whole_operating_points_are_accepted() {
    for mhz in [0, 80, 89, 91, 133, 399, 401, 410, u32::MAX] {
        assert_eq!(Speed::from_mhz(mhz), None);
    }
    assert_eq!(speed(90), Speed::MIN);
    assert_eq!(speed(200), Speed::BOOT);
    assert_eq!(speed(400), Speed::MAX);
}

#[test]
fn busy_percent_and_idle_wrap() {
    assert_eq!(busy_percent(0, 0), 0);
    assert_eq!(busy_percent(1000, 0), 100);
    assert_eq!(busy_percent(1000, 250), 75);
    assert_eq!(busy_percent(1000, 2000), 0);
    assert_eq!(busy_percent(3, 1), 67);

    let previous = activity(100, 50);
    assert_eq!(previous.busy_since(previous), None);
    assert_eq!(
        activity(101 + u64::from(u32::MAX), 50).busy_since(previous),
        None
    );
    assert_eq!(activity(1_100, 300).busy_since(previous), Some(75));

    let mut governor = Governor::new(activity(0, u32::MAX - 9_999));
    assert_eq!(
        governor.update(activity(100_000, 10_000), Speed::MIN),
        Some(speed(270))
    );
}

#[test]
fn windows_are_independent_and_light_load_reaches_minimum() {
    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    // A short call must not consume the 100 ms window.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 99, 100, Speed::MIN),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 1, 100, Speed::MIN),
        Some(speed(340))
    );

    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    for _ in 0..7 {
        assert_eq!(
            tick(&mut governor, &mut now, &mut idle, 100, 0, Speed::MIN),
            None
        );
    }
    // The long window finishes independently of the fast window phase.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 50, 0, Speed::MIN),
        Some(speed(90))
    );
    // An explicit minimum takes effect even before the next window.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 1, 0, Speed::BOOT),
        Some(speed(200))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, Speed::BOOT),
        None
    );
}

#[test]
fn short_peak_windows_raise_and_clamp_at_max() {
    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, Speed::MIN),
        Some(speed(90))
    );
    for (load, expected) in [(100, 150), (80, 200), (80, 270), (100, 400)] {
        assert_eq!(
            tick(&mut governor, &mut now, &mut idle, 100, load, Speed::MIN),
            Some(speed(expected))
        );
    }
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 100, Speed::MIN),
        None
    );
}

#[test]
fn thresholds_and_ratios() {
    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    // The 55..=65 band holds, including both edges.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 55, Speed::MIN),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 65, Speed::MIN),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 54, Speed::MIN),
        Some(speed(180))
    );
    // 180 * 66 / 60 = 198, rounded up to the next 10 MHz.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 66, Speed::MIN),
        Some(speed(200))
    );
    // 200 * 45 / 60 = 150.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 45, Speed::MIN),
        Some(speed(150))
    );
    // Short upshift triggers at 80%, not 79%.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 79, Speed::MIN),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 80, Speed::MIN),
        Some(speed(200))
    );
}

#[test]
fn holding_peak_resets_windows() {
    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 10, 100, Speed::MAX),
        Some(speed(400))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 500, 0, Speed::MAX),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 300, 0, Speed::MIN),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 450, 0, Speed::MIN),
        Some(speed(90))
    );
}

#[test]
fn light_load_downshifts_to_the_requested_floor() {
    let mut governor = Governor::new(activity(0, 0));
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 10, 100, Speed::MAX),
        Some(speed(400))
    );
    // 400 * 34 / 60 = 226.7, rounded up to 230.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 34, Speed::BOOT),
        Some(speed(230))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, Speed::BOOT),
        Some(speed(200))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, Speed::BOOT),
        None
    );
}

struct Fixture {
    now_us: Cell<u64>,
    idle_us: Cell<u32>,
    applied: Cell<Speed>,
    applies: Cell<u32>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            now_us: Cell::new(0),
            idle_us: Cell::new(0),
            applied: Cell::new(Speed::BOOT),
            applies: Cell::new(0),
        }
    }

    fn advance(&self, elapsed_ms: u64, load: u8) {
        self.now_us.set(self.now_us.get() + elapsed_ms * 1000);
        let idle_delta = elapsed_ms * 1000 * u64::from(100 - load.min(100)) / 100;
        self.idle_us
            .set(self.idle_us.get().wrapping_add(idle_delta as u32));
    }
}

impl Driver for &Fixture {
    fn activity(&self) -> Activity {
        activity(self.now_us.get(), self.idle_us.get())
    }

    fn apply(&mut self, target: Speed) {
        self.applied.set(target);
        self.applies.set(self.applies.get() + 1);
    }
}

#[test]
fn self_wakeup_load_and_idle_without_ui() {
    let fake = Fixture::new();
    let manager = PowerManager::new(&fake);
    assert_eq!(fake.applied.get(), Speed::BOOT);

    fake.advance(100, 100);
    manager.service();
    assert_eq!(fake.applied.get(), speed(340));

    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), Speed::MIN);
}

#[test]
fn same_level_guards_release_in_any_order() {
    let fake = Fixture::new();
    let manager = PowerManager::new(&fake);
    let mut first = manager.request_min_cpu(Speed::MIN);
    assert_eq!(fake.applied.get(), Speed::BOOT);
    first.set_min(speed(300));
    assert_eq!(fake.applied.get(), speed(300));
    let second = manager.request_min_cpu(speed(300));
    assert!(first.is_satisfied());
    assert!(second.is_satisfied());

    drop(second);
    assert_eq!(fake.applied.get(), speed(300));
    assert!(first.is_satisfied());
    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), speed(300));
    assert!(first.is_satisfied());

    drop(first);
    assert_eq!(fake.applied.get(), speed(300));
    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), Speed::MIN);
}

#[test]
fn nested_locks_defer_highest_min_and_service_lowers() {
    let fake = Fixture::new();
    let manager = PowerManager::new(&fake);
    assert!(!manager.is_bus_locked());
    let outer = manager.lock_bus();
    let inner = manager.lock_bus();
    let low = manager.request_min_cpu(speed(250));
    let mut high = manager.request_min_cpu(speed(350));
    assert_eq!(fake.applied.get(), Speed::BOOT);
    assert!(!low.is_satisfied());
    assert!(!high.is_satisfied());

    drop(outer);
    assert!(manager.is_bus_locked());
    assert_eq!(fake.applied.get(), Speed::BOOT);
    assert!(!high.is_satisfied());
    drop(inner);
    assert!(!manager.is_bus_locked());
    assert_eq!(fake.applied.get(), speed(350));
    assert!(high.is_satisfied());
    assert!(low.is_satisfied());

    high.set_min(speed(250));
    assert_eq!(fake.applied.get(), speed(350));
    drop(high);
    assert_eq!(fake.applied.get(), speed(350));
    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), speed(250));
    assert!(low.is_satisfied());
}

#[test]
fn lock_blocks_service_and_withdrawn_request_is_not_backfilled() {
    let fake = Fixture::new();
    let manager = PowerManager::new(&fake);
    fake.advance(100, 100);
    manager.service();
    assert_eq!(fake.applied.get(), speed(340));

    let lock = manager.lock_bus();
    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), speed(340));

    let request = manager.request_min_cpu(speed(400));
    assert!(!request.is_satisfied());
    drop(request);
    let applies = fake.applies.get();
    drop(lock);
    assert_eq!(fake.applied.get(), speed(340));
    assert_eq!(fake.applies.get(), applies);
}

#[test]
fn fixed_policy_applies_once_unless_already_booting() {
    let boot = Fixture::new();
    let _manager = PowerManager::with_policy(&boot, PowerPolicy::Fixed(Speed::BOOT));
    assert_eq!(boot.applied.get(), Speed::BOOT);
    assert_eq!(boot.applies.get(), 0);

    let fake = Fixture::new();
    let _manager = PowerManager::with_policy(&fake, PowerPolicy::Fixed(speed(300)));
    assert_eq!(fake.applied.get(), speed(300));
    assert_eq!(fake.applies.get(), 1);
}

#[test]
fn fixed_policy_ignores_service_requests_and_lock_release() {
    let fake = Fixture::new();
    let manager = PowerManager::with_policy(&fake, PowerPolicy::Fixed(speed(300)));
    assert_eq!(fake.applies.get(), 1);

    fake.advance(100, 100);
    manager.service();
    assert_eq!(fake.applied.get(), speed(300));
    assert_eq!(fake.applies.get(), 1);

    let mut low = manager.request_min_cpu(speed(200));
    assert!(low.is_satisfied());
    let high = manager.request_min_cpu(speed(400));
    assert!(!high.is_satisfied());
    low.set_min(Speed::BOOT);
    assert!(low.is_satisfied());
    low.set_min(speed(350));
    assert!(!low.is_satisfied());
    assert_eq!(fake.applied.get(), speed(300));
    assert_eq!(fake.applies.get(), 1);

    let lock = manager.lock_bus();
    drop(lock);
    assert_eq!(fake.applied.get(), speed(300));
    assert_eq!(fake.applies.get(), 1);
    drop(high);
    assert!(!low.is_satisfied());
    drop(low);

    fake.advance(750, 0);
    manager.service();
    assert_eq!(fake.applied.get(), speed(300));
    assert_eq!(fake.applies.get(), 1);
}
