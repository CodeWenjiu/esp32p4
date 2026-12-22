//! Read-only ST7123 touch reports (also used by the ST7102 TDDI).
//! Register layout: Sitronix ST7123 TDDI Interface Protocol v01.11, §§6.6–6.7.

use crate::{Contacts, Controller, Point, Report};
use embedded_hal_async::i2c::I2c;

const ADDRESS: u8 = 0x55;
const MAX_TOUCHES: u16 = 0x0009;
const ADVANCED_INFO: u16 = 0x0010;
const COORDINATES: u16 = 0x0014;
const WITH_COORD: u8 = 1 << 3;
const RESET_REQUEST: u8 = 1 << 7;
const RECORD_SIZE: usize = 7;
const MAX_SLOTS: usize = 10;

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Bus(E),
    InvalidSlotCount(u8),
    ResetRequested,
}

pub struct St7123<I> {
    bus: I,
    slots: Option<usize>,
}

impl<I: I2c> St7123<I> {
    pub fn new(bus: I) -> Self {
        Self { bus, slots: None }
    }

    async fn read_register(
        &mut self,
        register: u16,
        data: &mut [u8],
    ) -> Result<(), Error<I::Error>> {
        self.bus
            .write_read(ADDRESS, &register.to_be_bytes(), data)
            .await
            .map_err(Error::Bus)
    }
}

impl<I: I2c> Controller for St7123<I> {
    type Error = Error<I::Error>;

    async fn read(&mut self) -> Result<Report, Self::Error> {
        // MAX_TOUCHES is a read-only capability (§6.7), not the active count.
        // Take it before awaiting so a cancelled or failed report invalidates it.
        let cached = self.slots.take();
        let mut status = [0];
        self.read_register(ADVANCED_INFO, &mut status).await?;
        if status[0] & RESET_REQUEST != 0 {
            return Err(Error::ResetRequested);
        }
        if status[0] & WITH_COORD == 0 {
            self.slots = cached;
            return Ok(Report::Unchanged);
        }

        let slots = if let Some(slots) = cached {
            slots
        } else {
            let mut count = [0];
            self.read_register(MAX_TOUCHES, &mut count).await?;
            let slots = usize::from(count[0]);
            if !(1..=MAX_SLOTS).contains(&slots) {
                return Err(Error::InvalidSlotCount(count[0]));
            }
            slots
        };
        // Reading the last byte of the last supported slot acknowledges the
        // update, even when all slots are empty or we only need one pointer.
        let mut buffer = [[0; RECORD_SIZE]; MAX_SLOTS];
        let records = &mut buffer[..slots];
        self.read_register(COORDINATES, records.as_flattened_mut())
            .await?;
        self.slots = Some(slots);
        let mut points = [Point::new(0, 0, 0); MAX_SLOTS];
        let mut count = 0;
        for (slot, &[xh, xl, yh, yl, ..]) in records.iter().enumerate() {
            if xh & 0x80 == 0 {
                continue;
            }

            points[count] = Point::new(
                slot as u8,
                u16::from_be_bytes([xh & 0x3f, xl]),
                u16::from_be_bytes([yh & 0x3f, yl]),
            );
            count += 1;
        }
        let contacts = &points[..count];
        match contacts {
            [] => Ok(Report::Released),
            [point] => Ok(Report::Single {
                id: point.id,
                x: point.x,
                y: point.y,
            }),
            _ => Ok(Contacts::new(contacts)
                .map(Report::Contacts)
                .unwrap_or(Report::Multiple)),
        }
    }
}

#[cfg(test)]
mod tests;
