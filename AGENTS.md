# mdx

- Rust is pinned by `rust-toolchain.toml` to 1.99.1 because Rune requires APIs newer than the machine's default stable toolchain.
- Run the app with `cargo run`.
- Verify with `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo clippy --release --locked --bins -- -D warnings`, `cargo test --locked`, `cargo deny check`, and `SKIP=cargo-fmt,cargo-clippy pre-commit run --all-files` (mirrors the CI `pre-commit` job).
- Run ignored performance benchmarks locally with `cargo test --release -- --ignored --nocapture`.
- Install local pre-commit hooks with `pre-commit install` (and run across all files with `pre-commit run --all-files`).
- Verify release version parity across `Cargo.toml`, `assets/windows/mdx.iss`, and `README.md` before tagging with `bash tools/verify-release-version.sh`.
- Headless checks after `cargo build`:
  - `target/debug/mdx.exe --snap target/mdx-claude.png --settle`
  - `target/debug/mdx.exe --snap target/mdx-dark.png --scene dark --settle`
  - `target/debug/mdx.exe --snap target/mdx-empty.png --scene blank --settle`
  - `target/debug/mdx.exe --tree target/mdx-claude-tree.json --settle`
