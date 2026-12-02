# RustSDR SSB update

This update adds mono SSB reception in USB and LSB modes to the supplied RustSDR application.

## Files

- `crates/rustsdr-dsp/src/ssb.rs` — new SSB DSP implementation.
- `crates/rustsdr-app/src/main.rs` — supplied application updated with USB/LSB choices and audio-worker integration.
- `DSP_LIB_ADDITIONS.txt` — two lines to add to the existing DSP crate root.

## Apply

1. Back up the current files.
2. Copy the included `main.rs` to `crates/rustsdr-app/src/main.rs`.
3. Copy `ssb.rs` to `crates/rustsdr-dsp/src/ssb.rs`.
4. Add the two declarations from `DSP_LIB_ADDITIONS.txt` to `crates/rustsdr-dsp/src/lib.rs`. Do not replace the rest of that file.
5. Run:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Current SSB limitations

- Requires 2.400 MS/s input, matching the existing AM/NFM/WFM DSP implementations.
- Fixed 250–3000 Hz voice passband.
- Tune the SDR center frequency close to the suppressed carrier; no fine BFO control yet.
- Mono audio only. No stereo, CW mode, noise blanker, or adaptive AGC.
- This is an initial implementation and has not been compiled or tested against the user's local workspace in this environment.

## Usage

Select `SSB — USB` or `SSB — LSB`, start the receiver, then press `Play Audio`. Tune close to the signal's suppressed carrier. If speech sounds unnatural or silent, adjust the center frequency in small steps; a fine BFO control is a planned follow-up.
