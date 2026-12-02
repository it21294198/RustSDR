```bash
cargo fmt --all

cargo check --workspace

cargo test -p rustsdr-scanner
cargo test -p rustsdr-channelizer
cargo test -p rustsdr-visualization
cargo test -p rustsdr-decoder

cargo test --workspace

cargo run --release -p rustsdr-app
```