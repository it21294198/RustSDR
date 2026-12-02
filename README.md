# RustSDR optional channel bandwidth filter

This update adds an optional Airspy-style, software channel filter to the existing RustSDR app.

## Files

Replace:

`crates/rustsdr-app/src/main.rs`

with the `main.rs` included in this package.

No Cargo dependencies or workspace manifest changes are required. The code uses the existing `egui`, `std`, and atomic types already used by the app.

## Behaviour

- `Enable experimental channel filter` is OFF by default.
- Presets: 12.5, 25, 50, 100, 150, 200, 300, 500 kHz, 1 MHz, and 1.5 MHz.
- The lower and upper edges are independently draggable on the spectrum plot.
- The selected region and edges are also drawn on the waterfall.
- The filter is applied to the IQ data sent to the selected demodulator/audio path.
- The spectrum and waterfall continue to display the original, unfiltered IQ stream. This is intentional, so filtered and unfiltered RF can be compared visually while testing.
- The filter is a software complex channel filter: it shifts the midpoint of the selected band to DC and applies a cascaded 4th-order Butterworth low-pass to I and Q.
- Changing either edge reconfigures the filter live. A minimum 5 kHz passband is enforced.

## Build and test

From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

The source has not been compiled in this environment because a Rust toolchain/workspace is not available here. Treat this as an integration update to compile and validate locally.

## Suggested A/B test

1. Start the RTL-SDR at 2.4 MS/s and tune to a known station.
2. Start audio output.
3. Leave `Enable experimental channel filter` unchecked and listen.
4. Enable it and compare the audio.
5. Try 150–200 kHz for WFM, 25–50 kHz for NFM, and wider/narrower values as appropriate for AM/SSB.
6. Drag the blue lower/upper edges around the desired channel and listen for adjacent-channel rejection.
7. Disable the checkbox to return to the original unfiltered demodulator input.

## Important limitations

- This is a software DSP filter, not the RTL-SDR tuner hardware IF filter.
- The bandwidth values are nominal passband selections; the Butterworth response has gradual skirts, not brick-wall edges.
- It affects demodulated audio only. The spectrum, waterfall, RF channel-level meter, and hardware stream remain unfiltered reference views.
- Use the 2.4 MS/s sample rate for the current audio demodulators, as required by the existing receiver implementation.
- The implementation should be validated on real WFM/NFM/AM/SSB signals. In particular, compare audio quality and CPU use with the filter enabled at narrow bandwidths.
