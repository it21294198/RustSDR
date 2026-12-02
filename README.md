# RustSDR AM completion update

## Files
- `am.rs` — replace `crates/rustsdr-dsp/src/am.rs`
- `main.rs` — replace `crates/rustsdr-app/src/main.rs`

## Required export change
In `crates/rustsdr-dsp/src/lib.rs`, replace the existing AM re-export:

```rust
pub use am::AmDemodulator;
```

with:

```rust
pub use am::{AmBandwidth, AmDemodulator, AmDetectionMode};
```

Keep the existing `pub mod am;` declaration.

## AM features added
- Selectable channel bandwidth: 5, 6, 8, 10 and 12 kHz.
- Audio AGC with smoothed RMS tracking, fast gain reduction and slower recovery.
- Synchronous AM detector using a narrow-band carrier tracking loop.
- Existing envelope detector retained as the default and selectable fallback.
- AM controls are integrated into the existing receiver configuration panel.
- Bandwidth is selected before starting the receiver; detector and AGC can be toggled live.

## Notes
The synchronous detector is a practical first carrier-recovery implementation, not a fully validated broadcast-grade PLL. For best results, tune the AM carrier close to the receiver centre frequency and compare envelope and synchronous modes on a known AM station. The channel bandwidth is the approximate full occupied width.

## Build and test
From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

I could not compile against your local workspace in this environment. Run these commands locally and share any compiler/test output so the integration can be corrected against your exact crate versions.
