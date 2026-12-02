# RustSDR: NFM and keyboard/wheel tuning update

This update adds a first-pass narrowband FM receiver while retaining the existing WFM path.

## Files

Copy these files into the matching locations in your RustSDR workspace:

- `crates/rustsdr-dsp/src/lib.rs` — updated DSP crate root with NFM exports.
- `crates/rustsdr-dsp/src/nfm.rs` — new NFM demodulator.
- `crates/rustsdr-app/src/main.rs` — updated application with WFM/NFM selection and live frequency control.

No new Cargo dependencies are required. The existing `cpal`, `num-complex`, and `rustfft` dependencies are used.

## Features

### NFM

- 12.5 kHz and 25 kHz channel bandwidth choices.
- Input rate: 2.4 MS/s.
- Output: mono 48 kHz audio.
- Existing CPAL output queue and audio device pipeline are reused.
- DSP state and queued audio are reset when tuning.

This is an initial mono NFM implementation. It does not include CTCSS/DCS decoding, squelch, de-emphasis configuration, or automatic channel-spacing detection.

### Frequency control

The center-frequency `DragValue` remains available while the receiver is running:

- Click the MHz value and type a frequency.
- Scroll the mouse wheel while hovering over the value to adjust it.
- The current implementation uses a 1 kHz-per-step drag speed (`0.001 MHz`).
- A changed value is sent to the active receiver for live retuning.

## Build

From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Using NFM

1. Set the receiver sample rate to `2.400 MS/s`.
2. Stop the receiver if it is already running.
3. Select `NFM — Narrowband FM`.
4. Select the channel filter bandwidth:
   - `12.5 kHz` for narrow channel plans.
   - `25 kHz` for wider channel plans.
5. Start the receiver.
6. Press `Play Audio`.

The WFM option remains available. Select WFM and use the existing mono broadcast-FM path.

## Notes

- The receiver's center frequency must be set to the RF channel center. Use the frequency field or click the spectrum.
- The NFM implementation currently requires 2.4 MS/s, just like the current WFM implementation.
- This code has been generated as an incremental source update; compile and test it on the target workspace before relying on it for reception.
