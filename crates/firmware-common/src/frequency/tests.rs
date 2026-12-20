use super::*;

fn tick(
    governor: &mut Governor,
    now_ms: &mut u64,
    idle_us: &mut u32,
    elapsed_ms: u64,
    load: u8,
    interacting: bool,
    continuous: bool,
) -> Option<Speed> {
    *now_ms += elapsed_ms;
    let idle_delta = elapsed_ms * 1000 * u64::from(100 - load.min(100)) / 100;
    *idle_us = idle_us.wrapping_add(idle_delta as u32);
    governor.update(*now_ms, *idle_us, interacting, continuous)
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

    let mut governor = Governor::new(0, u32::MAX - 9_999);
    assert_eq!(governor.update(100, 10_000, false, false), Some(speed(270)));
}

#[test]
fn windows_are_independent_and_light_load_reaches_minimum() {
    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    // A short call must not consume the 100 ms window.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 99, 100, false, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 1, 100, false, false),
        Some(speed(340))
    );

    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    for _ in 0..7 {
        assert_eq!(
            tick(&mut governor, &mut now, &mut idle, 100, 0, false, false),
            None
        );
    }
    // The long window finishes independently of the fast window phase.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 50, 0, false, false),
        Some(speed(90))
    );
    // Playback lifts below-BOOT speeds immediately and keeps BOOT as its floor.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 1, 0, false, true),
        Some(speed(200))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, false, true),
        None
    );
}

#[test]
fn short_peak_windows_raise_and_clamp_at_max() {
    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, false, false),
        Some(speed(90))
    );
    for (load, expected) in [(100, 150), (80, 200), (80, 270), (100, 400)] {
        assert_eq!(
            tick(&mut governor, &mut now, &mut idle, 100, load, false, false),
            Some(speed(expected))
        );
    }
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 100, false, false),
        None
    );
}

#[test]
fn thresholds_and_ratios() {
    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    // The 55..=65 band holds, including both edges.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 55, false, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 65, false, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 54, false, false),
        Some(speed(180))
    );
    // 180 * 66 / 60 = 198, rounded up to the next 10 MHz.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 66, false, false),
        Some(speed(200))
    );
    // 200 * 45 / 60 = 150.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 45, false, false),
        Some(speed(150))
    );
    // Short upshift triggers at 80%, not 79%.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 79, false, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 100, 80, false, false),
        Some(speed(200))
    );
}

#[test]
fn touch_hold_and_release_resets_windows() {
    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 10, 100, true, false),
        Some(speed(400))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 500, 0, true, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 300, 0, false, false),
        None
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 450, 0, false, false),
        Some(speed(90))
    );
}

#[test]
fn continuous_playback_downshifts_to_floor() {
    let mut governor = Governor::new(0, 0);
    let (mut now, mut idle) = (0, 0);
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 10, 100, true, false),
        Some(speed(400))
    );
    // 400 * 34 / 60 = 226.7, rounded up to 230.
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 34, false, true),
        Some(speed(230))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, false, true),
        Some(speed(200))
    );
    assert_eq!(
        tick(&mut governor, &mut now, &mut idle, 750, 0, false, true),
        None
    );
}
