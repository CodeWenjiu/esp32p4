//! Heap-free touch input for single- and multi-pointer consumers.
#![no_std]
#![forbid(unsafe_code)]

pub mod gt911;
pub mod st7123;

/// Maximum number of simultaneous contacts a reported sample can carry.
pub const MAX_CONTACTS: usize = 10;

/// One tracked contact in native panel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    /// Opaque contact ID, stable while tracked and reusable after release.
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

impl Point {
    pub const fn new(id: u8, x: u16, y: u16) -> Self {
        Self { id, x, y }
    }
}

/// Two or more distinct contacts in one heap-free report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contacts {
    points: [Point; MAX_CONTACTS],
    len: u8,
}

impl Contacts {
    /// Reject missing, single, duplicate-ID or over-capacity samples.
    pub fn new(points: &[Point]) -> Option<Self> {
        if !(2..=MAX_CONTACTS).contains(&points.len()) {
            return None;
        }
        for (index, point) in points.iter().enumerate() {
            if points[..index].iter().any(|other| other.id == point.id) {
                return None;
            }
        }
        let mut storage = [Point::new(0, 0, 0); MAX_CONTACTS];
        storage[..points.len()].copy_from_slice(points);
        Some(Self {
            points: storage,
            len: points.len() as u8,
        })
    }

    pub fn as_slice(&self) -> &[Point] {
        &self.points[..usize::from(self.len)]
    }
}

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
    /// Two or more contacts in native panel coordinates.
    Contacts(Contacts),
    /// More than one contact with no reliable multi-contact report.
    Multiple,
}

pub trait Controller {
    type Error: core::fmt::Debug;

    /// Sample once without waiting for a new contact. A failed read does not
    /// indicate a release; consumers should cancel any in-progress gesture.
    fn read(&mut self) -> impl Future<Output = Result<Report, Self::Error>>;
}
