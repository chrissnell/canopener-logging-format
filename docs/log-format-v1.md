# CANopener Log Format — v1 (reader specification)

This is the normative specification of the CANopener log (`.clg`) recording
format for CAN, GPS and related vehicle data. It is intended as the sole
reference needed to implement a reader or writer in any language.

Some sections describe how the original ESP32 logger firmware behaves. They
are marked "the firmware" and are informative; other writers may differ where
this document does not require a behavior.

Status: **stable**. Compatible additions follow section 9.

Container version: **1**
Schema version: **1**
Protobuf package: **`canopener.log.v1`**

---

## 1. Byte order and conventions

- All fixed-width integer fields in container (non-protobuf) headers are
  **little-endian**.
- Protobuf wire-format follows the proto3 specification. `fixed32` and
  `fixed64` are little-endian per that spec.
- Offsets are byte offsets, zero-based.
- CRC32 is **CRC-32/ISO-HDLC** (polynomial `0xEDB88320`, reflected input,
  reflected output, init `0xFFFFFFFF`, xorout `0xFFFFFFFF`). This is the
  same CRC used by zlib/gzip and by the Rust `crc32fast` crate.
- Length fields in container headers are plain `u32` little-endian. Length
  prefixes **inside** chunk payloads (between records) use the standard
  protobuf LEB128 varint encoding.
- "The spec permits" means readers must support receiving this; "the
  firmware writes" means the current writer emits this.

---

## 2. File structure

```
┌──────────────────────┐
│  FileHeader          │  (fixed-prelude 16 B + SessionStart Record + 4 B CRC)
├──────────────────────┤
│  Chunk 0             │
├──────────────────────┤
│  Chunk 1             │
├──────────────────────┤
│       ...            │
├──────────────────────┤
│  Chunk N             │
└──────────────────────┘
```

Each file is self-contained: the `FileHeader`'s embedded `SessionStart`
describes everything needed to interpret records in that file.

Files are named `<session_id_hex>_<file_index:04>.clg` and live under
`/sdcard/logs/<session_seq:06>_<session_id_hex>/`, where `session_seq` is
a zero-padded six-digit decimal counter allocated monotonically per
device (persisted in NVS, cross-checked against the SD card on boot).
The same number also appears in the file's `SessionStart.session_seq`
field, so lexicographic sort on the directory listing orders sessions
newest-last regardless of wall-clock state. Same `session_id` across
files means they are consecutive segments of the same recording session;
`file_index` increments on rotation. (Pre-v0.6 firmware wrote bare
`<session_id_hex>/` directories and no `session_seq` field; readers
should accept both.)

A graceful close (rare — firmware normally stops on power loss) sets
`flags.bit0` on the last chunk and writes a `SessionEnd` record at the
tail of that chunk.

---

## 3. FileHeader

Total fixed prelude: **16 bytes**. Followed by a variable-length
`SessionStart` protobuf blob, followed by a trailing 4-byte CRC.

```
Offset  Size   Field                     Notes
------  ----   -----------------------   -------------------------------------
0       4      magic                     ASCII "CLG1" → 0x43 0x4C 0x47 0x31
4       2      container_version         LE u16, = 0x0001
6       2      file_header_flags         LE u16, reserved, writer emits 0
8       4      session_metadata_len      LE u32, bytes of the SessionStart blob
12      4      header_crc32              LE u32, CRC32 over bytes 0..=11
16      N      session_metadata_bytes    N = session_metadata_len;
                                         raw protobuf wire bytes of a single
                                         SessionStart (NOT wrapped in Record,
                                         NOT length-prefixed)
16+N    4      session_crc32             LE u32, CRC32 over the N bytes above
```

Reader procedure:

1. Read first 16 bytes.
2. Validate `magic == 0x3147_4C43` (little-endian read of "CLG1").
3. Validate `container_version == 1`; if higher, follow §10.
4. Validate `header_crc32` over bytes 0..=11. Bad CRC → reject file.
5. Validate `session_metadata_len` sane: `0 < len ≤ 65536`. Writers never
   emit a blob larger than 64 KiB; readers must enforce this to prevent
   runaway allocation.
6. Read `session_metadata_len` bytes.
7. Read 4 bytes `session_crc32`; validate CRC over step-6 bytes.
8. Decode the step-6 bytes as a `canopener.log.v1.SessionStart`.

**The `SessionStart` here is a bare message, not wrapped in `Record`.**
This is the one and only place the format uses bare messages; everything
inside chunks is wrapped.

---

## 4. Chunk layout

Each chunk has a 24-byte header, followed by a variable payload, followed
by a 4-byte trailer CRC. Total chunk overhead: **28 bytes**.

```
Offset  Size   Field                  Notes
------  ----   --------------------   -------------------------------------
0       4      chunk_magic            ASCII "CHNK" → 0x43 0x48 0x4E 0x4B
4       4      chunk_sequence         LE u32, starts at 0 in file, monotonic
8       4      payload_len            LE u32, bytes of payload below
12      4      record_count           LE u32, number of Records in payload
16      1      flags                  u8; see table below
17      3      reserved               must be 0
20      4      header_crc32           LE u32, CRC32 over bytes 0..=19
24      P      payload                P = payload_len; see §5 for framing
24+P    4      payload_crc32          LE u32, CRC32 over the P payload bytes
```

`flags` byte:

| Bit | Name | Meaning |
|---|---|---|
| 0 | `LAST_CHUNK` | This is the final chunk of a gracefully-closed file. |
| 1 | `CONTAINS_SESSION_END` | Payload includes a `SessionEnd` record. |
| 2-7 | reserved | must be 0 |

Chunk size limits:

- **Writers:** target 8192 B payload; permitted range 0..=1,048,576 B
  (1 MiB).
- **Readers:** must reject chunks with `payload_len > 1,048,576`.

Reader procedure (per chunk):

1. Read 24-byte header.
2. Validate `chunk_magic == 0x4B4E_4843` ("CHNK" LE).
3. Validate `header_crc32` over bytes 0..=19. Bad CRC → see §10.
4. Validate `payload_len ≤ 1 MiB`.
5. Read `payload_len` bytes.
6. Read 4 bytes trailer; validate `payload_crc32`.
7. Iterate the payload per §5.

`chunk_sequence` is monotonic within a single file (not across rotated
files). A jump in `chunk_sequence` on read indicates corruption or a
firmware bug — flag it; do not silently paper over.

End-of-file detection: if `read(24)` returns fewer than 24 bytes, the
file is cleanly terminated at the chunk boundary. Otherwise, if any of
steps 2/3/5/6 fails, the chunk is **incomplete-at-tail**: §10 says how to
report this.

---

## 5. Record framing inside a chunk payload

Records are packed back-to-back with no padding. Each record is encoded as:

```
[varint record_length][record_bytes]
```

Where `record_length` is a standard protobuf LEB128 varint giving the
length of the subsequent `canopener.log.v1.Record` message in bytes. This is
exactly the framing produced by `quick_protobuf`'s
`write_length_delimited_into`, by `prost`'s `encode_length_delimited`, and
by `protoc --encode | ...` with the `--size_prefix` option (though protoc
uses fixed-width size prefixes elsewhere — here use LEB128 varint).

Reader loop:

```
offset = 0
while offset < payload_len:
    (record_length, bytes_read) = decode_varint(payload[offset..])
    offset += bytes_read
    record_bytes = payload[offset .. offset + record_length]
    offset += record_length
    record = parse_proto(canopener.log.v1.Record, record_bytes)
    yield record
assert offset == payload_len
```

A varint that would push offset past `payload_len` or a record decode
failure indicates chunk corruption — see §10.

Writers will **not** split a single `Record` across two chunks: each record
is fully contained in one chunk. Readers may assume this.

### 5.1 Early files with a doubled length

Logger firmware built before 2026-12-01 wrote the length twice:
`[varint L+n][varint L][L record bytes]`, where `n` is the size of the second
varint. Writers must not produce this. Readers may accept it:

1. Read a varint tag, then a varint length, from the start of the record. If the
   tag has wire type 2 and the length exactly fills the record, it is normal.
2. Otherwise, if the first varint equals the number of bytes after it, skip that
   varint and decode the rest.

The `SessionStart` blob in the file header (§3) has the same extra length in
these files. A normal blob starts `08 01`. If instead the first varint equals the
number of bytes after it and those bytes start `08 01`, skip the varint.

---

## 6. Protobuf schema (canopener.log.v1)

The schema is [`schema/canopener_log_v1.proto`](../schema/canopener_log_v1.proto).
It is the only authoritative copy and is not repeated here.

---

## 7. Semantics and units reference

### 7.1 Timestamps

Every `*_mono_us` / `*_esp_mono_us` field is the ESP32 `esp_timer_get_time()`
reading in **microseconds since boot** of the recording ESP32. The clock
is monotonic within a session; comparison across sessions is meaningless.

Timestamps are sampled:

- **`CanFrame.mono_us`**: in task context, immediately after
  `twai_receive()` returns for that frame. Latency from wire to sample is
  dominated by the TWAI ISR and driver queue; empirically bounded to tens
  of µs, but not formally hardware-captured.
- **`TimePulse.esp_mono_us`**: in GPIO34 rising-edge ISR, single-digit µs
  from the physical edge.
- **`GpsNavigation.recv_mono_us`**: in task context, immediately after the
  UBX parser yields the frame. Latency includes UART ring buffer and
  parser; typically 5-50 ms from GPS internal timestamp.
- **`RawUbxMessage.recv_mono_us`**: the `recv_mono_us` of the UBX frame
  the parser just finished decoding (same instant as the matching
  `GpsNavigation` for a NAV-PVT).
- **`SyncPair.pps_esp_mono_us`**: the `esp_mono_us` of the paired pulse,
  copied verbatim from a `TimePulse`.

**The firmware never emits a "corrected" CAN timestamp.** The intended way
for readers to convert `CanFrame.mono_us` into GPS time:

1. Find the most recent `SyncPair` with `pps_esp_mono_us ≤ mono_us`.
2. Compute `Δ = mono_us - pair.pps_esp_mono_us`.
3. Optionally correct `Δ` for `pair.drift_ppm`:
   `Δ_real = Δ / (1 + drift_ppm * 1e-6)`.
4. `gps_tow_ms_est = pair.gps_tow_ms + Δ_real / 1000`.
5. Handle GPS week rollover if `gps_tow_ms_est` leaves the `[0, 7·86400·1000]` range.

This is the exact algorithm the firmware's `TimeSync::mono_us_to_gps_tow_ms`
implements. Readers may improve on it (e.g. two-sided interpolation
between the pair immediately before and immediately after `mono_us`).

### 7.2 CanFrame.flags bitfield

| Bit | Name | Meaning |
|---|---|---|
| 0 | `TIMESTAMP_ISR` | 0: `mono_us` was sampled in task context after `twai_receive()`. 1 (reserved): sampled in an alert ISR. |
| 1 | `AFTER_RX_QUEUE_FULL` | 1: at least one TWAI `RX_QUEUE_FULL` alert fired between the previous delivered frame and this one. |
| 2 | `AFTER_HW_OVERRUN` | 1: `rx_missed_count` advanced between the previous delivered frame and this one (unknown number lost). |
| 3 | `AFTER_APP_QUEUE_FULL` | 1: app-side channel overflowed between the previous delivered frame and this one. The `rx_sequence` gap gives the exact count. |
| 4 | `AFTER_RECORDER_QUEUE_FULL` | 1: recorder-input channel was full for at least one frame between the previous delivered frame and this one. Unlike `AFTER_APP_QUEUE_FULL`, the gap is **not** visible as `rx_sequence` jumps in the recording — the dropped frame was never recorded at all. Readers must treat this bit as "unknown number of frames lost here." |
| 5-31 | reserved | writer emits 0; readers ignore. |

The four loss flags tell readers **where** in the record stream a gap
sits. Combined with `rx_sequence` jumps (for app-queue drops only), they
let an analyst bound the uncertainty introduced by drops without having
to parse the diagnostic stream for correlation.

### 7.3 Units summary

| Field | Unit |
|---|---|
| `*_mono_us`, `*_esp_mono_us` | µs since ESP32 boot (int64) |
| `CanFrame.id` | integer, 11 bits if `extended=false` else 29 bits |
| `GpsNavigation.itow_ms`, `SyncPair.gps_tow_ms` | GPS time of week, ms |
| `*_e7` | 1e-7 degrees (u-blox native) |
| `*_e5` | 1e-5 degrees (u-blox native) |
| `*_e2` | 1e-2 (centi-units of the named quantity) |
| `*_mm`, `*_mm_s` | millimeters / millimeters per second |
| `TimePulse.sequence` | u32 counter, starts 0 at boot, +1 per pulse |
| `CanFrame.rx_sequence` | u64 counter, starts 0 at session start, +1 per delivered frame; gaps = app-queue drops |
| `drift_ppm` | parts per million, signed (fast-ESP ⇒ positive) |

### 7.4 `valid_flags` / `flags` / `flags2` (NAV-PVT)

Raw bytes from u-blox NAV-PVT. Per u-blox UBX protocol 14:

`valid_flags` (byte at NAV-PVT offset 11):

| Bit | Name | Meaning |
|---|---|---|
| 0 | validDate | UTC date is valid |
| 1 | validTime | UTC time is valid |
| 2 | fullyResolved | UTC time has nanosecond resolution |
| 3 | validMag | Magnetic declination valid (N/A on MAX-7Q) |

`flags` (byte at NAV-PVT offset 21):

| Bit | Name | Meaning |
|---|---|---|
| 0 | gnssFixOK | Valid fix, within DOP/accuracy masks |
| 1 | diffSoln | Differential corrections applied |
| 2-4 | psmState | Power save mode |
| 5 | headVehValid | (M8+) |
| 6-7 | carrSoln | (RTK; M8P+) |

Readers should treat these as opaque bitfields and look up meaning via
u-blox docs for the specific receiver.

### 7.5 DiagnosticType values

See the schema in §6 for the complete enum. Readers must tolerate unknown
values (new ones may be added in later firmware); render as
`DIAG_UNKNOWN(raw_int)`.

### 7.6 User annotations

`DiagnosticEvent` records with `type = DIAG_USER_ANNOTATION` (enum value
`60`) are emitted when a connected BLE client writes to the firmware's
Annotation characteristic. Semantics:

- `mono_us` is captured in the firmware's BLE write-callback at the
  instant the ATT write arrives, **before** payload validation or
  recorder enqueue. End-to-end latency from the human's button press to
  this sample includes iOS UI, BLE connection interval (typically
  15–30 ms), and the write-response round trip — on the order of tens to
  low hundreds of milliseconds, not microseconds. Analysts needing
  high-precision event timing (e.g. correlating an annotation to a
  single CAN frame) should treat this as an approximate marker, not a
  hardware-captured edge.
- `message` holds the exact UTF-8 bytes the client wrote, verbatim.
  Length is guaranteed to be `1..=128` bytes of valid UTF-8 — the
  firmware rejects anything else at the BLE layer, so malformed
  payloads never reach the log.
- `value` is always unset.
- The clock is the same monotonic ESP32 `esp_timer_get_time()` used by
  every other record in the file; readers convert to GPS time via the
  standard `SyncPair` interpolation from §7.1.
- There is no deduplication at the firmware layer. A client that
  re-submits the same string (e.g. after a user-initiated retry)
  produces two separate records; readers should not collapse them.

### 7.7 User session restart

`DiagnosticEvent` records with `type = DIAG_USER_SESSION_RESTART` (enum
value `61`) are emitted when a connected BLE client writes the
`START_NEW_SESSION` opcode (`0x01`) to the firmware's Control
characteristic. Semantics:

- The record is always the **final** `DiagnosticEvent` in the outgoing
  session's final file. The recorder flushes the chunk, closes the
  file, generates a new `SessionIdentity`, and opens file index `0000`
  of the new session. The new session's files carry no explicit
  backward pointer — the `message` field on this record forward-points
  to the new session's id instead.
- `mono_us` is captured in the firmware's BLE write-callback at the
  instant the ATT write arrives, **before** opcode validation or
  recorder enqueue. End-to-end latency from the human's button press
  to this sample is the same tens-to-low-hundreds of milliseconds that
  applies to user annotations (§7.6).
- `message` holds the 32-character lowercase hex representation of the
  **new** session's `session_id`. No separators, no NUL, no case
  variation. A reader looking at an old session's file can thus find
  the file(s) of the follow-on session by matching the directory name
  `/sdcard/logs/<message>/`.
- `value` is always unset.
- The clock is the same monotonic ESP32 `esp_timer_get_time()` used by
  every other record in the file; readers convert to GPS time via the
  standard `SyncPair` interpolation from §7.1.
- There is no deduplication at the firmware layer. Two consecutive
  `START_NEW_SESSION` writes within the same loop iteration would
  produce two restarts, each with its own `DIAG_USER_SESSION_RESTART`
  record in its own file; in practice the user-driven cadence makes
  this a non-issue.
- If the new-session file open fails (e.g. SD card pulled), no record
  is emitted on the new side, and the outgoing file's
  `DIAG_USER_SESSION_RESTART` message still names the session id the
  firmware *would have* opened. Readers must treat the pointer as a
  hint, not a guarantee of file existence.

### 7.8 Session descriptions

`SessionDescription` records are emitted when a connected BLE client
writes to the firmware's SessionDescription characteristic. Semantics:

- `mono_us` is captured in the firmware's BLE write-callback at the
  instant the ATT write arrives, **before** payload validation or
  recorder enqueue. End-to-end latency from the human's button press
  to this sample is the same tens-to-low-hundreds of milliseconds that
  applies to user annotations (§7.6).
- `text` holds the exact UTF-8 bytes the client wrote, verbatim.
  Length is guaranteed to be `1..=256` bytes of valid UTF-8 — the
  firmware rejects anything else at the BLE layer, so malformed
  payloads never reach the log.
- The clock is the same monotonic ESP32 `esp_timer_get_time()` used by
  every other record in the file; readers convert to GPS time via the
  standard `SyncPair` interpolation from §7.1.
- **Latest wins per session.** Within a session (same `session_id`
  across rotated files), the `SessionDescription` record with the
  largest `mono_us` is authoritative. Tools may also surface the
  earlier records to show how the operator refined the description.
  Zero `SessionDescription` records in a session = no description, not
  an error.
- **Re-emitted on file rotation.** When the firmware rotates a file
  mid-session, it emits a fresh `SessionDescription` record (same
  `text`, newly-captured `mono_us`) immediately after that file's
  `SessionStart`, so that each rotated file is self-describing. A
  naive "largest `mono_us`" reader still gets the correct text,
  because the text is identical to what the user last wrote. A reader
  that wants "when did the operator originally write this" should
  look for the earliest `mono_us` whose `text` is unchanged from the
  current one.
- **Cleared on `START_NEW_SESSION`.** The firmware's retained copy of
  the latest description is dropped at session restart; the new
  session starts with no description until the user writes one.
- There is no deduplication at the firmware layer. A client that
  re-submits the same string produces two separate records; readers
  should not collapse them.

### 7.9 Motion sensors

`ImuInfo` names a sensor and gives its mounting. Writers should emit it near the
start of every file, and again if the mounting changes.

`ImuSamples` holds a batch of evenly spaced samples:

- Sample `i` was taken at `mono_us + i * sample_period_ns / 1000`.
- Acceleration in g is `accel[k] * accel_g_per_lsb`. Rotation in degrees per
  second is `gyro[k] * gyro_dps_per_lsb`. Scales are in every batch so each one can
  be read alone.
- Values are in the sensor's own axes and **include gravity**. A sensor lying flat
  and still reads about +1 g upward.
- `accel` and `gyro` each hold a multiple of three values. If both are present they
  have the same length and the same sample times.
- To get vehicle axes, rotate by the latest `ImuInfo` for that `sensor`. Vehicle axes
  are X forward, Y left, Z up. If all four quaternion fields are 0 the mounting is
  unknown and readers must not assume one.
- `mount_source` says whether the rotation is only the expected mounting for this
  vehicle (`DEFAULT`) or was confirmed by moving it (`CALIBRATED`). Because samples
  are in sensor axes, a rotation found later can be applied to older recordings if
  the sensor has not been moved.
- Batches need not be continuous: a recorder may save motion only around events.
  `dropped_before` counts samples lost by accident, not samples left out on purpose.

### 7.10 Vehicle events

`VehicleEvent` records a conclusion reached by the recorder. The raw data it was
based on may also be in the file.

- All records about one event share an `event_id`.
- Lasting conditions use `STARTED` and later `ENDED`.
- A crash is `STARTED` at the suspected impact, then `CONFIRMED` or `CANCELLED`.
  Readers must treat one with neither as unconfirmed.
- `value` and `limit` have meaning only when `unit` is not empty, so that a real 0
  can be told apart from "not given".
- Recorder faults belong in `DiagnosticEvent`, not here.

### 7.11 Decoding definitions

`DecodingDefinition` stores the information needed to decode the file's CAN frames,
so a recording can be understood on its own.

- `format` identifies the content. `"dbc"` is a DBC text file. Other values are
  chosen by their makers; readers must ignore formats they do not know.
- A definition may be split into parts. Join `data` from `part_index` 0 to
  `part_count - 1`, then check `sha256` before use. Every part repeats the other
  fields.
- Writers must keep each record small enough for one chunk (§5). Parts of 4096 bytes
  or less are recommended.
- Writers should store the definition in every file, so each rotated file stands alone.
- Definitions are advice. Raw `CanFrame` records remain the authority, and readers may
  use a newer definition instead.

---

## 8. Example decode

Hypothetical minimal file (hex):

```
FILE HEADER
43 4C 47 31           magic "CLG1"
01 00                 container_version = 1
00 00                 file_header_flags = 0
2A 00 00 00           session_metadata_len = 42
<CRC32 of above 12 B> header_crc32
<42 bytes>            SessionStart protobuf
<CRC32 of 42 B>       session_crc32

CHUNK 0
43 48 4E 4B           chunk_magic "CHNK"
00 00 00 00           chunk_sequence = 0
17 00 00 00           payload_len = 23
02 00 00 00           record_count = 2
00                    flags = 0
00 00 00              reserved
<CRC32 of 20 B>       header_crc32

0E                    varint: next record is 14 bytes
0A 0C                 Record.payload = oneof field 1 (SessionStart), 12 bytes
<... 12 bytes ...>    SessionStart body (also at file head; may be repeated in-stream)

07                    varint: next record is 7 bytes
2A 05                 Record.payload = oneof field 5 (TimePulse), 5 bytes
<... 5 bytes ...>     TimePulse body

<CRC32 of 23 B>       payload_crc32
```

(The nested framing tags `0A 0C` and `2A 05` are standard protobuf:
tag = `(field_number << 3) | wire_type`, wire_type 2 = length-delimited,
followed by the varint length of the nested message.)

---

## 9. Compatibility and versioning

### 9.1 Reader obligations

A conformant v1 reader must:

- Reject files with `magic != 0x3147_4C43` (reads as "CLG1").
- Reject files with `container_version > 1`.
- Decode unknown proto3 fields silently (standard behavior).
- Accept unknown `Record.payload` variants and skip them cleanly by
  length (the varint length prefix allows this).
- Preserve unknown `DiagnosticType` enum values and render them as
  `DIAG_UNKNOWN(raw)`.

### 9.2 Writer obligations (firmware)

- Only emit `container_version = 1` under schema version 1.
- Never reuse a retired field number or enum value.
- Emit a new `SessionStart` whenever a file is opened (both initial and
  post-rotation).

### 9.3 Breaking change policy

Adding a record type, a field or an enum value is not a breaking change.
Container and schema version stay 1.

A breaking change (field-number reuse, incompatible semantic change)
requires:

1. A new package (`canopener.log.v2`).
2. A new file magic ("CLG2") and `container_version = 2`.
3. A reader updated to handle both.

### 9.4 Assigning numbers

- `Record.payload` numbers 1-31 belong to this standard and are assigned only
  by a change to this repository. Propose additions with an issue or pull
  request.
- Numbers 1000-1999 are for private use and will never be assigned here.
  Different makers may use the same private number, so a reader must check
  `SessionStart.hardware_platform` before interpreting one.
- Enum values and message fields are also assigned only here.

---

## 10. Error recovery

### 10.1 Corrupt or truncated chunks

- `header_crc32` mismatch: discard this chunk header; attempt to resync by
  scanning forward, at **every byte offset**, for the next occurrence of
  `CHNK` (`43 48 4E 4B`). Chunks have arbitrary lengths and are not aligned. Report as `ChunkHeaderCorrupted { offset }`.
- `payload_crc32` mismatch: discard this chunk's records; do not yield
  partial content. Report as `ChunkPayloadCorrupted { chunk_sequence,
  record_count_claimed, byte_offset }`. Continue to the next chunk.
- Short read (fewer bytes than expected): treat as end-of-file. If this
  happened mid-chunk, report as `IncompleteTailChunk { ... }`. The file
  is otherwise valid up to that point.

### 10.2 Out-of-order or missing chunk sequences

Not expected within one file. If observed, report
`ChunkSequenceAnomaly { expected, actual }` and continue — the content may
still be useful. Within one **session** across rotated files, chunk
sequences restart at 0 per file; this is not an anomaly.

### 10.3 Unknown record variants

Not an error. Skip the record by its length and continue. Readers should let
higher-level code see that an unknown record was present.

### 10.4 Reader recovery guarantees

A reader guided by this spec can:

- Distinguish a quiet CAN bus (no `CanFrame` records in a chunk but
  periodic `CanStatsSnapshot` / `DiagnosticEvent`) from a dropping bus
  (`AFTER_*` flags set, `DIAG_RX_*` diagnostics, nonzero
  `rx_queue_overruns`).
- Distinguish an intentional stop (final chunk has `LAST_CHUNK` flag
  and payload ends with a `SessionEnd`) from a power cut (final chunk is
  incomplete, no `SessionEnd`).
- Reconstruct the full chronological timeline by sorting `Record`s within
  each chunk by their embedded `mono_us`.
- Tie multiple files in one session via shared `session_id`.

---

## 11. Minimal reader pseudocode

```
open(file)
hdr = read(16)
assert hdr[0..4] == "CLG1"
assert u16_le(hdr[4..6]) == 1
sess_len = u32_le(hdr[8..12])
assert crc32(hdr[0..12]) == u32_le(hdr[12..16])
assert 0 < sess_len <= 65536
sess_bytes = read(sess_len)
sess_crc = u32_le(read(4))
assert crc32(sess_bytes) == sess_crc
session_start = proto_decode(SessionStart, sess_bytes)
yield SessionStart(session_start)

while not eof:
    chdr = read(24)
    if len(chdr) < 24: yield IncompleteTail; return
    assert chdr[0..4] == "CHNK"
    assert crc32(chdr[0..20]) == u32_le(chdr[20..24])
    payload_len = u32_le(chdr[8..12])
    assert payload_len <= 1_048_576
    payload = read(payload_len)
    trailer = read(4)
    if crc32(payload) != u32_le(trailer):
        yield ChunkPayloadCorrupted(...)
        continue

    off = 0
    while off < payload_len:
        (rec_len, nread) = decode_varint(payload[off..])
        off += nread
        rec = proto_decode(Record, payload[off..off+rec_len])
        off += rec_len
        yield rec
    assert off == payload_len
```

---

## 12. Change log

- 2026-11-27 — Initial v1 draft, pre-implementation. Fields may be
  renumbered before the first byte is written to SD. Any post-first-write
  change is a breaking change and bumps to v2.
- 2026-12-03 — Added `DIAG_USER_ANNOTATION = 60` to the
  `DiagnosticType` enum (§6) and a new §7.6 describing the semantics.
  **Non-breaking.** Container version stays `1`, schema version stays
  `1`, file magic stays `CLG1`. The §9.1 reader obligation already
  requires preserving unknown `DiagnosticType` values and rendering
  them as `DIAG_UNKNOWN(raw)`, so pre-existing readers surface
  annotations correctly (as unknown diagnostics with their `message`
  intact) without modification.
- 2026-12-03 — Added `DIAG_USER_SESSION_RESTART = 61` to the
  `DiagnosticType` enum (§6) and a new §7.7 describing the semantics.
  **Non-breaking** by the same §9.1 argument as the preceding change.
  Container version stays `1`, schema version stays `1`, file magic
  stays `CLG1`.
- 2026-12-03 — Added `SessionDescription` as a new top-level
  `Record.payload` variant on field number `10` (§6) and a new §7.8
  describing the semantics (latest-wins per session, re-emitted on
  file rotation, cleared on `START_NEW_SESSION`). **Non-breaking**
  by §9.1 (readers preserve unknown `Record.payload` variants) and
  §10.3 (unknown variants are not an error — readers yield them as
  `Record::Unknown`). Container version stays `1`, schema version
  stays `1`, file magic stays `CLG1`.
- 2026-12-28 — Moved to its own repository as an open standard. The schema is
  no longer duplicated in this document. Added number assignment rules and a
  private-use range (§9.4). Corrected resync: chunks are not aligned (§10.1).
  Documented early files with a doubled length (§5.1). **Non-breaking.**
- 2026-12-28 — Added `ImuInfo` (11), `ImuSamples` (12), `VehicleEvent` (13) and
  `DecodingDefinition` (14), with §7.9 to §7.11. **Non-breaking**: earlier readers
  skip them (§9.1).
