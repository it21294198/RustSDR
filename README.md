# RustSDR — CW reception and resizable panels

This update builds on the SSB bandwidth + BFO + AGC bundle.

## CW mode

- Adds a `CW — Morse code` demodulation mode.
- Uses the existing SSB USB product detector with a narrower 250–800 Hz passband (550 Hz nominal passband).
- Keeps the live beat-pitch control, labelled `CW beat pitch` in CW mode.
- Keeps SSB audio AGC available for CW reception.
- CW audio still uses the existing 48 kHz mono output path.

To receive CW, select CW, tune the RF centre frequency close to the Morse carrier, start the receiver, then use the beat-pitch control to adjust the audible tone. The 550 Hz filter is a basic narrow CW filter, not a full contest-grade roofing filter or decoder.

## Resizable UI areas

- Drag the vertical handle between the hardware and receiver configuration columns to resize their widths.
- Drag the horizontal handle below the spectrum plot to change spectrum height.
- Drag the horizontal handle below the waterfall plot to change waterfall height.
- The main content is vertically scrollable so smaller window sizes remain usable.
- The native application window remains resizable; its minimum size is unchanged.

## Files

Replace:

- `crates/rustsdr-app/src/main.rs`
- `crates/rustsdr-dsp/src/ssb.rs`

No `lib.rs` changes are needed if the previous SSB exports are already present:

```rust
pub use ssb::{SsbBandwidth, SsbDemodulator, SsbSideband};
```

Preserve all other workspace files and existing DSP module exports.

## Build and test

From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Notes

- This update was generated from the previous SSB AGC source bundle and retains its BFO, bandwidth, and AGC controls.
- It has not been compiled against the local workspace. Run the commands above and share any compiler output if a fix is needed.
