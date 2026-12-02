# rustsdr-recording

Stage 2, Part 1 for RustSDR: a native Rust raw-IQ recording format and reader.

## Format v1

A `.rsdr` file is:

1. 8-byte signature: `RUSTSDR\\0`
2. 2-byte little-endian format version (`1`)
3. 4-byte little-endian JSON metadata length
4. UTF-8 JSON metadata
5. Raw unsigned 8-bit interleaved IQ bytes (`I0,Q0,I1,Q1,...`)

The IQ payload is copied byte-for-byte. It is not demodulated or resampled.
Metadata stores center frequency, sample rate, optional gain, device name,
recording start time and IQ format. Version 1 uses a bounded 64 KiB metadata
header and rejects incomplete IQ pairs.

## API

- `IqRecordingMetadata::new(center_frequency_hz, sample_rate_hz)`
- `IqRecordingWriter::create(path, &metadata)`
- `IqRecordingWriter::write_iq(&[u8])`
- `IqRecordingWriter::finish()`
- `IqRecordingReader::open(path)`
- `IqRecordingReader::read_chunk(max_bytes)`
- `RealtimeIqPlayback::open(path)` and `read_chunk()`
- `RealtimeIqPlayback::set_speed(1.0)` for real-time playback

The generic reader/writer APIs also accept any `Read`/`Write`, making the format
easy to unit-test and integrate with other backends.

## Add to the workspace

Add `"crates/rustsdr-recording"` to the root workspace `members`, then run:

```bash
cargo test -p rustsdr-recording
```

No SDR FFI, native SDR library, external process or C/C++ code is used.

## Integration status

This is the recording-format and playback-engine foundation. The next integration
change will connect the writer to the live IQ stream and adapt `RealtimeIqPlayback`
to the application's existing IQ stream interface. The GUI controls are not
included in this first package.
