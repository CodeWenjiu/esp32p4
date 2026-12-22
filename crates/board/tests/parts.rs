#![forbid(unsafe_code)]

use board::{Board, Button, Console, Display, Header, Io, Led, Model, Touch};
use core::cell::Cell;
use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use touch::{Controller as TouchController, Report};

#[derive(Debug, PartialEq)]
struct PinA(u8);
#[derive(Debug, PartialEq)]
struct PinB(u8);

struct TestButton;
impl Button for TestButton {
    fn is_pressed(&self) -> bool {
        false
    }
    async fn wait_for_press(&mut self) {}
    async fn wait_for_release(&mut self) {}
}
struct TestLed(bool);
impl Led for TestLed {
    fn set(&mut self, on: bool) {
        self.0 = on;
    }
    fn is_on(&self) -> bool {
        self.0
    }
}
struct TestConsole;
impl Console for TestConsole {
    type Error = !;
    fn try_read(&mut self, _buf: &mut [u8]) -> Result<usize, Self::Error> {
        Ok(0)
    }
}
struct NetA(bool);
struct NetB {
    channel: u8,
}

struct DisplayA<'a> {
    label: &'static str,
    log: &'a Cell<u8>,
}
impl Display for DisplayA<'_> {
    type Panel = &'static str;
    type Error = !;
    fn into_panel(
        self,
        reserve: impl FnOnce(usize) -> Option<&'static mut [u8]>,
    ) -> Result<Self::Panel, Self::Error> {
        self.log.set(self.log.get() | 1);
        let _ = reserve(0xc00);
        Ok(self.label)
    }
}
struct DisplayB<'a> {
    label: &'static str,
    log: &'a Cell<u8>,
}
impl Display for DisplayB<'_> {
    type Panel = &'static str;
    type Error = !;
    fn into_panel(
        self,
        reserve: impl FnOnce(usize) -> Option<&'static mut [u8]>,
    ) -> Result<Self::Panel, Self::Error> {
        self.log.set(self.log.get() | 1);
        let _ = reserve(0xc00);
        Ok(self.label)
    }
}

struct TestController(Report);
impl TouchController for TestController {
    type Error = !;
    async fn read(&mut self) -> Result<Report, Self::Error> {
        Ok(self.0)
    }
}
struct TouchA<'a> {
    log: &'a Cell<u8>,
}
impl Touch for TouchA<'_> {
    type Error = !;
    fn into_controller(self) -> Result<impl TouchController, Self::Error> {
        self.log.set(self.log.get() | 2);
        Ok(TestController(Report::Single {
            id: 1,
            x: 10,
            y: 20,
        }))
    }
}
struct TouchB<'a> {
    log: &'a Cell<u8>,
}
impl Touch for TouchB<'_> {
    type Error = !;
    fn into_controller(self) -> Result<impl TouchController, Self::Error> {
        self.log.set(self.log.get() | 2);
        Ok(TestController(Report::Released))
    }
}

struct TestSoc {
    timer: Cell<u32>,
    temperature: Cell<i16>,
}
impl TestSoc {
    fn new() -> Self {
        Self {
            timer: Cell::new(0),
            temperature: Cell::new(24),
        }
    }
}

/// A minimal board: devices hold only the pins it actually exposes.
struct Minimal {
    io: Header<PinA, 1>,
}
impl Model for Minimal {
    type Peripherals = [PinA; 1];
    type Soc = TestSoc;

    fn map(pins: Self::Peripherals) -> Board<Self> {
        Board {
            soc: TestSoc::new(),
            devices: Self {
                io: Header::new(pins),
            },
        }
    }
}

/// A full board with button, optional LED, console, and a board-specific network.
struct Basic<P, const N: usize, Net> {
    button: TestButton,
    led: Option<TestLed>,
    console: TestConsole,
    io: Header<P, N>,
    network: Net,
}
impl<P, const N: usize, Net> Model for Basic<P, N, Net> {
    type Peripherals = ([P; N], Option<TestLed>, Net);
    type Soc = TestSoc;

    fn map((pins, led, network): Self::Peripherals) -> Board<Self> {
        Board {
            soc: TestSoc::new(),
            devices: Self {
                button: TestButton,
                led,
                console: TestConsole,
                io: Header::new(pins),
                network,
            },
        }
    }
}

struct Screen<M, D, T> {
    base: M,
    display: D,
    touch: T,
}
impl<M: Model, D, T> Model for Screen<M, D, T> {
    type Peripherals = (M::Peripherals, D, T);
    type Soc = M::Soc;

    fn map((peripherals, display, touch): Self::Peripherals) -> Board<Self> {
        let Board { soc, devices: base } = Board::<M>::new(peripherals);
        Board {
            soc,
            devices: Self {
                base,
                display,
                touch,
            },
        }
    }
}

type BasicA = Basic<PinA, 2, NetA>;
type BasicB = Basic<PinB, 3, NetB>;
type ScreenA<'a> = Screen<BasicB, DisplayA<'a>, TouchA<'a>>;
type ScreenB<'a> = Screen<Basic<PinA, 1, NetA>, DisplayB<'a>, TouchB<'a>>;

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("future did not complete immediately"),
    }
}

fn app<B: Button, L: Led, C: Console>(button: &B, led: Option<&mut L>, console: &mut C) {
    assert!(!button.is_pressed());
    if let Some(led) = led {
        led.set(!led.is_on());
        assert!(led.is_on());
    }
    assert!(matches!(console.try_read(&mut []), Ok(0)));
}

fn screen_app<D, T>(display: D, touch: T, log: &Cell<u8>) -> (D::Panel, Report)
where
    D: Display,
    T: Touch,
{
    assert_eq!(log.get(), 0, "construction must not initialize");
    let panel = display
        .into_panel(|_| {
            log.set(log.get() | 4);
            None
        })
        .expect("panel");
    assert_eq!(
        log.get(),
        5,
        "panel should initialize and reserve callback before touch"
    );
    let mut touch = touch.into_controller().expect("touch");
    assert_eq!(log.get(), 7);
    let report = ready(touch.read()).expect("report");
    (panel, report)
}

#[test]
fn chip_resources_need_no_network_or_screen() {
    let Board { soc, mut devices } = Board::<Minimal>::new([PinA(3)]);
    let timer = soc.timer;
    timer.set(1);
    assert_eq!(soc.temperature.get(), 24);
    assert_eq!(devices.io.take(0), Some(PinA(3)));
    assert_eq!(devices.io.take(0), None);
    assert_eq!(timer.get(), 1);
}

#[test]
fn boards_expose_independent_owned_resources() {
    let mut a = Board::<BasicA>::new(([PinA(1), PinA(2)], Some(TestLed(false)), NetA(true)));
    let mut b = Board::<BasicB>::new(([PinB(10), PinB(11), PinB(12)], None, NetB { channel: 7 }));
    app(
        &a.devices.button,
        a.devices.led.as_mut(),
        &mut a.devices.console,
    );
    app(
        &b.devices.button,
        b.devices.led.as_mut(),
        &mut b.devices.console,
    );
    let net_a = a.devices.network;
    let net_b = b.devices.network;
    assert!(net_a.0);
    assert_eq!(net_b.channel, 7);
    assert!(a.devices.led.as_ref().is_some_and(|led| led.is_on()));
    assert!(b.devices.led.is_none());
    assert_eq!(a.devices.io.take(0), Some(PinA(1)));
    assert_eq!(a.devices.io.take(0), None);
    assert_eq!(a.devices.io.take(1), Some(PinA(2)));
    assert_eq!(a.devices.io.take(2), None);
    assert_eq!(b.devices.io.take(0), Some(PinB(10)));
    assert_eq!(b.devices.io.take(2), Some(PinB(12)));
    assert_eq!(b.devices.io.take(2), None);
    assert_eq!(b.devices.io.take(3), None);
}

#[test]
fn generic_app_handles_both_display_and_touch_combinations() {
    let log = Cell::new(0);
    let board = Board::<ScreenA<'_>>::new((
        (
            [PinB(10), PinB(11), PinB(12)],
            Some(TestLed(false)),
            NetB { channel: 7 },
        ),
        DisplayA {
            label: "panel-a",
            log: &log,
        },
        TouchA { log: &log },
    ));
    let (panel, report) = screen_app(board.devices.display, board.devices.touch, &log);
    let mut devices = board.devices.base;
    assert_eq!(panel, "panel-a");
    assert_eq!(
        report,
        Report::Single {
            id: 1,
            x: 10,
            y: 20,
        }
    );
    assert_eq!(devices.network.channel, 7);
    assert_eq!(devices.io.take(0), Some(PinB(10)));
    assert_eq!(devices.io.take(1), Some(PinB(11)));
    assert_eq!(devices.io.take(2), Some(PinB(12)));
    assert_eq!(devices.io.take(3), None);

    let log = Cell::new(0);
    let board = Board::<ScreenB<'_>>::new((
        ([PinA(5)], None, NetA(true)),
        DisplayB {
            label: "panel-b",
            log: &log,
        },
        TouchB { log: &log },
    ));
    let (panel, report) = screen_app(board.devices.display, board.devices.touch, &log);
    let mut devices = board.devices.base;
    assert_eq!(panel, "panel-b");
    assert_eq!(report, Report::Released);
    assert!(devices.network.0);
    assert_eq!(devices.io.take(0), Some(PinA(5)));
    assert_eq!(devices.io.take(1), None);
}
