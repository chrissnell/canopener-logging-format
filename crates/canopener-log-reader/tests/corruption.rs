//! Negative/tolerance tests: corrupt inputs must yield the right Error variants.

use std::io::Cursor;

use canopener_log_reader::{Error, Item, OnCorruption, Reader};

use canopener_log_codec::v1::{mod_Record::OneOfpayload, Record, SessionDescription, SessionStart, TimePulse};
use quick_protobuf::{MessageWrite, Writer, serialize_into_vec};

// ---------------------------------------------------------------------------
// byte-building helpers (same pattern as golden.rs / round_trip.rs)
// ---------------------------------------------------------------------------

fn length_prefixed(rec: &Record) -> Vec<u8> {
    // serialize_into_vec adds the single length prefix of spec §5.
    serialize_into_vec(rec).unwrap()
}

fn le32(v: u32) -> [u8; 4] { v.to_le_bytes() }
fn le16(v: u16) -> [u8; 2] { v.to_le_bytes() }
fn crc32(data: &[u8]) -> u32 { crc32fast::hash(data) }

fn build_session_bytes(session: &SessionStart) -> Vec<u8> {
    // Spec §3: SessionStart on disk is a bare message (no outer varint
    // length prefix). `serialize_into_vec` would prepend one.
    let mut out = Vec::with_capacity(session.get_size());
    let mut w = Writer::new(&mut out);
    session.write_message(&mut w).unwrap();
    out
}

/// Build a valid 16-byte prelude + sess_bytes + sess_crc block.
fn build_valid_file_header(session: &SessionStart) -> Vec<u8> {
    let sess_bytes = build_session_bytes(session);
    let sess_len = sess_bytes.len() as u32;

    let mut prelude = [0u8; 16];
    prelude[0..4].copy_from_slice(&le32(canopener_log_codec::FILE_MAGIC));
    prelude[4..6].copy_from_slice(&le16(1));
    prelude[6..8].copy_from_slice(&le16(0));
    prelude[8..12].copy_from_slice(&le32(sess_len));
    let hdr_crc = crc32(&prelude[..12]);
    prelude[12..16].copy_from_slice(&le32(hdr_crc));
    let sess_crc = crc32(&sess_bytes);

    let mut out = prelude.to_vec();
    out.extend_from_slice(&sess_bytes);
    out.extend_from_slice(&le32(sess_crc));
    out
}

fn minimal_session() -> SessionStart {
    SessionStart {
        schema_version: 1,
        container_version: 1,
        session_id: vec![0xCCu8; 16],
        ..Default::default()
    }
}

fn build_chunk(records: &[Record], sequence: u32, flags: u8) -> Vec<u8> {
    let mut payload = Vec::new();
    for rec in records {
        payload.extend_from_slice(&length_prefixed(rec));
    }
    let payload_len = payload.len() as u32;
    let payload_crc = crc32(&payload);

    let mut hdr = [0u8; 24];
    hdr[0..4].copy_from_slice(&le32(canopener_log_codec::CHUNK_MAGIC));
    hdr[4..8].copy_from_slice(&le32(sequence));
    hdr[8..12].copy_from_slice(&le32(payload_len));
    hdr[12..16].copy_from_slice(&le32(records.len() as u32));
    hdr[16] = flags;
    let hdr_crc = crc32(&hdr[..20]);
    hdr[20..24].copy_from_slice(&le32(hdr_crc));

    let mut out = hdr.to_vec();
    out.extend_from_slice(&payload);
    out.extend_from_slice(&le32(payload_crc));
    out
}

// ---------------------------------------------------------------------------
// test: bad magic in file header
// ---------------------------------------------------------------------------

#[test]
fn bad_file_magic() {
    let mut file = build_valid_file_header(&minimal_session());
    // Corrupt the magic bytes at offset 0
    file[0] = 0xDE;
    file[1] = 0xAD;
    file[2] = 0xBE;
    file[3] = 0xEF;

    let mut reader = Reader::new(Cursor::new(file));
    let result = reader.next().unwrap();
    // With a bad magic the header CRC over bytes 0..12 also fails, so we may
    // get either BadMagic or HeaderCrc depending on which check comes first.
    assert!(
        matches!(result, Err(Error::BadMagic { .. }) | Err(Error::HeaderCrc { .. })),
        "unexpected result: {:?}",
        result
    );
}

// ---------------------------------------------------------------------------
// test: flipped header CRC byte
// ---------------------------------------------------------------------------

#[test]
fn flipped_header_crc() {
    let mut file = build_valid_file_header(&minimal_session());
    // The header_crc is at bytes 12..16; flip byte 12
    file[12] ^= 0xFF;

    let mut reader = Reader::new(Cursor::new(file));
    let result = reader.next().unwrap();
    assert!(
        matches!(result, Err(Error::HeaderCrc { .. })),
        "unexpected result: {:?}",
        result
    );
}

// ---------------------------------------------------------------------------
// test: flipped session CRC byte
// ---------------------------------------------------------------------------

#[test]
fn flipped_session_crc() {
    let session = minimal_session();
    let mut file = build_valid_file_header(&session);

    // session_crc is the last 4 bytes of the file header block
    let last = file.len() - 1;
    file[last] ^= 0xFF;

    let mut reader = Reader::new(Cursor::new(file));
    let result = reader.next().unwrap();
    assert!(
        matches!(result, Err(Error::SessionCrc { .. })),
        "unexpected result: {:?}",
        result
    );
}

// ---------------------------------------------------------------------------
// test: clean EOF after file header (zero chunks)
// ---------------------------------------------------------------------------

#[test]
fn clean_eof_after_header() {
    let file = build_valid_file_header(&minimal_session());

    let mut reader = Reader::new(Cursor::new(file));

    // First next() should yield the header
    let item = reader.next().unwrap().unwrap();
    assert!(matches!(item, Item::Header(_)));

    // Second next() should be None (clean EOF)
    assert!(reader.next().is_none());
}

// ---------------------------------------------------------------------------
// test: chunk header declares 100-byte payload but stream truncates
// ---------------------------------------------------------------------------

#[test]
fn truncated_chunk_payload() {
    let session = minimal_session();
    let mut file = build_valid_file_header(&session);

    // Build a valid chunk but truncate the payload
    let rec = Record {
        payload: OneOfpayload::pulse(TimePulse { esp_mono_us: 1, sequence: 1 }),
    };
    let chunk = build_chunk(&[rec], 0, 0);

    // Keep only the 24-byte chunk header; drop payload + trailer
    file.extend_from_slice(&chunk[..24]);
    // Append just 10 bytes (not the full payload)
    file.extend_from_slice(&[0u8; 10]);

    let mut reader = Reader::new(Cursor::new(file));
    reader.next().unwrap().unwrap(); // header

    let result = reader.next().unwrap();
    assert!(
        matches!(result, Ok(Item::IncompleteTail) | Err(Error::IncompleteTail)),
        "expected IncompleteTail, got {:?}",
        result
    );
}

// ---------------------------------------------------------------------------
// test: chunk header declares payload_len = 2 MiB (> 1 MiB max)
// ---------------------------------------------------------------------------

#[test]
fn oversize_payload_len() {
    let session = minimal_session();
    let mut file = build_valid_file_header(&session);

    // Craft a chunk header with an oversize payload_len (2 MiB)
    let oversize: u32 = 2 * 1024 * 1024;
    let mut hdr = [0u8; 24];
    hdr[0..4].copy_from_slice(&le32(canopener_log_codec::CHUNK_MAGIC));
    hdr[4..8].copy_from_slice(&le32(0));           // sequence
    hdr[8..12].copy_from_slice(&le32(oversize));    // payload_len = 2 MiB
    hdr[12..16].copy_from_slice(&le32(0));          // record_count
    hdr[16] = 0;                                    // flags
    let hdr_crc = crc32(&hdr[..20]);
    hdr[20..24].copy_from_slice(&le32(hdr_crc));

    file.extend_from_slice(&hdr);
    // No payload bytes — reader should reject before reading them

    let mut reader = Reader::new(Cursor::new(file));
    reader.next().unwrap().unwrap(); // header

    let result = reader.next().unwrap();
    assert!(
        matches!(result, Err(Error::PayloadTooLarge(2097152))),
        "expected PayloadTooLarge(2097152), got {:?}",
        result
    );
}

// ---------------------------------------------------------------------------
// resync policy
// ---------------------------------------------------------------------------

fn pulse_chunk(sequence: u32) -> Vec<u8> {
    let rec = Record {
        payload: OneOfpayload::pulse(TimePulse { esp_mono_us: 1, sequence }),
    };
    build_chunk(&[rec], sequence, 0)
}

/// Sequences of the good chunks, and how many errors were reported.
fn read_all(file: Vec<u8>, policy: OnCorruption) -> (Vec<u32>, usize) {
    let (mut good, mut errors) = (Vec::new(), 0);
    for item in Reader::new(Cursor::new(file)).with_policy(policy) {
        match item {
            Ok(Item::Chunk(h, _)) => good.push(h.sequence),
            Ok(_) => {}
            Err(_) => errors += 1,
        }
    }
    (good, errors)
}

#[test]
fn resync_skips_corrupt_payload() {
    let mut file = build_valid_file_header(&minimal_session());
    let mut bad = pulse_chunk(1);
    bad[24] ^= 0xFF;
    file.extend(pulse_chunk(0));
    file.extend(bad);
    file.extend(pulse_chunk(2));
    assert_eq!(read_all(file.clone(), OnCorruption::Resync), (vec![0, 2], 1));
    assert_eq!(read_all(file, OnCorruption::Halt), (vec![0], 1));
}

#[test]
fn resync_finds_next_chunk_after_corrupt_header() {
    // Corrupt the magic, then the length, so the scan cannot rely on either.
    for offset in [0, 8] {
        let mut file = build_valid_file_header(&minimal_session());
        let mut bad = pulse_chunk(1);
        bad[offset] ^= 0xFF;
        file.extend(pulse_chunk(0));
        file.extend(bad);
        file.extend(pulse_chunk(2));
        assert_eq!(read_all(file, OnCorruption::Resync), (vec![0, 2], 1), "offset {offset}");
    }
}

#[test]
fn resync_finds_chunk_at_every_alignment() {
    for junk in 1..=40 {
        let mut file = build_valid_file_header(&minimal_session());
        file.extend(std::iter::repeat(0xAA).take(junk));
        file.extend(pulse_chunk(7));
        assert_eq!(read_all(file, OnCorruption::Resync), (vec![7], 1), "junk {junk}");
    }
}

// ---------------------------------------------------------------------------
// legacy double length prefix (spec §5.1)
// ---------------------------------------------------------------------------

#[test]
fn single_and_double_prefixed_records_decode_alike() {
    // Cover every body length around the points where varints and tags change size.
    for text_len in 1..=300 {
        let rec = Record {
            payload: OneOfpayload::session_description(SessionDescription {
                mono_us: 5,
                text: "x".repeat(text_len),
            }),
        };
        let body = canopener_log_writer::encode_bare(&rec).unwrap();
        let once = serialize_into_vec(&rec).unwrap();
        for record in [&body, &once] {
            let mut chunk = canopener_log_writer::Chunk::default();
            assert!(chunk.try_append(record));
            let mut w = canopener_log_writer::FileWriter::new(Vec::new(), &minimal_session()).unwrap();
            w.write_chunk(&chunk, 0).unwrap();
            let mut reader = Reader::new(Cursor::new(w.into_inner()));
            reader.next().unwrap().unwrap();
            match reader.next().unwrap().unwrap() {
                Item::Chunk(_, r) => assert_eq!(r, vec![rec.clone()], "text_len {text_len}"),
                other => panic!("expected chunk, got {other:?}"),
            }
        }
    }
}

#[test]
fn legacy_prefixed_session_header_decodes() {
    // Short and long blobs, so the extra varint is one byte and then two.
    for name_len in 0..=200 {
        let session = SessionStart { firmware_version: "v".repeat(name_len), ..minimal_session() };
        let blob = serialize_into_vec(&session).unwrap();
        let mut file = Vec::new();
        file.extend_from_slice(&le32(canopener_log_codec::FILE_MAGIC));
        file.extend_from_slice(&le16(1));
        file.extend_from_slice(&le16(0));
        file.extend_from_slice(&le32(blob.len() as u32));
        file.extend_from_slice(&le32(crc32(&file)));
        file.extend_from_slice(&blob);
        file.extend_from_slice(&le32(crc32(&blob)));

        for bytes in [file, build_valid_file_header(&session)] {
            match Reader::new(Cursor::new(bytes)).next().unwrap().unwrap() {
                Item::Header(h) => assert_eq!(h.session, session, "name_len {name_len}"),
                other => panic!("expected header, got {other:?}"),
            }
        }
    }
}
