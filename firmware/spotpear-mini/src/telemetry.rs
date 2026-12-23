//! Fixed-size diagnostic messages, independent of the PAC.
use p4_v1::Temperature;

pub fn decimal(field: &mut [u8], mut value: u32) {
    for byte in field.iter_mut().rev() {
        *byte = b'0' + (value % 10) as u8;
        value /= 10;
    }
}

pub fn packet(
    flash: bool,
    us: u32,
    irqs: u32,
    idle: u32,
    mhz: u32,
    temp: Option<Temperature>,
) -> [u8; 63] {
    let mut packet = *b"p4-v1 RAM us=0000000000 i=0000000000 w=0000000 b2=000 C=-----\r\n";
    if flash {
        packet[6..9].copy_from_slice(b"APP");
    }
    decimal(&mut packet[13..23], us);
    decimal(&mut packet[26..36], irqs);
    decimal(&mut packet[39..46], idle);
    decimal(&mut packet[50..53], mhz);
    if let Some(t) = temp {
        let value = t.tenths.unsigned_abs();
        if !t.calibrated {
            packet[54] = b'U';
        }
        packet[56] = if t.tenths < 0 { b'-' } else { b'+' };
        decimal(&mut packet[57..59], value / 10);
        packet[59] = b'.';
        packet[60] = b'0' + (value % 10) as u8;
    }
    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_short_usb_packet() {
        let t = Temperature::from_raw(120, Temperature::trim(0x10c));
        assert_eq!(
            &packet(true, u32::MAX, 123, 999_970, 90, t),
            b"p4-v1 APP us=4294967295 i=0000000123 w=0999970 b2=090 C=+33.3\r\n"
        );
        let t = Temperature::from_raw(40, None);
        assert_eq!(
            &packet(false, 0, 0, 0, 360, t),
            b"p4-v1 RAM us=0000000000 i=0000000000 w=0000000 b2=360 U=-03.0\r\n"
        );
        assert_eq!(&packet(false, 0, 0, 0, 90, None)[54..], b"C=-----\r\n");
    }
}
