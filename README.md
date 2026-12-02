# RustSDR — AM demodulation update

This update builds on the previous WFM/NFM + keyboard frequency tuning bundle.

## Added
- AM demodulation mode in the receiver mode selector.
- `AmDemodulator` in `crates/rustsdr-dsp/src/am.rs`.
- AM envelope detection, DC removal, audio low-pass filtering, and 48 kHz mono output.
- AM DSP reset on retune and when audio playback starts.
- Existing WFM and NFM paths retained.

## Install
Extract this archive into the RustSDR workspace, replacing the included files:
- `crates/rustsdr-dsp/src/lib.rs`
- `crates/rustsdr-app/src/main.rs`

Add the new file:
- `crates/rustsdr-dsp/src/am.rs`

Keep your existing `wfm.rs` and `nfm.rs` unchanged.

## Run
```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Notes
- AM currently expects a 2.400 MS/s input rate.
- Output is mono 48 kHz.
- This is a basic envelope detector; synchronous AM detection, selectable AM bandwidth, and AGC controls are not included yet.
- Tune the carrier close to the receiver center frequency for best results.
- This source update has not been compiled against your full local workspace in this environment.
