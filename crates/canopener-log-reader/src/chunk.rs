//! Chunk header + payload iteration.

use canopener_log_codec::v1::Record;
use canopener_log_codec::{CHUNK_MAGIC, MAX_CHUNK_PAYLOAD};
use quick_protobuf::{BytesReader, MessageRead};
use std::io::Read;

use crate::{varint, Error};

#[derive(Debug)]
pub struct ChunkHeader {
    pub sequence: u32,
    pub payload_len: u32,
    pub record_count: u32,
    pub flags: u8,
}

impl ChunkHeader {
    pub fn last_chunk(&self) -> bool { self.flags & 0x01 != 0 }
    pub fn contains_session_end(&self) -> bool { self.flags & 0x02 != 0 }
}

/// Reads one chunk: header + payload + trailer CRC. On CRC mismatch or
/// truncation reports the condition. `hdr_buf` keeps the raw header so the
/// caller can rescan it when the header itself is rejected.
pub(crate) fn read_chunk<R: Read>(
    r: &mut R,
    hdr_buf: &mut [u8; 24],
) -> Result<Option<(ChunkHeader, Vec<Record>)>, Error> {
    let n = fill_as_much_as_possible(r, hdr_buf)?;
    if n == 0 {
        return Ok(None); // clean EOF
    }
    if n < 24 {
        return Err(Error::IncompleteTail);
    }

    let magic = u32::from_le_bytes([hdr_buf[0], hdr_buf[1], hdr_buf[2], hdr_buf[3]]);
    if magic != CHUNK_MAGIC {
        return Err(Error::ChunkHeaderCorrupted { reason: "magic" });
    }
    let hdr_crc = u32::from_le_bytes([hdr_buf[20], hdr_buf[21], hdr_buf[22], hdr_buf[23]]);
    let actual = crc32fast::hash(&hdr_buf[..20]);
    if actual != hdr_crc {
        return Err(Error::ChunkHeaderCorrupted { reason: "crc" });
    }

    let sequence = u32::from_le_bytes([hdr_buf[4], hdr_buf[5], hdr_buf[6], hdr_buf[7]]);
    let payload_len = u32::from_le_bytes([hdr_buf[8], hdr_buf[9], hdr_buf[10], hdr_buf[11]]);
    let record_count = u32::from_le_bytes([hdr_buf[12], hdr_buf[13], hdr_buf[14], hdr_buf[15]]);
    let flags = hdr_buf[16];

    if payload_len > MAX_CHUNK_PAYLOAD {
        return Err(Error::PayloadTooLarge(payload_len));
    }

    let mut payload = vec![0u8; payload_len as usize];
    read_exact(r, &mut payload)?;
    let mut trailer = [0u8; 4];
    read_exact(r, &mut trailer)?;
    let payload_crc = u32::from_le_bytes(trailer);
    let actual = crc32fast::hash(&payload);
    if actual != payload_crc {
        return Err(Error::ChunkPayloadCorrupted { sequence, record_count_claimed: record_count });
    }

    let records = decode_records(&payload)?;
    Ok(Some((ChunkHeader { sequence, payload_len, record_count, flags }, records)))
}

fn decode_records(payload: &[u8]) -> Result<Vec<Record>, Error> {
    let mut records = Vec::new();
    let mut off = 0;
    while off < payload.len() {
        let (rec_len, nread) = varint::decode_u32(&payload[off..])?;
        off += nread;
        let end = off.checked_add(rec_len as usize).ok_or(Error::RecordOverflow)?;
        if end > payload.len() {
            return Err(Error::RecordOverflow);
        }
        let body = strip_legacy_prefix(&payload[off..end]);
        let rec = Record::from_reader(&mut BytesReader::from_bytes(body), body)
            .map_err(|e| Error::ProtoDecode(e.to_string()))?;
        records.push(rec);
        off = end;
    }
    Ok(records)
}

/// Some files made before 2026-12-01 carry a second length prefix (spec §5.1).
///
/// The forms cannot be confused. A `Record` holds one length-delimited field, so
/// its first byte has wire type 2. In a legacy record that fits the same shape,
/// the extra length would be one more than a tag, giving wire type 3.
fn strip_legacy_prefix(record: &[u8]) -> &[u8] {
    let Ok((first, n)) = varint::decode_u32(record) else { return record };
    let rest = &record[n..];
    if first & 7 == 2 {
        if let Ok((len, m)) = varint::decode_u32(rest) {
            if rest.len() - m == len as usize {
                return record;
            }
        }
    }
    if first as usize == rest.len() { rest } else { record }
}

fn fill_as_much_as_possible<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<usize, Error> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => return Ok(filled),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Io(e.to_string())),
        }
    }
    Ok(filled)
}

fn read_exact<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<(), Error> {
    r.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::IncompleteTail
        } else {
            Error::Io(e.to_string())
        }
    })
}
