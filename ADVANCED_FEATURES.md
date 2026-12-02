# RustSDR advanced feature implementation

## 1. Frequency bookmarks and band presets

- Save the current frequency and demodulation mode under a user-entered label.
- Bookmarks are persisted in `~/.config/rustsdr/bookmarks.json` on macOS/Linux, or `%APPDATA%\\RustSDR\\bookmarks.json` on Windows.
- Existing bookmarks can be selected to restore frequency and demodulation mode or removed with the adjacent `×` control. When a receiver is already running, frequency is tuned immediately; a different saved demodulation mode requires stopping and restarting the receiver.
- Presets include FM broadcast, airband, 2 m amateur, marine VHF, 70 cm amateur, 433 MHz ISM, 868 MHz SRD, 915 MHz ISM and GPS L1 receive/analysis.
- Regional frequency allocations vary. Presets are not a statement that every listed allocation is available for use in every country.

## 2. Frequency scanner

- Live hardware only; scanner is disabled for recording playback and while writing an IQ recording.
- Configurable start/end centre frequencies, hop step, dwell and signal threshold.
- The worker detects local spectrum peaks during each dwell, emits each dwell's detections once, then retunes to the next centre frequency.
- Detected peaks are deduplicated by nearby frequency and retained in a bounded history (200 entries).
- The scanner disables AFC and audio during scanning to prevent AFC retunes from fighting the scan schedule and to avoid listening to rapid hops.
- This is a sequential single-tuner scanner, not a simultaneous wideband receiver.

## 3. FFT averaging and configurable FFT

- Runtime FFT choices: 1024, 2048, 4096, 8192, 16384, 32768 and 65536.
- FFT changes rebuild the worker's FFT processor and IQ frame accumulator at a frame boundary.
- Averaging is exponential (1–32 effective frames), performed in linear power before converting back to dBFS.
- Averaging state resets on retune and FFT-size changes.

## 4. Signal peak detection

- Detects local maxima above a user threshold with minimum prominence and frequency spacing.
- The scan engine uses the same peak detector with its own scan threshold and a bounded number of peaks per dwell.
- Results are shown in the signal-analysis panel and can be tuned from the scanner's detection list.

## 5. IQ constellation and signal analysis

- The constellation uses a bounded sample of raw unsigned 8-bit IQ converted to normalized I/Q values.
- IQ summary includes sample count, I/Q DC offsets, RMS magnitude and peak magnitude.
- Spectrum summary includes strongest-bin frequency and level, median-bin noise-floor estimate, peak-to-noise estimate and approximate contiguous bandwidth at −20 dB from the strongest bin.
- These are engineering diagnostics in relative units; no calibrated RF power measurement is claimed.

## Test cases

`crates/rustsdr-analysis/src/lib.rs` contains unit tests for:

1. Supported FFT size list and rejection of unsupported sizes.
2. Bookmark name/frequency validation and JSON persistence round trip.
3. Band preset ranges within the receiver's nominal range.
4. Peak detection, threshold rejection, minimum spacing and flat-spectrum rejection.
5. Spectrum averaging, reset-on-retune, no-averaging passthrough and linear-power-domain averaging.
6. IQ analysis sample count and bounded constellation point count.
7. Scanner invalid configuration, step/dwell progression, stop-at-end and one report per dwell.
8. Spectrum peak/noise/bandwidth estimates and rejection of non-finite/empty data.

Run with `cargo test -p rustsdr-analysis`, then run the full workspace suite with `cargo test --workspace`.

## Manual application checks

1. Start a live RTL-SDR receiver. Change FFT size while streaming; the plot and waterfall should continue with the new resolution. Change averaging from 1 to a larger value and verify the trace becomes steadier.
2. Select FM Broadcast, Airband or Marine VHF. Confirm the centre frequency and scanner range are filled from the preset. Demodulation mode selection is applied immediately only while stopped; while running, restart to apply a different mode.
3. Save a named bookmark, close RustSDR, reopen it, and select the bookmark. Confirm the frequency is restored. When stopped, confirm its saved demodulation mode is restored too.
4. On live hardware, scan a short range with a 100 kHz step, 500 ms dwell and a threshold appropriate for the received signal levels. Confirm the current centre frequency advances and detections appear. Stop the scan and confirm manual tuning works again.
5. Expand Signal Analysis & IQ Constellation. Confirm the point cloud and IQ metrics update while receiving. Check peak list, median noise estimate and approximate bandwidth.
6. Record a short `.rsdr` file, stop recording, switch to recording playback, and confirm the same FFT-size, averaging, peak-detection and IQ-analysis controls work without hardware. The scanner should remain unavailable for file playback.
