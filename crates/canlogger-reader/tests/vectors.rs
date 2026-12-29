//! Checks the published test files in `testdata/v1`.
//! Regenerate them with: UPDATE_VECTORS=1 cargo test -p canlogger-reader --test vectors

use std::collections::BTreeMap;
use std::path::PathBuf;

use canlogger_codec::v1::mod_Record::OneOfpayload as P;
use canlogger_codec::v1::*;
use canlogger_reader::{Item, OnCorruption, Reader};
use canlogger_writer::{Chunk, FileWriter, FLAG_CONTAINS_SESSION_END, FLAG_LAST_CHUNK};
use serde_json::{json, Value};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/v1")
}

fn session() -> SessionStart {
    SessionStart {
        schema_version: 1,
        container_version: 1,
        session_id: (0u8..16).collect(),
        firmware_version: "test-vector".into(),
        hardware_platform: "synthetic".into(),
        can_bitrate_bps: 500_000,
        session_seq: 1,
        ..Default::default()
    }
}

fn can(n: u64) -> P {
    P::can(CanFrame {
        mono_us: 1_000 * n,
        id: 0x100,
        dlc: 8,
        data: vec![n as u8; 8],
        rx_sequence: n,
        ..Default::default()
    })
}

fn chunk(payloads: Vec<P>) -> Chunk {
    let mut c = Chunk::default();
    for payload in payloads {
        assert!(c.try_append_record(&Record { payload }).unwrap());
    }
    c
}

fn file(chunks: &[(Chunk, u8)]) -> Vec<u8> {
    let mut w = FileWriter::new(Vec::new(), &session()).unwrap();
    for (c, flags) in chunks {
        w.write_chunk(c, *flags).unwrap();
    }
    w.into_inner()
}

fn all_records() -> Vec<u8> {
    let first = chunk(vec![
        P::session_start(session()),
        can(1),
        P::gps_nav(GpsNavigation {
            recv_mono_us: 2_000,
            fix_type: 3,
            num_sv: 8,
            lon_deg_e7: -1,
            lat_deg_e7: 1,
            ..Default::default()
        }),
        P::raw_ubx(RawUbxMessage {
            recv_mono_us: 3_000,
            frame: vec![0xB5, 0x62, 0x01, 0x07, 0x00, 0x00, 0x08, 0x19],
        }),
        P::pulse(TimePulse { esp_mono_us: 4_000, sequence: 1 }),
        P::sync_pair(SyncPair {
            pps_sequence: 1,
            pps_esp_mono_us: 4_000,
            gps_tow_ms: 400_000,
            drift_ppm: 1.5,
        }),
    ]);
    let last = chunk(vec![
        P::can_stats(CanStatsSnapshot {
            mono_us: 6_000,
            rx_frames_delivered: 1,
            ..Default::default()
        }),
        P::diagnostic(DiagnosticEvent {
            mono_us: 7_000,
            type_pb: DiagnosticType::DIAG_USER_ANNOTATION,
            message: "note".into(),
            ..Default::default()
        }),
        P::session_description(SessionDescription { mono_us: 7_500, text: "synthetic".into() }),
        P::session_end(SessionEnd { mono_us: 8_000, reason: "graceful".into() }),
    ]);
    file(&[(first, 0), (last, FLAG_LAST_CHUNK | FLAG_CONTAINS_SESSION_END)])
}

fn three_chunks() -> Vec<u8> {
    file(&[(chunk(vec![can(1)]), 0), (chunk(vec![can(2)]), 0), (chunk(vec![can(3)]), 0)])
}

/// Offset of the nth chunk.
fn chunk_at(bytes: &[u8], n: usize) -> usize {
    bytes.windows(4).enumerate().filter(|(_, w)| w == b"CHNK").nth(n).unwrap().0
}

fn vectors() -> Vec<(&'static str, Vec<u8>)> {
    let mut bad_payload = three_chunks();
    let at = chunk_at(&bad_payload, 1) + 24;
    bad_payload[at] ^= 0xFF;

    let mut bad_header = three_chunks();
    let at = chunk_at(&bad_header, 1) + 8;
    bad_header[at] ^= 0xFF;

    let mut truncated = three_chunks();
    truncated.truncate(truncated.len() - 10);

    // Private-use record 1000, varint tag (1000 << 3) | 2 = 0xC2 0x3E.
    let mut c = chunk(vec![can(1)]);
    assert!(c.try_append(&[0xC2, 0x3E, 0x03, 0x01, 0x02, 0x03]));
    assert!(c.try_append_record(&Record { payload: can(2) }).unwrap());

    vec![
        ("all-records", all_records()),
        ("corrupt-payload", bad_payload),
        ("corrupt-header", bad_header),
        ("truncated-tail", truncated),
        ("unknown-record", file(&[(c, 0)])),
    ]
}

fn name(p: &P) -> &'static str {
    match p {
        P::session_start(_) => "session_start",
        P::can(_) => "can",
        P::gps_nav(_) => "gps_nav",
        P::raw_ubx(_) => "raw_ubx",
        P::pulse(_) => "pulse",
        P::sync_pair(_) => "sync_pair",
        P::can_stats(_) => "can_stats",
        P::diagnostic(_) => "diagnostic",
        P::session_end(_) => "session_end",
        P::session_description(_) => "session_description",
        P::None => "unknown",
    }
}

fn summarize(bytes: &[u8]) -> Value {
    let (mut sequences, mut errors, mut incomplete) = (Vec::new(), 0, false);
    let mut records: BTreeMap<&str, u32> = BTreeMap::new();
    for item in Reader::new(bytes).with_policy(OnCorruption::Resync) {
        match item {
            Ok(Item::Header(h)) => assert_eq!(h.session.session_id, session().session_id),
            Ok(Item::Chunk(h, rs)) => {
                assert_eq!(h.record_count as usize, rs.len());
                sequences.push(h.sequence);
                for r in &rs {
                    *records.entry(name(&r.payload)).or_default() += 1;
                }
            }
            Ok(Item::IncompleteTail) => incomplete = true,
            Err(_) => errors += 1,
        }
    }
    json!({
        "chunk_sequences": sequences,
        "corrupt_chunks": errors,
        "incomplete_tail": incomplete,
        "records": records,
    })
}

#[test]
fn published_files_match() {
    if std::env::var_os("UPDATE_VECTORS").is_some() {
        for (n, bytes) in vectors() {
            std::fs::write(dir().join(format!("{n}.clg")), bytes).unwrap();
        }
    }
    // expected.json is written by hand, never generated from the reader.
    let expected: Value =
        serde_json::from_slice(&std::fs::read(dir().join("expected.json")).unwrap()).unwrap();
    assert_eq!(expected.as_object().unwrap().len(), vectors().len());
    for (n, bytes) in vectors() {
        let published = std::fs::read(dir().join(format!("{n}.clg"))).unwrap();
        assert_eq!(published, bytes, "{n}: writer output changed");
        assert_eq!(summarize(&published), expected[n], "{n}");
    }
}
