//! Small capabilities shared by firmware and runtimes without linking a board's drivers.
#![no_std]
#![forbid(unsafe_code)]

pub use p4_runtime::telemetry as metrics;

#[cfg(target_os = "none")]
pub mod p4;

/// A board model owns just the devices wired on that board. Consumers take
/// individual capabilities, so adding a device never changes another model.
///
/// A pin-only board needs neither a console nor any display or network drivers:
/// ```
/// use board_core::{Board, Header, Io, Model};
///
/// struct Breakout<P> { io: Header<P, 2> }
/// struct Timer;
/// impl<P> Model for Breakout<P> {
///     type Peripherals = (Timer, [P; 2]);
///     type Soc = Timer;
///
///     fn map((soc, pins): Self::Peripherals) -> Board<Self> {
///         Board { soc, devices: Self { io: Header::new(pins) } }
///     }
/// }
///
/// let Board { soc, mut devices } = Board::<Breakout<_>>::new((Timer, [1, 2]));
/// assert_eq!(devices.io.take(0), Some(1));
/// assert_eq!(devices.io.take(0), None);
/// ```
pub trait Model: Sized {
    type Peripherals;
    type Soc;

    fn map(peripherals: Self::Peripherals) -> Board<Self>;
}

/// Both halves can be destructured and moved independently, without a registry
/// or a borrow of the whole board surviving device initialization.
pub struct Board<M: Model> {
    pub soc: M::Soc,
    pub devices: M,
}

impl<M: Model> Board<M> {
    pub fn new(peripherals: M::Peripherals) -> Self {
        M::map(peripherals)
    }
}

/// Logical levels, before debouncing.
pub trait Button {
    fn is_pressed(&self) -> bool;
    fn wait_for_press(&mut self) -> impl Future<Output = ()>;
    fn wait_for_release(&mut self) -> impl Future<Output = ()>;
}

pub trait Led {
    fn set(&mut self, on: bool);
    fn is_on(&self) -> bool;
}

pub trait Console {
    type Error: core::fmt::Debug;
    fn try_read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error>;
}

/// Logical expansion pins. An unsupported or already claimed pin returns `None`.
pub trait Io {
    type Pin;
    fn take(&mut self, index: usize) -> Option<Self::Pin>;
}

pub struct Header<P, const N: usize>([Option<P>; N]);

impl<P, const N: usize> Header<P, N> {
    pub fn new(pins: [P; N]) -> Self {
        Self(pins.map(Some))
    }
}

impl<P, const N: usize> Io for Header<P, N> {
    type Pin = P;
    fn take(&mut self, index: usize) -> Option<P> {
        self.0.get_mut(index)?.take()
    }
}
