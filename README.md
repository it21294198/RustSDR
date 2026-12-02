# RustSDR — FM Automatic Frequency Control (AFC)

This update builds on the RF channel-level meter / RF squelch bundle and preserves the existing CW, SSB, BFO, AGC, audio squelch, RF squelch, and resizable spectrum/waterfall UI.

## New feature

- Live AFC toggle for WFM and NFM.
- Estimates residual frequency offset from mean instantaneous IQ phase increments.
- Removes per-chunk I/Q mean to reduce DC-offset influence.
- Smooths the estimate, then adjusts the RTL-SDR tuner at most every 250 ms.
- Limits each correction step to 500 Hz and total correction to ±25 kHz.
- Displays estimated residual offset in Hz.
- Manual tuning resets AFC correction and its estimate.
- AFC is disabled by default and is unavailable for AM, SSB, and CW.

## Important limitations

This is a first-pass AFC intended for FM channels. FM program audio can have a non-zero short-window average frequency deviation, and weak signals/noise can corrupt phase-based estimates. The smoothing, deadband, update interval, and correction limits reduce but do not eliminate this risk. If the displayed offset wanders or the station drifts, turn AFC off. Do not use it as a calibrated frequency reference. The implementation has not been validated against live RF captures.

## Files

Replace `crates/rustsdr-app/src/main.rs`. The included `crates/rustsdr-dsp/src/ssb.rs` is unchanged and is present only to keep the update bundle consistent with the previous release. No `lib.rs` changes are needed.

## Build and test

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

The source archive is generated from the previous RF S-meter update. The AFC helper includes synthetic-tone unit tests. The complete workspace has not been compiled in this environment; run the commands above locally before using the feature.
