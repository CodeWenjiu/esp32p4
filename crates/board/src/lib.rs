//! Owned resources shared by ESP32-P4 board packages.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(target_os = "none")]
pub mod p4;

/// A BSP maps peripherals once. Only request individual capabilities in application code.
pub trait Board: Sized {
    type Button: Button;
    type Indicator: Led;
    type Console: Console;
    type Io: Io;
    type Network;
    type Onboard;
    type Runtime;
    type Entropy;

    fn into_parts(self) -> Parts<Self>;
}

/// Each field can move to its own task. `network` is the uninitialized transport,
/// and `onboard` groups the remaining devices specific to this board.
pub struct Parts<B: Board> {
    pub boot: B::Button,
    pub led: Option<B::Indicator>,
    pub debug_rx: B::Console,
    pub io: B::Io,
    pub network: B::Network,
    pub onboard: B::Onboard,
    pub runtime: B::Runtime,
    pub entropy: B::Entropy,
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

    /// Read available bytes without waiting. An empty FIFO returns `Ok(0)`.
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
