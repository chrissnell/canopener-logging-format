//! Dump a .clg recording: print the header, iterate chunks, and tally records
//! by variant. Used to validate on-device recordings end-to-end.
//!
//! Usage: cargo run -p canopener-log-reader --example dump -- path/to/session.clg

use std::collections::BTreeMap;
use std::fs::File;

use canopener_log_codec::v1::mod_Record::OneOfpayload;
use canopener_log_reader::{Error, Item, OnCorruption, Reader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: dump <file.clg>")?;
    let f = File::open(&path)?;

    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut chunks: u64 = 0;
    let mut incomplete = false;

    for item in Reader::new(f).with_policy(OnCorruption::Resync) {
        let item = match item {
            Ok(item) => item,
            Err(e @ (Error::ChunkHeaderCorrupted { .. }
            | Error::ChunkPayloadCorrupted { .. }
            | Error::PayloadTooLarge(_)
            | Error::VarintOverflow
            | Error::RecordOverflow
            | Error::ShortRead
            | Error::ProtoDecode(_))) => {
                println!("error: {e}");
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        match item {
            Item::Header(h) => {
                println!(
                    "header firmware={} session_seq={} session_id_len={} schema_version={}",
                    h.session.firmware_version,
                    h.session.session_seq,
                    h.session.session_id.len(),
                    h.session.schema_version,
                );
            }
            Item::Chunk(hdr, records) => {
                chunks += 1;
                println!(
                    "chunk seq={} records={} payload_len={}B",
                    hdr.sequence, hdr.record_count, hdr.payload_len,
                );
                for r in records {
                    let name = match &r.payload {
                        OneOfpayload::session_start(_) => "SessionStart",
                        OneOfpayload::can(_) => "CanFrame",
                        OneOfpayload::gps_nav(_) => "GpsNavigation",
                        OneOfpayload::raw_ubx(_) => "RawUbxMessage",
                        OneOfpayload::pulse(_) => "TimePulse",
                        OneOfpayload::sync_pair(_) => "SyncPair",
                        OneOfpayload::can_stats(_) => "CanStatsSnapshot",
                        OneOfpayload::diagnostic(_) => "DiagnosticEvent",
                        OneOfpayload::session_end(_) => "SessionEnd",
                        OneOfpayload::session_description(sd) => {
                            println!(
                                "  session_description mono_us={} text={:?}",
                                sd.mono_us, sd.text,
                            );
                            "SessionDescription"
                        }
                        OneOfpayload::imu_info(_) => "ImuInfo",
                        OneOfpayload::imu_samples(_) => "ImuSamples",
                        OneOfpayload::vehicle_event(_) => "VehicleEvent",
                        OneOfpayload::decoding_definition(_) => "DecodingDefinition",
                        OneOfpayload::None => "Unknown",
                    };
                    *counts.entry(name).or_insert(0) += 1;
                }
            }
            Item::IncompleteTail => {
                incomplete = true;
                println!("incomplete tail chunk");
            }
        }
    }

    println!("\nsummary: chunks={chunks} incomplete_tail={incomplete}");
    for (k, v) in &counts {
        println!("  {k}: {v}");
    }
    Ok(())
}
