# Repository gates

Use the pinned Rust toolchain and committed lockfile for local checks:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-targets --all-features --locked
cargo test --workspace --doc --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo check --workspace --all-features --target wasm32-unknown-unknown --locked
```

Run the Go reference implementation from its directory:

```sh
cd fixtures/gotmpl
go run ./reference.go ./v1.json
```

For each publishable package, run `cargo package --list --locked -p <crate>` and confirm
that the README and `LICENSE.md` are present. Create core archives with
`cargo package --locked -p <crate>`, unpack them, and run `cargo test --doc --locked`
in each unpacked directory. Use `cargo package --workspace --locked` to verify the bridge
against locally staged sibling archives before either version reaches crates.io. The release
gate also checks `cargo deny --locked check` and
`cargo audit --file Cargo.lock`. Do not report an unrun gate as passing.

The workspace has three lockstep publishable crates: `neotales-gotmpl`, `neotales-sprig`, and
`neotales-gotmpl-sprig`. Keep their versions aligned. Core crates must not depend on each other;
the bridge owns their integration.
