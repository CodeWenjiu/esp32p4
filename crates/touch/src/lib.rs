//! Heap-free touch input for single-pointer consumers.
#![no_std]
#![forbid(unsafe_code)]

pub mod st7123;

/// A controller sample, independent of the transport and register layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// No new sample. A previously reported contact may still be down.
    Unchanged,
    /// A fresh sample with no active contacts.
    Released,
    /// One contact in native panel coordinates. Its opaque ID is stable while
    /// the contact is tracked, but may be reused after release.
    Single { id: u8, x: u16, y: u16 },
    /// More than one contact; there is no unambiguous single pointer.
    Multiple,
}

pub trait Controller {
    type Error: core::fmt::Debug;

    /// Sample once without waiting for a new contact. A failed read does not
    /// indicate a release; consumers should cancel any in-progress gesture.
    fn read(&mut self) -> impl Future<Output = Result<Report, Self::Error>>;
}
