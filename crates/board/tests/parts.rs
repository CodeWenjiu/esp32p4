#![forbid(unsafe_code)]

use espp4_board::{Board, Button, Console, Header, Io, Led, Parts};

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

struct TestBoard<P, const N: usize, Net>(Option<TestLed>, [P; N], Net);
impl<P, const N: usize, Net> Board for TestBoard<P, N, Net> {
    type Button = TestButton;
    type Indicator = TestLed;
    type Console = TestConsole;
    type Io = Header<P, N>;
    type Network = Net;
    type Onboard = ();
    type Runtime = ();
    type Entropy = ();
    fn into_parts(self) -> Parts<Self> {
        Parts {
            boot: TestButton,
            led: self.0,
            debug_rx: TestConsole,
            io: Header::new(self.1),
            network: self.2,
            onboard: (),
            runtime: (),
            entropy: (),
        }
    }
}

fn app<B: Board>(parts: &mut Parts<B>) {
    assert!(!parts.boot.is_pressed());
    if let Some(led) = parts.led.as_mut() {
        led.set(!led.is_on());
        assert!(led.is_on());
    }
    assert!(matches!(parts.debug_rx.try_read(&mut []), Ok(0)));
}

#[test]
fn boards_expose_independent_owned_resources() {
    let mut a = TestBoard(Some(TestLed(false)), [PinA(1), PinA(2)], NetA(true)).into_parts();
    let mut b = TestBoard(None, [PinB(10), PinB(11), PinB(12)], NetB { channel: 7 }).into_parts();
    app(&mut a);
    app(&mut b);
    let net_a = a.network;
    let net_b = b.network;
    assert!(net_a.0);
    assert_eq!(net_b.channel, 7);
    assert!(a.led.as_ref().is_some_and(|led| led.is_on()));
    assert!(b.led.is_none());
    assert!(matches!(a.debug_rx.try_read(&mut []), Ok(0)));
    assert!(matches!(b.debug_rx.try_read(&mut []), Ok(0)));
    assert_eq!(a.io.take(0), Some(PinA(1)));
    assert_eq!(a.io.take(0), None);
    assert_eq!(a.io.take(1), Some(PinA(2)));
    assert_eq!(a.io.take(2), None);
    assert_eq!(b.io.take(0), Some(PinB(10)));
    assert_eq!(b.io.take(2), Some(PinB(12)));
    assert_eq!(b.io.take(2), None);
    assert_eq!(b.io.take(3), None);
}
