//! LEB128 varint decode for the inner record-length prefix in chunk payloads.

use crate::Error;

/// Decode a protobuf LEB128 varint from `buf`. Returns (value, bytes_consumed).
/// Errors on overflow (value > u32::MAX) and on buffer too short.
pub(crate) fn decode_u32(buf: &[u8]) -> Result<(u32, usize), Error> {
    let mut result: u64 = 0;
    for (i, &b) in buf.iter().take(5).enumerate() {
        result |= ((b & 0x7F) as u64) << (7 * i);
        if b & 0x80 == 0 {
            if result > u32::MAX as u64 {
                return Err(Error::VarintOverflow);
            }
            return Ok((result as u32, i + 1));
        }
    }
    if buf.len() >= 5 {
        Err(Error::VarintOverflow)
    } else {
        Err(Error::ShortRead)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_known_vectors() {
        assert_eq!(decode_u32(&[0x00]).unwrap(), (0, 1));
        assert_eq!(decode_u32(&[0x01]).unwrap(), (1, 1));
        assert_eq!(decode_u32(&[0x7F]).unwrap(), (127, 1));
        assert_eq!(decode_u32(&[0xAC, 0x02]).unwrap(), (300, 2));
        assert_eq!(decode_u32(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).unwrap(), (u32::MAX, 5));
    }

    #[test]
    fn rejects_overflow() {
        assert!(matches!(decode_u32(&[0xFF, 0xFF, 0xFF, 0xFF, 0x10]), Err(Error::VarintOverflow)));
    }

    #[test]
    fn rejects_short_read() {
        assert!(matches!(decode_u32(&[0x80]), Err(Error::ShortRead)));
    }
}
