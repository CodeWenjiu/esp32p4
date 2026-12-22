//! Small capabilities shared by firmware and runtimes without linking a board's drivers.
#![no_std]
#![forbid(unsafe_code)]

pub mod metrics;

#[cfg(target_os = "none")]
pub mod p4;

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
