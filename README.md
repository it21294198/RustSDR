# RustSDR

A native Rust desktop SDR receiver built with `egui/eframe`, designed around a hardware-independent IQ/DSP pipeline. The current hardware backend supports RTL-SDR devices through the Rust `rs-rtl` crate. The application does not use an external SDR command-line process or an SDR-specific C/C++ library.

## Current capabilities

- RTL-SDR device discovery and live unsigned 8-bit interleaved IQ capture.
- 25–1760 MHz frequency navigator, click-to-tune spectrum, frequency step controls, bookmarks and band presets.
- WFM, NFM, AM, SSB-USB, SSB-LSB and CW demodulation with audio output.
- Spectrum analyzer, peak hold, zoom/pan, frequency markers and waterfall history/palettes.
- Raw IQ `.rsdr` recording and real-time playback through the same spectrum/DSP pipeline.
- Frequency range scanner with dwell, step and dBFS threshold controls.
- Runtime FFT sizes from 1024 to 65536 and exponential FFT averaging in the linear-power domain.
- Spectrum peak detection, peak/noise estimate, approximate contiguous −20 dB bandwidth, IQ constellation and IQ summary metrics.

## Workspace layout

```text
crates/
  rustsdr-core/       Shared receiver and device types
  rustsdr-hardware/   RTL-SDR hardware abstraction
  rustsdr-dsp/        FFT and analogue demodulators
  rustsdr-recording/  .rsdr IQ recording and playback format
  rustsdr-analysis/   Bookmarks, band presets, scanner and signal analysis
  rustsdr-app/        egui desktop application
```

## Build and test

From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

To run the new feature tests alone:

```bash
cargo test -p rustsdr-analysis
```

The analysis crate tests cover bookmark validation/persistence, band preset ranges, supported FFT sizes, peak detection thresholds and spacing, linear-power spectrum averaging, IQ constellation sampling/metrics, scanner configuration/dwell/termination/deduplication, and spectrum metrics.

## Notes

- The scanner is sequential: one RTL-SDR tuner is retuned between centre frequencies. Its step is a centre-frequency hop; keep it at or below the configured sample rate to avoid gaps between inspected spans.
- Scan threshold and displayed levels are relative dBFS, not calibrated dBm/RSSI.
- Occupied bandwidth is an approximate contiguous width around the strongest bin at a −20 dB relative threshold; it is not a standards-certified OBW measurement.
- Band presets are convenience ranges only. Frequency allocations and permitted use vary by country; check local regulations before transmitting or using a preset operationally. RustSDR is receive-only.
- The `.rsdr` v1 format stores one centre frequency and sample rate for the recording. Tuning is disabled while recording or playing a file.
- The receiver's nominal tuning range is hardware-dependent; reception quality also depends on antenna, RF environment and tuner performance.
