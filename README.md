# RustSDR — Adjustable audio squelch update

This update builds on the CW + resizable UI package. It preserves CW, SSB bandwidth selection, BFO, SSB AGC, and the adjustable hardware/spectrum/waterfall panels.

## New feature: audio squelch

- Live enable/disable control.
- Adjustable gate threshold from -80 to -20 dBFS.
- 3 dB hysteresis helps prevent rapid switching near the threshold.
- Smoothed opening and closing to reduce clicks.
- Applies to demodulated WFM, NFM, AM, SSB, and CW audio.
- Default is disabled.

**Important distinction:** this first implementation is an audio-level noise gate, not a true RF squelch based on carrier-to-noise ratio or tuner RSSI. It can suppress quiet speech if the threshold is set too high. Start around -50 dBFS and adjust carefully.

## Files

Replace `crates/rustsdr-app/src/main.rs`. The DSP file `crates/rustsdr-dsp/src/ssb.rs` is included unchanged to keep the update self-contained and preserve the preceding CW/SSB implementation.

No `lib.rs` changes are needed.

## Build and test

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

The archive is generated from the previous CW/resizable source bundle. It has not been compiled against your local workspace; run the checks above before relying on it.
