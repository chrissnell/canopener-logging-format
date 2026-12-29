//! Writes `.clg` files to any `std::io::Write`.
//!
//! Flushing to storage, file rotation and naming belong to the caller.

use std::io::{self, Write};

use canopener_log_codec::v1::{Record, SessionStart};
use canopener_log_codec::{
    CHUNK_MAGIC, CONTAINER_VERSION, FILE_MAGIC, MAX_CHUNK_PAYLOAD, MAX_SESSION_METADATA,
    TARGET_CHUNK_PAYLOAD,
};
use quick_protobuf::{MessageWrite, Writer};

/// Final chunk of a gracefully closed file.
pub const FLAG_LAST_CHUNK: u8 = 0x01;
/// Payload includes a `SessionEnd` record.
pub const FLAG_CONTAINS_SESSION_END: u8 = 0x02;

/// Encode a message without a length prefix.
pub fn encode_bare<M: MessageWrite>(msg: &M) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(msg.get_size());
    msg.write_message(&mut Writer::new(&mut out))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(out)
}

/// Collects length-prefixed records up to a fixed capacity.
pub struct Chunk {
    payload: Vec<u8>,
    capacity: usize,
    record_count: u32,
}

impl Default for Chunk {
    fn default() -> Self {
        Self::with_capacity(TARGET_CHUNK_PAYLOAD)
    }
}

impl Chunk {
    /// Allocates up front. Capacity is limited to the format's maximum payload.
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.min(MAX_CHUNK_PAYLOAD as usize);
        Self { payload: Vec::with_capacity(capacity), capacity, record_count: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.payload.is_empty()
    }

    pub fn record_count(&self) -> u32 {
        self.record_count
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Append one bare-encoded `Record`. Returns false, changing nothing, if it
    /// does not fit: write this chunk, reset it and retry.
    #[must_use]
    pub fn try_append(&mut self, record: &[u8]) -> bool {
        if record.len() > self.capacity {
            return false;
        }
        let len = record.len() as u32;
        if self.payload.len() + varint_len(len) + record.len() > self.capacity {
            return false;
        }
        push_varint(&mut self.payload, len);
        self.payload.extend_from_slice(record);
        self.record_count += 1;
        true
    }

    /// Encode and append one `Record`.
    pub fn try_append_record(&mut self, record: &Record) -> io::Result<bool> {
        Ok(self.try_append(&encode_bare(record)?))
    }

    /// Empty the chunk, keeping its allocation.
    pub fn reset(&mut self) {
        self.payload.clear();
        self.record_count = 0;
    }
}

/// Writes the file header, then numbered chunks.
pub struct FileWriter<W: Write> {
    inner: W,
    chunk_sequence: u32,
    bytes_written: u64,
}

impl<W: Write> FileWriter<W> {
    pub fn new(mut inner: W, session: &SessionStart) -> io::Result<Self> {
        let session = encode_bare(session)?;
        if session.is_empty() || session.len() > MAX_SESSION_METADATA as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SessionStart must encode to 1..=65536 bytes",
            ));
        }

        let mut prelude = [0u8; 16];
        prelude[0..4].copy_from_slice(&FILE_MAGIC.to_le_bytes());
        prelude[4..6].copy_from_slice(&CONTAINER_VERSION.to_le_bytes());
        prelude[8..12].copy_from_slice(&(session.len() as u32).to_le_bytes());
        let crc = crc32fast::hash(&prelude[..12]);
        prelude[12..16].copy_from_slice(&crc.to_le_bytes());

        inner.write_all(&prelude)?;
        inner.write_all(&session)?;
        inner.write_all(&crc32fast::hash(&session).to_le_bytes())?;
        Ok(Self { inner, chunk_sequence: 0, bytes_written: (16 + session.len() + 4) as u64 })
    }

    pub fn write_chunk(&mut self, chunk: &Chunk, flags: u8) -> io::Result<()> {
        let payload = chunk.payload();
        let mut header = [0u8; 24];
        header[0..4].copy_from_slice(&CHUNK_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&self.chunk_sequence.to_le_bytes());
        header[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        header[12..16].copy_from_slice(&chunk.record_count().to_le_bytes());
        header[16] = flags;
        let crc = crc32fast::hash(&header[..20]);
        header[20..24].copy_from_slice(&crc.to_le_bytes());

        self.inner.write_all(&header)?;
        self.inner.write_all(payload)?;
        self.inner.write_all(&crc32fast::hash(payload).to_le_bytes())?;
        self.chunk_sequence += 1;
        self.bytes_written += (24 + payload.len() + 4) as u64;
        Ok(())
    }

    /// File size so far, for rotation decisions.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}

fn varint_len(mut v: u32) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        n += 1;
        v >>= 7;
    }
    n
}

fn push_varint(buf: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        buf.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_then_refuses_without_growing() {
        let mut c = Chunk::with_capacity(1000);
        let mut n = 0;
        while c.try_append(&[0u8; 100]) {
            n += 1;
        }
        assert_eq!(n, 9);
        assert_eq!(c.record_count(), 9);
        assert_eq!(c.payload().len(), 909);
        c.reset();
        assert!(c.is_empty());
        assert_eq!(c.record_count(), 0);
    }

    #[test]
    fn two_byte_length_prefix() {
        let mut c = Chunk::default();
        assert!(c.try_append(&[0u8; 300]));
        assert_eq!(&c.payload()[..2], &[0xAC, 0x02]);
    }

    #[test]
    fn rejects_empty_session() {
        assert!(FileWriter::new(Vec::new(), &SessionStart::default()).is_err());
    }
}
