# RustSDR DSP validation test package

This package adds deterministic end-to-end synthetic IQ tests for the current `rustsdr-dsp` demodulators. It does not change the demodulator implementations.

## Install

Copy `rustsdr-dsp/tests/demod_validation.rs` into the existing repository at:

`crates/rustsdr-dsp/tests/demod_validation.rs`

No Cargo dependencies or public API changes are required.

## Run

From the RustSDR workspace root:

```bash
cargo test -p rustsdr-dsp --test demod_validation -- --nocapture
cargo test --workspace
```

The tests synthesize 2.4 MS/s unsigned 8-bit IQ for AM, WFM, NFM, USB, LSB and CW. They verify that expected audio tones are recovered above conservative amplitude thresholds and that AM processing is invariant to input chunk boundaries.

## Important

These tests have been authored against the uploaded DSP source, but have not been executed in this environment. Treat any threshold failures as useful validation findings, not as proof that the test is wrong. Passing synthetic tests is not a substitute for listening to real RF captures or validating sensitivity, selectivity, distortion, noise performance and frequency calibration.
