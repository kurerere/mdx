# mdx

- Rust is pinned by `rust-toolchain.toml` to 1.99.1 because Rune requires APIs newer than the machine's default stable toolchain.
- Run the app with `cargo run`.
- Verify with `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --locked`.
- Run ignored performance benchmarks locally with `cargo test --release -- --ignored --nocapture`.
- Verify release version parity across `Cargo.toml`, `assets/windows/mdx.iss`, and `README.md` before tagging with `bash tools/verify-release-version.sh`.
- Headless checks after `cargo build`:
  - `target/debug/mdx.exe --snap target/mdx-claude.png --settle`
  - `target/debug/mdx.exe --snap target/mdx-dark.png --scene dark --settle`
  - `target/debug/mdx.exe --snap target/mdx-empty.png --scene blank --settle`
  - `target/debug/mdx.exe --tree target/mdx-claude-tree.json --settle`
