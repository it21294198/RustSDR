# RustSDR recording and playback integration

This workspace now connects the `rustsdr-recording` crate to the GUI receiver pipeline.

## Features

- Record raw RTL-SDR unsigned 8-bit interleaved IQ (`I0,Q0,I1,Q1,...`) into `.rsdr` files.
- Store the initial centre frequency, sample rate, optional gain, device name, and recording timestamp in the file metadata.
- Stop and finalize a recording from the GUI. The writer is flushed when recording is stopped or the receiver exits.
- Load and play `.rsdr` files without an RTL-SDR connected.
- Reuse the same spectrum, waterfall, demodulation, squelch, channel-filter, and audio pipeline for hardware and file playback.
- Change playback speed from 0.25x to 4.0x while playback is running.

## GUI workflow

### Record IQ

1. Select **RTL-SDR hardware** as the IQ source.
2. Scan for and select the RTL-SDR device.
3. Enter a destination path in **Save IQ to**. For example: `capture.rsdr` or `/Users/you/Recordings/capture.rsdr`.
4. Start the receiver.
5. Click **Record IQ**.
6. Click **Stop Recording** when finished. Stopping the receiver also finalizes an active recording.

Relative paths are resolved against the directory from which RustSDR was launched.

### Play a recording

1. Select **Recorded IQ (.rsdr)** as the IQ source.
2. Enter the path to an existing `.rsdr` file.
3. Click **Load**. RustSDR reads the metadata and updates the centre frequency, sample rate, and gain fields.
4. Choose a playback speed between 0.25x and 4.0x.
5. Click **Play Recording**. An RTL-SDR device is not required.
6. Click **Stop Receiver** to stop playback early. Playback also stops at end-of-file.

## Important behaviour and current limitations

- Recording captures raw IQ before channel filtering, demodulation, or squelch. Audio and display settings do not alter the saved samples.
- Tuning is disabled during recording and playback. This keeps the v1 metadata's single centre-frequency value accurate.
- AFC is paused during recording and is not applied to playback.
- Playback uses the sample rate stored in the file. The current audio demodulators still require 2.400 MS/s, as they do for live hardware.
- The GUI currently accepts a typed file path rather than opening a native file picker.
- The v1 `.rsdr` format stores initial receiver metadata and raw IQ only; it does not yet store retune events or other time-varying receiver settings.
