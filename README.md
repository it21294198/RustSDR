# RustSDR — Click-to-Tune + Frequency Markers

This update adds click-to-tune, a live cursor frequency readout, user frequency markers, and matching marker lines on the waterfall.

## Files to replace

1. Replace `crates/rustsdr-app/src/main.rs` with `rustsdr_main_click_to_tune.rs`.
2. Replace `crates/rustsdr-hardware/src/backend.rs` with `rustsdr_backend_click_to_tune.rs`.

No change is required to `crates/rustsdr-hardware/src/lib.rs` if it already contains:

```rust
mod backend;
pub use backend::{IqStream, RsRtlBackend, SdrBackend};
```

The workspace dependency should remain:

```toml
rs-rtl = "0.5.2"
```

## Build and test

From the workspace root:

```bash
cargo fmt --all
cargo check --workspace
cargo test --workspace
cargo run --release -p rustsdr-app
```

## How to use

- Start the receiver.
- Move the pointer over the spectrum to see the cursor frequency.
- Click inside the spectrum plot to tune the RTL-SDR center frequency to that frequency.
- Click **Add Marker at Cursor** to add a persistent frequency marker.
- Use **Remove Last Marker** or **Clear Markers** to manage markers.
- Markers are shown on both the spectrum and waterfall displays.

## Runtime tuning design

The hardware backend obtains `AsyncReadHandle::control_handle()` after starting the stream. Tuning requests are sent from the GUI to the receiver worker over a channel. The worker calls the stream's `tune()` method between IQ reads, and the rs-rtl control handle changes the tuner frequency without restarting the stream.

The displayed center frequency is updated only after the backend accepts the tuning request.
