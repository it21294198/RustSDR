# RustSDR Advanced Radio Suite

This workspace adds four hardware-independent Rust plugin crates:

- `rustsdr-scanner`: overlapping instantaneous-bandwidth scan plan, multi-peak FFT detection, duplicate merging, hold/hysteresis, activity history, CSV and JSON session export.
- `rustsdr-channelizer`: multiple virtual receiver channels from one IQ stream using NCO translation, FIR low-pass filtering and decimation. Each channel owns independent filter/NCO state.
- `rustsdr-visualization`: bounded constellation samples, I/Q histograms, phase-increment carrier-offset estimate, modulation hints, spectrogram history and spectrum metrics.
- `rustsdr-decoder`: Bell-202 AFSK1200 tone demodulation, AX.25 FCS/frame parsing helpers, and an ADS-B Mode-S PPM frame extraction prototype.

## Build

```sh
cargo fmt --all
cargo check --workspace
cargo test -p rustsdr-scanner
cargo test -p rustsdr-channelizer
cargo test -p rustsdr-visualization
cargo test -p rustsdr-decoder
cargo test --workspace
```

## Important integration notes

These crates expose plugin APIs; the existing egui app still needs UI wiring for the scanner table, constellation/histogram/spectrogram views and multi-VFO controls. The current hardware worker is still the single shared IQ source. The channelizer can split that stream into virtual receivers; each receiver must then route its filtered complex samples to a matching demodulator/audio queue. Do not open the RTL-SDR separately per VFO.

The scanner uses one FFT frame to detect many peaks over the captured bandwidth. Scan centers are overlapped according to `coverage_fraction`; the host must retune to each returned center and allow tuner settling before trusting frames. Signal hold prevents rapid re-tuning while a signal remains active; duplicate detections are merged by frequency tolerance.

The modulation classifier is a heuristic hint, not a standards-compliant classifier. Frequency-offset estimation from average phase increment is meaningful for a residual carrier or sufficiently narrowband signal; it is not a universal CFO estimator for arbitrary modulation. SNR and bandwidth values are relative estimates from the current FFT and are not calibrated dBm measurements.

ADS-B PPM extraction is an early decoder component. A robust live ADS-B receiver additionally needs preamble detection, adaptive thresholding, resampling/timing recovery, CRC/parity handling and message-field decoding validated against recorded captures. AFSK1200 currently emits tone decisions; a complete APRS path still needs continuous timing recovery, NRZI/HDLC framing and AX.25 UI-frame validation.

No C/C++ SDR library or external SDR process is introduced by these crates.

## Suggested host wiring

The application worker should read each `IqStream` chunk once and fan it out to the shared spectrum processor, scanner, recording writer, visualization samplers and channelizer. Avoid separate USB streams for each virtual receiver.

```rust
// Pseudocode: keep this work on the existing receiver worker.
let spectrum = spectrum_processor.process_iq_u8(
    &iq_chunk, center_frequency_hz, sample_rate_hz
)?;
let new_signals = scanner.observe(&spectrum, monotonic_or_unix_ms);
shared_spectrogram.push(&spectrum);
let channel_outputs = channelizer.process_iq_u8(&iq_chunk);
for channel in channel_outputs {
    let channel_iq_u8 = channel.to_iq_u8();
    // Route to an independent demodulator and audio queue for channel.id.
}
```

For continuous scan operation, the host must implement a dwell timer, call `advance()` when the scanner is in `Scanning`, tune the existing stream to the returned center, discard tuner-settling samples, and then resume FFT analysis. The scanner deliberately does not own or open hardware.
