//! Adapt decoded timetable fields. All dates and times are already local (UTC+8).
use crate::{Attendance, Course, Error};

const fn year_start(year: u32) -> u32 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

const EPOCH: u32 = year_start(1970);
pub(super) const DAY_LIMIT: u32 = year_start(10_000) - EPOCH;

fn months(year: u32) -> [u32; 12] {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    [
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn decimal(text: &str) -> Option<u32> {
    if !text.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.parse().ok()
}

fn date(year: &str, month: &str, day: &str) -> Result<u32, Error> {
    let year = decimal(year).ok_or(Error::InvalidDate)?;
    let month = decimal(month).ok_or(Error::InvalidDate)?;
    let day = decimal(day).ok_or(Error::InvalidDate)?;
    if year < 1970 || !(1..=12).contains(&month) {
        return Err(Error::InvalidDate);
    }
    let lengths = months(year);
    let index = month as usize - 1;
    if !(1..=lengths[index]).contains(&day) {
        return Err(Error::InvalidDate);
    }
    Ok(year_start(year) - EPOCH + lengths[..index].iter().sum::<u32>() + day - 1)
}

/// Parse an eight-digit `yyyyMMdd` query date as days since local 1970-01-01.
pub fn parse_day(text: &str) -> Result<u32, Error> {
    if text.len() != 8 || !text.is_ascii() {
        return Err(Error::InvalidDate);
    }
    date(&text[..4], &text[4..6], &text[6..])
}

/// Encode the local day number for the `yyyyMMdd` query parameter.
pub fn format_day(day: u32) -> Result<[u8; 8], Error> {
    if day >= DAY_LIMIT {
        return Err(Error::InvalidDate);
    }
    // Ignoring leap days overestimates the year by at most six through 9999.
    let mut year = 1970 + day / 365;
    while year_start(year) > EPOCH + day {
        year -= 1;
    }
    let mut offset = EPOCH + day - year_start(year);
    let mut month = 1;
    for length in months(year) {
        if offset < length {
            break;
        }
        offset -= length;
        month += 1;
    }
    let mut value = year * 10_000 + month * 100 + offset + 1;
    let mut digits = [0; 8];
    for byte in digits.iter_mut().rev() {
        *byte = b'0' + (value % 10) as u8;
        value /= 10;
    }
    Ok(digits)
}

fn second(day: u32, text: &str) -> Result<u32, Error> {
    let b = text.as_bytes();
    if b.len() != 19 || !text.is_ascii() || [b[4], b[7], b[10], b[13], b[16]] != *b"-- ::" {
        return Err(Error::InvalidTime);
    }
    if date(&text[..4], &text[5..7], &text[8..10])? != day {
        return Err(Error::WrongDay);
    }
    let h = decimal(&text[11..13]).ok_or(Error::InvalidTime)?;
    let m = decimal(&text[14..16]).ok_or(Error::InvalidTime)?;
    let s = decimal(&text[17..]).ok_or(Error::InvalidTime)?;
    if h >= 24 || m >= 60 || s >= 60 {
        return Err(Error::InvalidTime);
    }
    Ok(h * 3600 + m * 60 + s)
}

impl Course {
    /// Decode a row for the requested day. Only pass `classBeginTime` and
    /// `classEndTime` as the window when the service or application policy
    /// explicitly permits that interval. No additional lead time is inferred.
    /// Reject the snapshot if any row fails to decode.
    pub fn from_fields(
        day: u32,
        id: &str,
        class_begin_time: &str,
        class_end_time: &str,
        sign_status: &str,
    ) -> Result<Self, Error> {
        if id.len() > 1 && id.starts_with('0') {
            return Err(Error::InvalidId);
        }
        let id = decimal(id).ok_or(Error::InvalidId)?;
        let opens_at = second(day, class_begin_time)?;
        let closes_at = second(day, class_end_time)?;
        if opens_at >= closes_at {
            return Err(Error::InvalidWindow(id));
        }
        let attendance = match sign_status {
            "1" => Attendance::Confirmed,
            "0" => Attendance::Unsigned,
            _ => Attendance::Unknown,
        };
        Ok(Self {
            id,
            opens_at,
            closes_at,
            attendance,
        })
    }
}
