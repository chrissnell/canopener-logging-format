//! FileHeader (16-byte fixed prelude + SessionStart blob + trailing CRC).

use canopener_log_codec::v1::SessionStart;
use canopener_log_codec::{CONTAINER_VERSION, FILE_MAGIC, MAX_SESSION_METADATA};
use quick_protobuf::{BytesReader, MessageRead};
use std::io::Read;

use crate::{varint, Error};

#[derive(Debug)]
pub struct FileHeader {
    pub container_version: u16,
    pub header_flags: u16,
    pub session: SessionStart,
}

pub(crate) fn read_file_header<R: Read>(r: &mut R) -> Result<FileHeader, Error> {
    let mut prelude = [0u8; 16];
    read_exact(r, &mut prelude)?;

    let magic = u32::from_le_bytes([prelude[0], prelude[1], prelude[2], prelude[3]]);
    if magic != FILE_MAGIC {
        return Err(Error::BadMagic { expected: FILE_MAGIC, found: magic });
    }
    let container_version = u16::from_le_bytes([prelude[4], prelude[5]]);
    if container_version > CONTAINER_VERSION {
        return Err(Error::UnsupportedContainerVersion(container_version));
    }
    let header_flags = u16::from_le_bytes([prelude[6], prelude[7]]);
    let session_len = u32::from_le_bytes([prelude[8], prelude[9], prelude[10], prelude[11]]);
    let header_crc = u32::from_le_bytes([prelude[12], prelude[13], prelude[14], prelude[15]]);

    let actual = crc32fast::hash(&prelude[..12]);
    if actual != header_crc {
        return Err(Error::HeaderCrc { expected: header_crc, actual });
    }
    if session_len == 0 || session_len > MAX_SESSION_METADATA {
        return Err(Error::InvalidSessionMetadataLen(session_len));
    }

    let mut sess_bytes = vec![0u8; session_len as usize];
    read_exact(r, &mut sess_bytes)?;

    let mut trailer = [0u8; 4];
    read_exact(r, &mut trailer)?;
    let sess_crc = u32::from_le_bytes(trailer);
    let actual = crc32fast::hash(&sess_bytes);
    if actual != sess_crc {
        return Err(Error::SessionCrc { expected: sess_crc, actual });
    }

    // Decode as a bare message (no outer varint length prefix) per
    // log-format-v1.md §3. `deserialize_from_slice` would expect a
    // length-delimited encoding; use `from_reader` on a BytesReader instead.
    let body = strip_legacy_prefix(&sess_bytes);
    let mut br = BytesReader::from_bytes(body);
    let session = SessionStart::from_reader(&mut br, body)
        .map_err(|e| Error::ProtoDecode(e.to_string()))?;

    Ok(FileHeader { container_version, header_flags, session })
}

/// Some files made before 2026-12-01 carry a length prefix here (spec §5.1).
///
/// A normal blob starts `08 01` (schema_version = 1); a legacy one starts with
/// the length of the rest, followed by that `08 01`.
fn strip_legacy_prefix(blob: &[u8]) -> &[u8] {
    match varint::decode_u32(blob) {
        Ok((len, n)) if len as usize == blob.len() - n && blob[n..].starts_with(&[0x08, 0x01]) => {
            &blob[n..]
        }
        _ => blob,
    }
}

fn read_exact<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<(), Error> {
    r.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::ShortRead
        } else {
            Error::Io(e.to_string())
        }
    })
}
