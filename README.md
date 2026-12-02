# RustSDR — SSB AGC update

This update builds on the previous SSB bandwidth + BFO implementation.

## What's new

- SSB audio AGC (automatic gain control), enabled by default.
- Live GUI checkbox to enable/bypass AGC while receiving.
- Fast attack and slower release envelope/gain smoothing to reduce clipping and volume pumping.
- AGC is applied after SSB audio filtering and before the final output limiter.
- Adds basic tests for AGC state and finite, bounded output.

## Files

Replace these files in the RustSDR workspace:

- `crates/rustsdr-app/src/main.rs`
- `crates/rustsdr-dsp/src/ssb.rs`

The previous SSB export in `crates/rustsdr-dsp/src/lib.rs` must remain:

```rust
pub use ssb::{SsbBandwidth, SsbDemodulator, SsbSideband};
```

Do not replace the rest of `lib.rs`; preserve the other DSP module declarations and exports.

## Build and test

Run from the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Notes

- AGC is enabled by default for SSB USB and LSB.
- Use the `SSB audio AGC` checkbox to bypass it while receiving.
- The AGC target and attack/release constants are currently fixed in `ssb.rs`; there is no AGC speed or target-level control yet.
- This source bundle was generated from the previous SSB bandwidth update. It has not been compiled against the user's local workspace; run the commands above and share any compiler output if a fix is needed.
