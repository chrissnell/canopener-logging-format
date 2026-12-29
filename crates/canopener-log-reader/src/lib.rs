//! Streaming reader for CANopener log v1 files.

mod chunk;
mod header;
mod varint;

pub use canopener_log_codec::v1::*;
pub use canopener_log_codec::{
    CHUNK_MAGIC, CONTAINER_VERSION, FILE_MAGIC, MAX_CHUNK_PAYLOAD, MAX_SESSION_METADATA,
    TARGET_CHUNK_PAYLOAD,
};
pub use chunk::ChunkHeader;
pub use header::FileHeader;

use std::collections::VecDeque;
use std::io::{BufReader, Read};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bad magic: expected {expected:#x}, found {found:#x}")]
    BadMagic { expected: u32, found: u32 },
    #[error("unsupported container_version: {0}")]
    UnsupportedContainerVersion(u16),
    #[error("file header crc mismatch: expected {expected:#x}, got {actual:#x}")]
    HeaderCrc { expected: u32, actual: u32 },
    #[error("session metadata crc mismatch: expected {expected:#x}, got {actual:#x}")]
    SessionCrc { expected: u32, actual: u32 },
    #[error("invalid session_metadata_len: {0}")]
    InvalidSessionMetadataLen(u32),
    #[error("chunk header corrupted: {reason}")]
    ChunkHeaderCorrupted { reason: &'static str },
    #[error("chunk payload corrupted: seq={sequence} records_claimed={record_count_claimed}")]
    ChunkPayloadCorrupted { sequence: u32, record_count_claimed: u32 },
    #[error("chunk payload_len {0} exceeds spec maximum")]
    PayloadTooLarge(u32),
    #[error("varint overflow")]
    VarintOverflow,
    #[error("record overflow within chunk payload")]
    RecordOverflow,
    #[error("short read")]
    ShortRead,
    #[error("incomplete tail chunk")]
    IncompleteTail,
    #[error("proto decode error: {0}")]
    ProtoDecode(String),
    #[error("io error: {0}")]
    Io(String),
}

/// Yielded items from the reader.
#[derive(Debug)]
pub enum Item {
    Header(FileHeader),
    Chunk(ChunkHeader, Vec<Record>),
    IncompleteTail,
}

/// Recovery policy for corrupt chunks.
#[derive(Debug, Clone, Copy)]
pub enum OnCorruption {
    /// Stop at the first corrupt chunk.
    Halt,
    /// Report the corrupt chunk, then continue at the next readable one.
    Resync,
}

/// Byte source that can take back bytes already read, so a resync can rescan
/// the header it just rejected.
struct Rewind<R: Read> {
    inner: R,
    pending: VecDeque<u8>,
}

impl<R: Read> Rewind<R> {
    fn unread(&mut self, bytes: &[u8]) {
        for &b in bytes.iter().rev() {
            self.pending.push_front(b);
        }
    }

    /// Advance to the next chunk magic at any byte offset. False at EOF.
    fn seek_chunk_magic(&mut self) -> std::io::Result<bool> {
        let magic = CHUNK_MAGIC.to_le_bytes();
        let mut window = [0u8; 4];
        let mut filled = 0;
        let mut byte = [0u8; 1];
        loop {
            match self.read(&mut byte) {
                Ok(0) => return Ok(false),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            window.rotate_left(1);
            window[3] = byte[0];
            filled += 1;
            if filled >= 4 && window == magic {
                self.unread(&magic);
                return Ok(true);
            }
        }
    }
}

impl<R: Read> Read for Rewind<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            self.inner.read(buf)
        } else {
            self.pending.read(buf)
        }
    }
}

pub struct Reader<R: Read> {
    inner: Rewind<BufReader<R>>,
    /// Set after a rejected chunk header: scan for the next magic first.
    scan: bool,
    emitted_header: bool,
    policy: OnCorruption,
    done: bool,
}

impl<R: Read> Reader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner: Rewind { inner: BufReader::new(inner), pending: VecDeque::new() },
            scan: false,
            emitted_header: false, policy: OnCorruption::Halt, done: false }
    }

    pub fn with_policy(mut self, policy: OnCorruption) -> Self {
        self.policy = policy;
        self
    }
}

impl<R: Read> Iterator for Reader<R> {
    type Item = Result<Item, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done { return None; }
        if !self.emitted_header {
            self.emitted_header = true;
            return Some(match header::read_file_header(&mut self.inner) {
                Ok(h) => Ok(Item::Header(h)),
                Err(e) => { self.done = true; Err(e) }
            });
        }
        if std::mem::take(&mut self.scan) {
            match self.inner.seek_chunk_magic() {
                Ok(true) => {}
                Ok(false) => {
                    self.done = true;
                    return Some(Ok(Item::IncompleteTail));
                }
                Err(e) => {
                    self.done = true;
                    return Some(Err(Error::Io(e.to_string())));
                }
            }
        }
        let mut header = [0u8; 24];
        match chunk::read_chunk(&mut self.inner, &mut header) {
            Ok(Some((h, records))) => Some(Ok(Item::Chunk(h, records))),
            Ok(None) => { self.done = true; None }
            Err(Error::IncompleteTail) => {
                self.done = true;
                Some(Ok(Item::IncompleteTail))
            }
            Err(e) => {
                if matches!(self.policy, OnCorruption::Halt) || matches!(e, Error::Io(_)) {
                    self.done = true;
                } else if matches!(e, Error::ChunkHeaderCorrupted { .. } | Error::PayloadTooLarge(_)) {
                    // The length cannot be trusted. Rescan from the byte after
                    // the rejected header's start.
                    self.inner.unread(&header[1..]);
                    self.scan = true;
                }
                Some(Err(e))
            }
        }
    }
}
