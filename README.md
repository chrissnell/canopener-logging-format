# canopener-logging-format

An open file format (`.clg`) for recording CAN bus traffic together with GPS,
motion and timing data, designed for small devices that can lose power at any moment.

Records are Protocol Buffers messages, grouped into checksummed chunks. After a
power cut, everything up to the last complete chunk remains readable.

| Path | Contents |
|---|---|
| [`docs/log-format-v1.md`](docs/log-format-v1.md) | Specification |
| [`schema/canopener_log_v1.proto`](schema/canopener_log_v1.proto) | Record definitions |
| `crates/canopener-log-codec` | Rust types generated from the schema |
| `crates/canopener-log-reader` | Rust reader, with recovery from damaged files |
| `crates/canopener-log-writer` | Rust writer for any `std::io::Write` |
| `testdata/v1` | Synthetic files and expected results for testing a reader |

The recording's protobuf package is `canopener.log.v1` and files start with `CLG1`.

## Try it

```sh
cargo test
cargo run -p canopener-log-reader --example dump -- testdata/v1/all-records.clg
```

## Writing your own reader

Follow the specification, then read each file in `testdata/v1` and compare with
`expected.json`. A reader should continue past damaged chunks and unknown records.

## Adding record types

Record numbers are assigned in this repository, so open an issue or pull request.
Numbers 1000-1999 are free for private use. See section 9.4 of the specification.

Recordings can contain vehicle serial numbers and location history. Do not attach
real recordings to issues.

## License

MIT
