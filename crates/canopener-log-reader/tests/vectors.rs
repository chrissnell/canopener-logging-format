//! Checks the published test files in `testdata/v1`.
//! Regenerate them with: UPDATE_VECTORS=1 cargo test -p canopener-log-reader --test vectors

use std::collections::BTreeMap;
use std::path::PathBuf;

use canopener_log_codec::v1::mod_Record::OneOfpayload as P;
use canopener_log_codec::v1::*;
use canopener_log_reader::{Item, OnCorruption, Reader};
use canopener_log_writer::{Chunk, FileWriter, FLAG_CONTAINS_SESSION_END, FLAG_LAST_CHUNK};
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

const DBC: &[u8] = b"VERSION \"\"\nBU_:\nBO_ 256 TEST: 8 Vector__XXX\n SG_ COUNT : 0|8@1+ (1,0) [0|255] \"\" Vector__XXX\n";
const DBC_SHA256: &str = "6837dd2f597ff68b28053a8f5899b4491c9320afb6c97b99227927a765fcfde0";

fn vehicle_records() -> Vec<P> {
    let sha256: Vec<u8> = (0..32)
        .map(|i| u8::from_str_radix(&DBC_SHA256[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let parts: Vec<&[u8]> = DBC.chunks(64).collect();
    let mut out: Vec<P> = parts
        .iter()
        .enumerate()
        .map(|(i, data)| {
            P::decoding_definition(DecodingDefinition {
                format: "dbc".into(),
                name: "synthetic".into(),
                version: "1".into(),
                channel: 0,
                sha256: sha256.clone(),
                part_index: i as u32,
                part_count: parts.len() as u32,
                data: data.to_vec(),
            })
        })
        .collect();
    let crash = |mono_us, phase| {
        P::vehicle_event(VehicleEvent {
            mono_us,
            event_id: 1,
            type_pb: VehicleEventType::VEHICLE_EVENT_CRASH,
            phase,
            unit: "g".into(),
            value: 12.5,
            limit: 8.0,
            signal: "impact".into(),
            ..Default::default()
        })
    };
    out.extend([
        P::imu_info(ImuInfo {
            mono_us: 1_000,
            model: "synthetic".into(),
            mount_w: 1.0,
            mount_source: MountSource::MOUNT_SOURCE_CALIBRATED,
            ..Default::default()
        }),
        P::imu_samples(ImuSamples {
            mono_us: 2_000,
            sample_period_ns: 1_000_000,
            accel_g_per_lsb: 0.0009765625,
            gyro_dps_per_lsb: 0.0625,
            accel: vec![0, 0, 1024, -32768, 32767, 1024],
            gyro: vec![0, 0, 0, -16, 16, 0],
            ..Default::default()
        }),
        crash(3_000, EventPhase::EVENT_PHASE_STARTED),
        crash(9_000, EventPhase::EVENT_PHASE_CONFIRMED),
    ]);
    out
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
        ("vehicle-records", file(&[(chunk(vehicle_records()), 0)])),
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
        P::imu_info(_) => "imu_info",
        P::imu_samples(_) => "imu_samples",
        P::vehicle_event(_) => "vehicle_event",
        P::decoding_definition(_) => "decoding_definition",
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

#[test]
fn vehicle_records_keep_every_value() {
    let bytes = std::fs::read(dir().join("vehicle-records.clg")).unwrap();
    let mut decoded = Vec::new();
    for item in Reader::new(&bytes[..]) {
        if let Item::Chunk(_, rs) = item.unwrap() {
            decoded.extend(rs.into_iter().map(|r| r.payload));
        }
    }
    assert_eq!(decoded, vehicle_records());

    let dbc: Vec<u8> = decoded
        .iter()
        .filter_map(|p| match p {
            P::decoding_definition(d) => Some(d.data.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(dbc, DBC);
}

#[test]
fn imu_samples_are_packed() {
    let n = 100;
    let body = canopener_log_writer::encode_bare(&ImuSamples {
        accel: vec![1; 3 * n],
        ..Default::default()
    })
    .unwrap();
    // One byte per small value plus one tag and length, not a tag per value.
    assert_eq!(body.len(), 3 * n + 3);
}
