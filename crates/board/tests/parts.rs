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

struct TestModel<P, const N: usize, Net, D, T> {
    led: Option<TestLed>,
    pins: [P; N],
    network: Net,
    display: D,
    touch: T,
}
impl<P, const N: usize, Net, D, T> Model for TestModel<P, N, Net, D, T> {
    type Peripherals = Self;
    type Button = TestButton;
    type Indicator = TestLed;
    type Console = TestConsole;
    type Io = Header<P, N>;
    type Network = Net;
    type Display = D;
    type Touch = T;
    type Graphics = ();
    type Extras = ();
    type Soc = TestSoc;
    type Psram = ();
    fn map(peripherals: Self) -> Board<Self> {
        Board {
            boot: TestButton,
            led: peripherals.led,
            debug_rx: TestConsole,
            io: Header::new(peripherals.pins),
            network: peripherals.network,
            display: peripherals.display,
            touch: peripherals.touch,
            graphics: (),
            extras: (),
            soc: TestSoc {
                timer: Cell::new(0),
                temperature: Cell::new(24),
            },
            psram: (),
        }
    }
}

type ModelA = TestModel<PinA, 2, NetA, (), ()>;
type ModelB = TestModel<PinB, 3, NetB, (), ()>;
type ScreenModelA<'a> = TestModel<PinB, 3, NetB, DisplayA<'a>, TouchA<'a>>;
type ScreenModelB<'a> = TestModel<PinA, 1, NetA, DisplayB<'a>, TouchB<'a>>;

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("future did not complete immediately"),
    }
}

fn app<M: Model>(board: &mut Board<M>) {
    assert!(!board.boot.is_pressed());
    if let Some(led) = board.led.as_mut() {
        led.set(!led.is_on());
        assert!(led.is_on());
    }
    assert!(matches!(board.debug_rx.try_read(&mut []), Ok(0)));
}

fn screen_app<M>(
    mut board: Board<M>,
    log: &Cell<u8>,
    expected_panel: &'static str,
    expected_report: Report,
) -> (M::Network, M::Io)
where
    M: Model,
    M::Display: Display,
    <M::Display as Display>::Panel: PartialEq<&'static str>,
    M::Touch: Touch,
{
    assert_eq!(log.get(), 0, "construction must not initialize");
    app(&mut board);
    let panel = board
        .display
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
    assert!(panel == expected_panel);
    let mut touch = board.touch.into_controller().expect("touch");
    assert_eq!(log.get(), 7);
    let report = ready(touch.read()).expect("report");
    assert_eq!(report, expected_report);
    (board.network, board.io)
}

#[test]
fn chip_resources_need_no_network_or_screen() {
    fn take_soc<M: Model<Soc = TestSoc>>(board: Board<M>) -> (TestSoc, M::Io) {
        (board.soc, board.io)
    }

    let (soc, mut io) = take_soc(Board::<TestModel<PinA, 1, (), (), ()>>::new(TestModel {
        led: None,
        pins: [PinA(3)],
        network: (),
        display: (),
        touch: (),
    }));
    let timer = soc.timer;
    timer.set(1);
    assert_eq!(soc.temperature.get(), 24);
    assert_eq!(io.take(0), Some(PinA(3)));
    assert_eq!(timer.get(), 1);
}

#[test]
fn boards_expose_independent_owned_resources() {
    let mut a = Board::<ModelA>::new(TestModel {
        led: Some(TestLed(false)),
        pins: [PinA(1), PinA(2)],
        network: NetA(true),
        display: (),
        touch: (),
    });
    let mut b = Board::<ModelB>::new(TestModel {
        led: None,
        pins: [PinB(10), PinB(11), PinB(12)],
        network: NetB { channel: 7 },
        display: (),
        touch: (),
    });
    app(&mut a);
    app(&mut b);
    let net_a = a.network;
    let net_b = b.network;
    assert!(net_a.0);
    assert_eq!(net_b.channel, 7);
    assert!(a.led.as_ref().is_some_and(|led| led.is_on()));
    assert!(b.led.is_none());
    assert_eq!(a.io.take(0), Some(PinA(1)));
    assert_eq!(a.io.take(0), None);
    assert_eq!(a.io.take(1), Some(PinA(2)));
    assert_eq!(a.io.take(2), None);
    assert_eq!(b.io.take(0), Some(PinB(10)));
    assert_eq!(b.io.take(2), Some(PinB(12)));
    assert_eq!(b.io.take(2), None);
    assert_eq!(b.io.take(3), None);
}

#[test]
fn generic_app_handles_both_display_and_touch_combinations() {
    let log = Cell::new(0);
    let (net, mut io) = screen_app(
        Board::<ScreenModelA<'_>>::new(TestModel {
            led: Some(TestLed(false)),
            pins: [PinB(10), PinB(11), PinB(12)],
            network: NetB { channel: 7 },
            display: DisplayA {
                label: "panel-a",
                log: &log,
            },
            touch: TouchA { log: &log },
        }),
        &log,
        "panel-a",
        Report::Single {
            id: 1,
            x: 10,
            y: 20,
        },
    );
    assert_eq!(net.channel, 7);
    assert_eq!(io.take(0), Some(PinB(10)));
    assert_eq!(io.take(1), Some(PinB(11)));
    assert_eq!(io.take(2), Some(PinB(12)));
    assert_eq!(io.take(3), None);

    let log = Cell::new(0);
    let (net, mut io) = screen_app(
        Board::<ScreenModelB<'_>>::new(TestModel {
            led: None,
            pins: [PinA(5)],
            network: NetA(true),
            display: DisplayB {
                label: "panel-b",
                log: &log,
            },
            touch: TouchB { log: &log },
        }),
        &log,
        "panel-b",
        Report::Released,
    );
    assert!(net.0);
    assert_eq!(io.take(0), Some(PinA(5)));
    assert_eq!(io.take(1), None);
}
