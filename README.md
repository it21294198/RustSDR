# RustSDR: Mono WFM Audio milestone

This update adds first-pass mono wideband-FM broadcast demodulation and native audio playback.

## Files

Copy these into the existing workspace:

- `Cargo.toml` -> workspace root `Cargo.toml`
- `crates/rustsdr-app/Cargo.toml` -> same path
- `crates/rustsdr-app/src/main.rs` -> same path
- `crates/rustsdr-dsp/src/lib.rs` -> same path
- `crates/rustsdr-dsp/src/wfm.rs` -> new file

The supplied `rustsdr-dsp/src/lib.rs` was retained and extended with the WFM module export.

## Build

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

On macOS, CPAL uses CoreAudio. On Linux, install the development packages required by your distribution's audio backend (commonly ALSA development headers). On Windows, CPAL uses native Windows audio APIs.

## How to listen

1. Set the receiver sample rate to **2.400 MS/s**. This initial WFM DSP implementation intentionally requires this rate.
2. Scan and select your RTL-SDR.
3. Start the receiver.
4. Click a strong FM broadcast station on the spectrum to tune it to the center frequency.
5. Press **Play Audio** in the Receiver Configuration panel.
6. Adjust macOS system volume or use headphones.
7. Press **Stop Audio** to mute/stop playback without stopping the spectrum display.

## DSP details and limitations

- Input is interleaved unsigned 8-bit RTL-SDR IQ.
- The selected station must be tuned near the receiver center frequency; click-to-tune currently centers the station.
- Channel filtering and decimation: 2.4 MS/s -> 240 kS/s.
- FM phase discriminator, 75 us de-emphasis, audio low-pass filtering and decimation: 240 kS/s -> 48 kHz.
- Mono only: no stereo pilot decoding and no RDS.
- The initial FIR implementation is intended for a first listening test, not a calibrated broadcast receiver.
- The default audio output device is used. Device selection and a GUI volume control are future improvements.
- If you change the receiver sample rate away from 2.4 MS/s, WFM demodulator construction will report an error; set it back to 2.4 MS/s for this milestone.
- The audio queue is bounded to limit latency if the audio callback falls behind.

## Notes

The worker shares incoming IQ data between spectrum processing and WFM audio processing. Audio is processed only while playback is enabled. Tuning resets the demodulator and clears queued audio to avoid carrying samples from the previous station into the new station.
