//! Round-trip test: one of every Record variant serialised into a chunk,
//! then decoded, verifying all 8 non-header variants survive intact.

use std::io::Cursor;

use canopener_log_reader::{Item, Reader};

use canopener_log_codec::v1::{
    mod_Record::OneOfpayload, CanFrame, CanStatsSnapshot, DiagnosticEvent,
    DiagnosticType, GpsNavigation, RawUbxMessage, Record, SessionEnd, SessionStart,
    SyncPair, TimePulse,
};
use quick_protobuf::{MessageWrite, Writer, serialize_into_vec};

// ---------------------------------------------------------------------------
// shared byte-building helpers (duplicated from golden.rs for test isolation)
// ---------------------------------------------------------------------------

fn length_prefixed(rec: &Record) -> Vec<u8> {
    // serialize_into_vec adds the single length prefix of spec §5.
    serialize_into_vec(rec).unwrap()
}

fn le32(v: u32) -> [u8; 4] { v.to_le_bytes() }
fn le16(v: u16) -> [u8; 2] { v.to_le_bytes() }
fn crc32(data: &[u8]) -> u32 { crc32fast::hash(data) }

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

fn encode_session_start_bare(session: &SessionStart) -> Vec<u8> {
    // Spec §3: SessionStart on disk is a bare message (no outer varint
    // length prefix). `serialize_into_vec` would prepend one.
    let mut out = Vec::with_capacity(session.get_size());
    let mut w = Writer::new(&mut out);
    session.write_message(&mut w).unwrap();
    out
}

fn build_file_header(session: &SessionStart) -> Vec<u8> {
    let sess_bytes = encode_session_start_bare(session);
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

// ---------------------------------------------------------------------------
// test
// ---------------------------------------------------------------------------

#[test]
fn round_trip_every_variant() {
    let session = SessionStart {
        schema_version: 1,
        container_version: 1,
        session_id: vec![0xBBu8; 16],
        ..Default::default()
    };

    let records = vec![
        Record { payload: OneOfpayload::can(CanFrame {
            mono_us: 1_000,
            id: 0x7FF,
            extended: false,
            rtr: false,
            dlc: 3,
            data: vec![0xDE, 0xAD, 0xBE],
            channel: 0,
            rx_sequence: 1,
            flags: 0,
        })},
        Record { payload: OneOfpayload::gps_nav(GpsNavigation {
            recv_mono_us: 2_000,
            itow_ms: 999,
            fix_type: 3,
            num_sv: 8,
            lon_deg_e7: -1_200_000_000,
            lat_deg_e7: 374_000_000,
            ..Default::default()
        })},
        Record { payload: OneOfpayload::raw_ubx(RawUbxMessage {
            recv_mono_us: 3_000,
            frame: vec![0xB5, 0x62, 0x01, 0x07, 0x00, 0x00, 0x08, 0x19],
        })},
        Record { payload: OneOfpayload::pulse(TimePulse {
            esp_mono_us: 4_000,
            sequence: 42,
        })},
        Record { payload: OneOfpayload::sync_pair(SyncPair {
            pps_sequence: 5,
            pps_esp_mono_us: 5_000,
            gps_tow_ms: 400_000,
            drift_ppm: 1.23,
        })},
        Record { payload: OneOfpayload::can_stats(CanStatsSnapshot {
            mono_us: 6_000,
            rx_frames_delivered: 1234,
            rx_std: 1000,
            rx_ext: 234,
            kill_engaged: false,
            ..Default::default()
        })},
        Record { payload: OneOfpayload::diagnostic(DiagnosticEvent {
            mono_us: 7_000,
            type_pb: DiagnosticType::DIAG_RECORDING_STARTED,
            value: 0,
            message: String::new(),
        })},
        Record { payload: OneOfpayload::session_end(SessionEnd {
            mono_us: 8_000,
            reason: "graceful".to_string(),
        })},
    ];

    let mut file = build_file_header(&session);
    file.extend_from_slice(&build_chunk(&records, 0, 0x03)); // LAST_CHUNK | CONTAINS_SESSION_END

    let mut reader = Reader::new(Cursor::new(file));

    // consume header
    let hdr_item = reader.next().unwrap().unwrap();
    assert!(matches!(hdr_item, Item::Header(_)));

    // consume chunk
    let chunk_item = reader.next().unwrap().unwrap();
    let (_, decoded) = match chunk_item {
        Item::Chunk(h, r) => (h, r),
        _ => panic!("expected Item::Chunk"),
    };

    assert_eq!(decoded.len(), 8, "expected 8 records");

    // CAN frame
    match &decoded[0].payload {
        OneOfpayload::can(f) => {
            assert_eq!(f.mono_us, 1_000);
            assert_eq!(f.id, 0x7FF);
            assert_eq!(f.dlc, 3);
            assert_eq!(f.data, vec![0xDE, 0xAD, 0xBE]);
        }
        _ => panic!("expected can"),
    }

    // GpsNavigation
    match &decoded[1].payload {
        OneOfpayload::gps_nav(g) => {
            assert_eq!(g.recv_mono_us, 2_000);
            assert_eq!(g.fix_type, 3);
            assert_eq!(g.num_sv, 8);
        }
        _ => panic!("expected gps_nav"),
    }

    // RawUbxMessage
    match &decoded[2].payload {
        OneOfpayload::raw_ubx(u) => {
            assert_eq!(u.recv_mono_us, 3_000);
            assert_eq!(u.frame[0], 0xB5);
        }
        _ => panic!("expected raw_ubx"),
    }

    // TimePulse
    match &decoded[3].payload {
        OneOfpayload::pulse(p) => {
            assert_eq!(p.esp_mono_us, 4_000);
            assert_eq!(p.sequence, 42);
        }
        _ => panic!("expected pulse"),
    }

    // SyncPair
    match &decoded[4].payload {
        OneOfpayload::sync_pair(s) => {
            assert_eq!(s.pps_sequence, 5);
            assert_eq!(s.gps_tow_ms, 400_000);
            // float comparison with tolerance
            assert!((s.drift_ppm - 1.23f32).abs() < 1e-5);
        }
        _ => panic!("expected sync_pair"),
    }

    // CanStatsSnapshot
    match &decoded[5].payload {
        OneOfpayload::can_stats(c) => {
            assert_eq!(c.mono_us, 6_000);
            assert_eq!(c.rx_frames_delivered, 1234);
        }
        _ => panic!("expected can_stats"),
    }

    // DiagnosticEvent
    match &decoded[6].payload {
        OneOfpayload::diagnostic(d) => {
            assert_eq!(d.mono_us, 7_000);
            assert_eq!(d.type_pb, DiagnosticType::DIAG_RECORDING_STARTED);
        }
        _ => panic!("expected diagnostic"),
    }

    // SessionEnd
    match &decoded[7].payload {
        OneOfpayload::session_end(e) => {
            assert_eq!(e.mono_us, 8_000);
            assert_eq!(e.reason, "graceful");
        }
        _ => panic!("expected session_end"),
    }

    // EOF
    assert!(reader.next().is_none());
}
