//! Golden-vector round-trip test: build a minimal CLG1 file in memory and
//! verify that Reader produces the expected sequence of Items.

use std::io::Cursor;

use canopener_log_reader::{Item, Reader};

// Re-import the generated types through the codec path.
use canopener_log_codec::v1::{
    mod_Record::OneOfpayload, Record, SessionStart, TimePulse,
};
use quick_protobuf::{MessageWrite, Writer, serialize_into_vec};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn length_prefixed(rec: &Record) -> Vec<u8> {
    // serialize_into_vec adds the single length prefix of spec §5.
    serialize_into_vec(rec).unwrap()
}

fn le32(v: u32) -> [u8; 4] { v.to_le_bytes() }
fn le16(v: u16) -> [u8; 2] { v.to_le_bytes() }
fn crc32(data: &[u8]) -> u32 { crc32fast::hash(data) }

// ---------------------------------------------------------------------------
// build the in-memory file
// ---------------------------------------------------------------------------

fn build_golden_file() -> Vec<u8> {
    let session = SessionStart {
        schema_version: 1,
        container_version: 1,
        session_id: vec![0xA1u8; 16],
        firmware_version: "0.5.0-test".to_string(),
        ..Default::default()
    };

    // --- file header prelude (16 bytes) ---
    // Spec §3: SessionStart on disk is a bare message (no outer varint
    // length prefix). `serialize_into_vec` would prepend one.
    let sess_bytes = {
        let mut out = Vec::with_capacity(session.get_size());
        let mut w = Writer::new(&mut out);
        session.write_message(&mut w).unwrap();
        out
    };
    let sess_len = sess_bytes.len() as u32;

    let mut prelude = [0u8; 16];
    prelude[0..4].copy_from_slice(&le32(canopener_log_codec::FILE_MAGIC));
    prelude[4..6].copy_from_slice(&le16(1)); // container_version
    prelude[6..8].copy_from_slice(&le16(0)); // header_flags
    prelude[8..12].copy_from_slice(&le32(sess_len));
    let hdr_crc = crc32(&prelude[..12]);
    prelude[12..16].copy_from_slice(&le32(hdr_crc));

    let sess_crc = crc32(&sess_bytes);

    // --- build chunk payload (2 records) ---
    let rec_session = Record {
        payload: OneOfpayload::session_start(session.clone()),
    };
    let rec_pulse = Record {
        payload: OneOfpayload::pulse(TimePulse {
            esp_mono_us: 123_456,
            sequence: 1,
        }),
    };

    let mut payload = Vec::new();
    payload.extend_from_slice(&length_prefixed(&rec_session));
    payload.extend_from_slice(&length_prefixed(&rec_pulse));
    let payload_len = payload.len() as u32;
    let payload_crc = crc32(&payload);

    // --- chunk header (24 bytes) ---
    let mut chunk_hdr = [0u8; 24];
    chunk_hdr[0..4].copy_from_slice(&le32(canopener_log_codec::CHUNK_MAGIC));
    chunk_hdr[4..8].copy_from_slice(&le32(0));           // sequence = 0
    chunk_hdr[8..12].copy_from_slice(&le32(payload_len));
    chunk_hdr[12..16].copy_from_slice(&le32(2));          // record_count = 2
    chunk_hdr[16] = 0;                                    // flags = 0
    // bytes 17..20 reserved = 0 (already zero)
    let chunk_hdr_crc = crc32(&chunk_hdr[..20]);
    chunk_hdr[20..24].copy_from_slice(&le32(chunk_hdr_crc));

    // --- assemble ---
    let mut file = Vec::new();
    file.extend_from_slice(&prelude);
    file.extend_from_slice(&sess_bytes);
    file.extend_from_slice(&le32(sess_crc));
    file.extend_from_slice(&chunk_hdr);
    file.extend_from_slice(&payload);
    file.extend_from_slice(&le32(payload_crc));
    file
}

// ---------------------------------------------------------------------------
// test
// ---------------------------------------------------------------------------

#[test]
fn golden_round_trip() {
    let file = build_golden_file();
    let mut reader = Reader::new(Cursor::new(file));

    // First item: FileHeader
    let item = reader.next().expect("should yield header").expect("header ok");
    let hdr = match item {
        Item::Header(h) => h,
        _ => panic!("expected Item::Header"),
    };
    assert_eq!(hdr.container_version, 1);
    assert_eq!(hdr.header_flags, 0);
    assert_eq!(hdr.session.schema_version, 1);
    assert_eq!(hdr.session.session_id, vec![0xA1u8; 16]);
    assert_eq!(hdr.session.firmware_version, "0.5.0-test");

    // Second item: Chunk with 2 records
    let item = reader.next().expect("should yield chunk").expect("chunk ok");
    let (chunk_hdr, records) = match item {
        Item::Chunk(h, r) => (h, r),
        _ => panic!("expected Item::Chunk"),
    };
    assert_eq!(chunk_hdr.sequence, 0);
    assert_eq!(chunk_hdr.record_count, 2);
    assert_eq!(records.len(), 2);

    // Record 0: SessionStart
    match &records[0].payload {
        OneOfpayload::session_start(s) => {
            assert_eq!(s.schema_version, 1);
            assert_eq!(s.session_id, vec![0xA1u8; 16]);
            assert_eq!(s.firmware_version, "0.5.0-test");
        }
        other => panic!("expected session_start, got {:?}", other),
    }

    // Record 1: TimePulse
    match &records[1].payload {
        OneOfpayload::pulse(p) => {
            assert_eq!(p.esp_mono_us, 123_456);
            assert_eq!(p.sequence, 1);
        }
        other => panic!("expected pulse, got {:?}", other),
    }

    // Third: EOF
    assert!(reader.next().is_none(), "expected clean EOF");
}
