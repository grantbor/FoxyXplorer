//! Little-endian packed fields used by classic RGN1 coordinate streams.
use crate::invalid;
use std::io;

pub(crate) struct Bits<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self { Self { bytes, position: 0 } }
    pub(crate) fn remaining(&self) -> usize { self.bytes.len() * 8 - self.position }
    pub(crate) fn take(&mut self, width: u8) -> io::Result<u32> {
        if width > 24 || usize::from(width) > self.remaining() {
            return Err(invalid("truncated RGN coordinate stream"));
        }
        let mut result = 0;
        let mut written = 0;
        while written < width {
            let offset = self.position % 8;
            let count = (width - written).min(8 - offset as u8);
            let mask = (1u32 << count) - 1;
            result |= ((u32::from(self.bytes[self.position / 8]) >> offset) & mask) << written;
            written += count;
            self.position += usize::from(count);
        }
        Ok(result)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Axis {
    width: u8,
    sign: i8, // 0: mixed, 1: nonnegative, -1: nonpositive
}

impl Axis {
    pub(crate) fn read(bits: &mut Bits<'_>, code: u8) -> io::Result<Self> {
        let sign = if bits.take(1)? == 0 { 0 } else if bits.take(1)? == 0 { 1 } else { -1 };
        let width = 2 + if code <= 9 { code } else { 2 * code - 9 } + u8::from(sign == 0);
        Ok(Self { width, sign })
    }
    pub(crate) fn width(self) -> u8 { self.width }

    pub(crate) fn delta(self, bits: &mut Bits<'_>, extra: bool) -> io::Result<i64> {
        if extra { bits.take(1)?; } // vertex/node flag, not part of the coordinate
        let mut value = i64::from(bits.take(self.width)?);
        if self.sign != 0 { return Ok(value * i64::from(self.sign)); }
        let half = 1i64 << (self.width - 1);
        // The most negative code is an escape. Each escape adds another
        // magnitude quantum, with the sign determined by the final code.
        let mut escapes = 0i64;
        while value == half {
            escapes += 1;
            value = i64::from(bits.take(self.width)?);
        }
        let extension = escapes * (half - 1);
        Ok(if value < half { value + extension } else { value - 2 * half - extension })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fields_cross_byte_boundaries_lsb_first() {
        let mut b = Bits::new(&[0b1010_1101, 0b1100_0110]);
        assert_eq!(b.take(3).unwrap(), 5);
        assert_eq!(b.take(7).unwrap(), 85);
        assert_eq!(b.take(6).unwrap(), 49);
        assert!(b.take(1).is_err());
    }
    #[test]
    fn mixed_sign_and_repeated_escapes() {
        let a = Axis { width: 3, sign: 0 };
        // LSB-first fields: 4,4,2 and 4,5.
        let mut b = Bits::new(&[0xa4, 0x58]);
        assert_eq!(a.delta(&mut b, false).unwrap(), 8);
        assert_eq!(a.delta(&mut b, false).unwrap(), -6);
    }
    #[test]
    fn truncated_escape_fails_without_recursion() {
        let a = Axis { width: 4, sign: 0 };
        assert!(a.delta(&mut Bits::new(&[0x88]), false).is_err());
    }
}
