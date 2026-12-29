// Allow the generated code to resolve `canlogger::v1::*` via the crate alias.
extern crate self as canlogger;

#[allow(
    non_snake_case,
    non_upper_case_globals,
    non_camel_case_types,
    unused_imports,
    unknown_lints,
    clippy::all
)]
pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/canlogger_v1.rs"));
}

// Re-export through the full canlogger::v1 path for callers who write
// `use canlogger_codec::canlogger::v1::*`.
pub mod canlogger_ns {
    pub use crate::v1;
}

/// On-disk container magic, LE u32. ASCII "CLG1".
pub const FILE_MAGIC: u32 = u32::from_le_bytes(*b"CLG1");

/// Chunk magic, LE u32. ASCII "CHNK".
pub const CHUNK_MAGIC: u32 = u32::from_le_bytes(*b"CHNK");

/// Container version this codec speaks.
pub const CONTAINER_VERSION: u16 = 1;

/// Hard upper bound on chunk payload size; readers reject larger.
pub const MAX_CHUNK_PAYLOAD: u32 = 1 << 20;

/// Hard upper bound on session_metadata_len; readers reject larger.
pub const MAX_SESSION_METADATA: u32 = 64 * 1024;

/// Writer target for chunk payload (8 KiB).
pub const TARGET_CHUNK_PAYLOAD: usize = 8 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v1::*;

    #[test]
    fn magic_values_match_ascii() {
        assert_eq!(FILE_MAGIC, 0x3147_4C43);
        assert_eq!(CHUNK_MAGIC, 0x4B4E_4843);
    }

    #[test]
    fn session_start_encodes_bare_not_length_prefixed() {
        // log-format-v1.md §3 requires the on-disk SessionStart blob to be a
        // bare protobuf message. If someone reaches for `serialize_into_vec`
        // (which calls `Writer::write_message` and prepends a varint length),
        // the first byte is the length byte — not the field-1 tag. Guard
        // against that regression here.
        use quick_protobuf::{BytesReader, MessageRead, MessageWrite, Writer};
        use crate::v1::SessionStart;

        let sess = SessionStart {
            schema_version: 1,
            container_version: 1,
            session_id: vec![0xAAu8; 16],
            ..Default::default()
        };

        let mut bytes = Vec::with_capacity(sess.get_size());
        {
            let mut w = Writer::new(&mut bytes);
            sess.write_message(&mut w).unwrap();
        }

        // Field 1 (schema_version) is wire-type 0 (varint): tag = (1<<3)|0 = 0x08.
        assert_eq!(
            bytes.first().copied(),
            Some(0x08),
            "bare SessionStart should start with field-1 tag 0x08; got {:#x?}",
            bytes.first(),
        );

        // Round-trip through from_reader (the matching bare decoder).
        let mut br = BytesReader::from_bytes(&bytes);
        let back = SessionStart::from_reader(&mut br, &bytes).unwrap();
        assert_eq!(back.schema_version, 1);
        assert_eq!(back.container_version, 1);
        assert_eq!(back.session_id, vec![0xAAu8; 16]);
    }

    #[test]
    fn can_frame_default_roundtrips() {
        use quick_protobuf::{deserialize_from_slice, serialize_into_vec};
        let mut f = CanFrame::default();
        f.mono_us = 42;
        f.id = 0x123;
        f.extended = false;
        f.rtr = false;
        f.dlc = 8;
        f.data = vec![1, 2, 3, 4, 5, 6, 7, 8];
        f.rx_sequence = 7;
        let bytes = serialize_into_vec(&f).unwrap();
        let back: CanFrame = deserialize_from_slice(&bytes).unwrap();
        assert_eq!(back.mono_us, 42);
        assert_eq!(back.dlc, 8);
        assert_eq!(back.data, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(back.rx_sequence, 7);
    }

    #[test]
    fn diag_user_annotation_roundtrips() {
        // DIAG_USER_ANNOTATION is the first user-generated DiagnosticType value.
        // Numerical stability (60) is part of the wire format — readers that
        // hard-code 60 must not regress.
        use crate::v1::{DiagnosticEvent, DiagnosticType};
        use quick_protobuf::{deserialize_from_slice, serialize_into_vec};

        let d = DiagnosticEvent {
            mono_us: 123_456,
            type_pb: DiagnosticType::DIAG_USER_ANNOTATION,
            value: 0,
            message: "spin T3".to_string(),
        };
        let bytes = serialize_into_vec(&d).unwrap();
        let back: DiagnosticEvent = deserialize_from_slice(&bytes).unwrap();
        assert_eq!(back.type_pb, DiagnosticType::DIAG_USER_ANNOTATION);
        assert_eq!(back.type_pb as i32, 60);
        assert_eq!(back.message, "spin T3");
        assert_eq!(back.value, 0);
    }

    #[test]
    fn session_description_roundtrips() {
        // SessionDescription is a top-level Record.payload variant on field
        // number 10 (first slot in the reserved 10..31 range). Numerical
        // stability is part of the wire format — readers that hard-code
        // the oneof tag must not regress.
        use crate::v1::mod_Record::OneOfpayload;
        use crate::v1::{Record, SessionDescription};
        use quick_protobuf::{deserialize_from_slice, serialize_into_vec};

        let text = "baseline tune, cold track, 30 psi fronts".to_string();
        let r = Record {
            payload: OneOfpayload::session_description(SessionDescription {
                mono_us: 123_456_789,
                text: text.clone(),
            }),
        };
        let bytes = serialize_into_vec(&r).unwrap();
        let back: Record = deserialize_from_slice(&bytes).unwrap();
        match back.payload {
            OneOfpayload::session_description(sd) => {
                assert_eq!(sd.mono_us, 123_456_789);
                assert_eq!(sd.text, text);
            }
            other => panic!("expected session_description, got {other:?}"),
        }
    }

    #[test]
    fn session_description_accepts_256_byte_payload() {
        // The BLE wire contract (spec §4) caps writes at 256 UTF-8 bytes;
        // the log-side type must round-trip that full length.
        use crate::v1::mod_Record::OneOfpayload;
        use crate::v1::{Record, SessionDescription};
        use quick_protobuf::{deserialize_from_slice, serialize_into_vec};

        let text: String = "A".repeat(256);
        assert_eq!(text.len(), 256);
        let r = Record {
            payload: OneOfpayload::session_description(SessionDescription {
                mono_us: 1,
                text: text.clone(),
            }),
        };
        let bytes = serialize_into_vec(&r).unwrap();
        let back: Record = deserialize_from_slice(&bytes).unwrap();
        match back.payload {
            OneOfpayload::session_description(sd) => {
                assert_eq!(sd.text.len(), 256);
                assert_eq!(sd.text, text);
            }
            other => panic!("expected session_description, got {other:?}"),
        }
    }

    #[test]
    fn diag_user_session_restart_roundtrips() {
        // DIAG_USER_SESSION_RESTART is the second user-generated DiagnosticType
        // value (61). Numerical stability is part of the wire format — readers
        // that hard-code 61 must not regress.
        use crate::v1::{DiagnosticEvent, DiagnosticType};
        use quick_protobuf::{deserialize_from_slice, serialize_into_vec};

        // 32-char lowercase hex per spec §6.
        let new_id_hex = "0123456789abcdef0123456789abcdef".to_string();
        let d = DiagnosticEvent {
            mono_us: 987_654,
            type_pb: DiagnosticType::DIAG_USER_SESSION_RESTART,
            value: 0,
            message: new_id_hex.clone(),
        };
        let bytes = serialize_into_vec(&d).unwrap();
        let back: DiagnosticEvent = deserialize_from_slice(&bytes).unwrap();
        assert_eq!(back.type_pb, DiagnosticType::DIAG_USER_SESSION_RESTART);
        assert_eq!(back.type_pb as i32, 61);
        assert_eq!(back.message, new_id_hex);
        assert_eq!(back.message.len(), 32);
        assert_eq!(back.value, 0);
    }
}
