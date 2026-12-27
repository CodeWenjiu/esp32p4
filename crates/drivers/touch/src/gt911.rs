//! Goodix GT911 native coordinates. No reset, configuration or INT pin required.
use crate::{Contacts, Controller, Point, Report};

const STATUS: u16 = 0x814e;
const POINTS: u16 = STATUS + 1;
const MAX: usize = 5;
const RECORD: usize = 8;

/// Register access; a report remains latched until the host clears STATUS.
pub trait Registers {
    type Error: core::fmt::Debug;
    fn read(&mut self, reg: u16, bytes: &mut [u8])
    -> impl Future<Output = Result<(), Self::Error>>;
    fn write(&mut self, reg: u16, value: u8) -> impl Future<Output = Result<(), Self::Error>>;
}

pub struct Gt911<I>(I);

impl<I: Registers> Gt911<I> {
    pub fn new(io: I) -> Self {
        Self(io)
    }

    pub async fn product_id(&mut self) -> Result<[u8; 4], I::Error> {
        let mut id = [0; 4];
        self.0.read(0x8140, &mut id).await?;
        Ok(id)
    }

    pub fn io_mut(&mut self) -> &mut I {
        &mut self.0
    }
}

impl<I: Registers> Controller for Gt911<I> {
    type Error = I::Error;

    async fn read(&mut self) -> Result<Report, Self::Error> {
        let mut status = [0];
        self.0.read(STATUS, &mut status).await?;
        if status[0] & 0x80 == 0 {
            return Ok(Report::Unchanged);
        }
        let count = usize::from(status[0] & 0x0f);
        let report = match count {
            0 => Report::Released,
            1..=MAX => {
                let mut records = [[0; RECORD]; MAX];
                // Four records fit a 32-byte I2C FIFO. Do not acknowledge
                // between reads, or the fifth point could belong to a new scan.
                for (i, chunk) in records[..count].chunks_mut(4).enumerate() {
                    self.0
                        .read(POINTS + (i * 4 * RECORD) as u16, chunk.as_flattened_mut())
                        .await?;
                }
                let mut points = [Point::new(0, 0, 0); MAX];
                for (point, &[id, xl, xh, yl, yh, ..]) in points.iter_mut().zip(&records[..count]) {
                    *point = Point::new(
                        id & 0x0f,
                        u16::from_le_bytes([xl, xh]),
                        u16::from_le_bytes([yl, yh]),
                    );
                }
                if let [Point { id, x, y }] = points[..count] {
                    Report::Single { id, x, y }
                } else {
                    Contacts::new(&points[..count]).map_or(Report::Multiple, Report::Contacts)
                }
            }
            _ => Report::Multiple,
        };
        self.0.write(STATUS, 0).await?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
