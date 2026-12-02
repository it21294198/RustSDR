# RustSDR

A native Rust desktop SDR receiver built with `egui/eframe`, designed around a hardware-independent IQ/DSP pipeline. The RTL-SDR backend uses the Rust `rs-rtl` crate. The project does not use an external SDR command-line process or an SDR-specific C/C++ library.

## Existing application features

- RTL-SDR discovery and unsigned 8-bit interleaved IQ capture.
- 25–1760 MHz frequency navigation, spectrum click-to-tune, bookmarks and band presets.
- WFM, NFM, AM, SSB-USB, SSB-LSB and CW demodulation with audio output.
- Spectrum analyzer, peak hold, zoom/pan, markers and waterfall.
- Raw IQ `.rsdr` recording and playback through the existing DSP pipeline.
- FFT size selection, FFT averaging, peak detection and basic IQ constellation/metrics.

## Advanced plugin crates added

```text
crates/
  rustsdr-core/          Shared receiver/device types
  rustsdr-hardware/      RTL-SDR backend and IQ stream
  rustsdr-dsp/           FFT and analogue demodulators
  rustsdr-recording/     .rsdr IQ recording/playback
  rustsdr-analysis/      Existing bookmarks, presets and basic analysis
  rustsdr-scanner/       Wideband scan planning, multi-peak detection, hold, activity log, CSV/JSON
  rustsdr-channelizer/   Multiple virtual receiver channels from one IQ stream
  rustsdr-visualization/ Constellation data, IQ histograms, CFO estimate, modulation hints, spectrogram
  rustsdr-decoder/       AFSK1200, AX.25 frame/FCS helpers, ADS-B PPM prototype
  rustsdr-app/           egui desktop application
```

The four advanced crates expose independent, hardware-agnostic APIs and are dependencies of the app package. They are designed to be integrated into the existing receiver worker, not to open additional RTL-SDR streams. The current egui panels and worker still need the final UI/worker wiring for the new wideband scanner, multi-VFO audio routing, spectrogram/histogram views and live digital-decoder panels. See `ADVANCED_RADIO_SUITE.md` for API notes and integration constraints.

## Build and test

```bash
cargo fmt --all
cargo check --workspace
cargo test -p rustsdr-analysis
cargo test -p rustsdr-scanner
cargo test -p rustsdr-channelizer
cargo test -p rustsdr-visualization
cargo test -p rustsdr-decoder
cargo test --workspace
cargo run --release -p rustsdr-app
```

The new plugin crates add 30 unit tests covering scan coverage and deduplication, multiple peaks per FFT, hold/pause/resume and CSV export; multi-VFO validation, filtering and IQ conversion; IQ histograms, carrier-offset estimation, spectrogram history, modulation hints and spectrum metrics; and AFSK tone decisions, NRZI, HDLC, AX.25 FCS/frame parsing and ADS-B CRC/PPM extraction. These tests are included but have not been executed in this environment.

## Engineering limitations

- A single RTL-SDR tuner can capture only one instantaneous RF bandwidth at a time. Multiple VFOs can receive simultaneously only when they fit inside that captured bandwidth. The channelizer implements independent NCO/FIR/decimation paths; the app still needs to route each output into its own demodulator and audio queue.
- The scanner scans overlapping instantaneous bandwidth regions and finds multiple local peaks in each FFT. The host worker must perform dwell timing, tune the same stream to each center and discard samples during tuner settling.
- Levels and SNR are relative estimates in dBFS, not calibrated dBm/RSSI. Occupied bandwidth is an FFT-based estimate, not a standards-certified measurement.
- Modulation classification is an assistance heuristic. Carrier-offset estimates from phase increments are best suited to residual-carrier/narrowband signals and are not universally valid for arbitrary modulation.
- AFSK1200 currently provides Bell-202 tone decisions, NRZI/HDLC helpers and AX.25 frame/FCS parsing. A complete APRS receiver still needs robust symbol timing recovery and an end-to-end recorded-capture validation suite. ADS-B PPM extraction is a prototype; live operation needs robust preamble detection, timing recovery, CRC/parity handling and message-field decoding.
- Frequency allocations and permitted use vary by country. Presets are receive-only convenience ranges; check local rules.
