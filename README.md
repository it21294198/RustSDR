# RustSDR — configurable SSB bandwidth

Adds selectable SSB receive bandwidth while preserving the previous BFO implementation.

## Included files
- `crates/rustsdr-app/src/main.rs`
- `crates/rustsdr-dsp/src/ssb.rs`

## Install
Replace those two files in your RustSDR workspace. This bundle assumes the previous BFO update is installed; the included `main.rs` contains the BFO controls and the new bandwidth selector.

In `crates/rustsdr-dsp/src/lib.rs`, update the existing SSB export to:
```rust
pub use ssb::{SsbBandwidth, SsbDemodulator, SsbSideband};
```
Do not replace your entire `lib.rs`; retain all existing module declarations and exports.

## Usage
Select SSB-USB or SSB-LSB, choose 1.8, 2.4, or 3.0 kHz, then start the receiver. Stop the receiver before changing bandwidth. The lower passband edge remains 250 Hz. BFO remains adjustable during reception.

## Verify
From the workspace root:
```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

The source bundle has not been compiled against your local workspace in this environment.
