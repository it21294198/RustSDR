# RustSDR SSB BFO update

This update adds a live BFO (Beat Frequency Oscillator) control to the existing
SSB USB/LSB demodulator.

## Files

- `crates/rustsdr-app/src/main.rs` — complete replacement based on the latest
  SSB-enabled `main.rs` supplied for this update, with live BFO controls.
- `crates/rustsdr-dsp/src/ssb.rs` — complete replacement SSB demodulator with
  continuous complex BFO mixing.

The existing DSP `lib.rs` should already export `SsbDemodulator` and
`SsbSideband`; no `lib.rs` change is needed for this update.

## BFO controls

When USB or LSB is selected, the receiver panel displays:

- BFO slider: -3000 Hz to +3000 Hz, in 10 Hz steps
- Numeric BFO entry
- -100 Hz, -10 Hz, +10 Hz, and +100 Hz adjustment buttons
- Reset BFO

The BFO is shared with the receiver worker through `Arc<AtomicI32>`, so changes
are applied to subsequent IQ chunks while receiving. It does not retune the RF
centre frequency. The SSB demodulator maintains a phase accumulator to avoid
restarting the oscillator at each chunk boundary.

The BFO shifts recovered audio pitch. The SSB audio low-pass cutoff was widened
to 7 kHz so that the full +/-3 kHz offset does not immediately get removed by
the previous 3.4 kHz filter.

## Install

From the RustSDR workspace root:

1. Back up your current `crates/rustsdr-app/src/main.rs` and
   `crates/rustsdr-dsp/src/ssb.rs`.
2. Copy the two files from this bundle into the matching paths.
3. Run:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## Notes

- This is a source update, not a claim that the code has been compiled against
  your local workspace or tested against a live RF signal.
- Positive BFO values lower the recovered pitch; negative values raise it.
- If the BFO seems to affect audio quality near the ends of the range, use
  smaller offsets. The selected SSB passband itself remains 250–3000 Hz.
